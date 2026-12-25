#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod host;
mod win_shell;

#[allow(
    unsafe_code,
    clippy::all,
    clippy::pedantic,
    clippy::restriction,
    clippy::nursery,
    reason = "Slint generated UI module"
)]
mod ui_gen {
    slint::include_modules!();
}

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use fluxdl::app::command::{COMMAND_CHANNEL_CAPACITY, Command};
use fluxdl::app::controller::{ControllerConfig, run as run_controller};
use fluxdl::app::event::{BackendState, UiEvent, UiSink};
use fluxdl::app::prefs::{UiPrefs, load_prefs};
use fluxdl::config_sync::template::resolve_data_dir;
use fluxdl::logging;
use fluxdl::platform;
use slint::Weak;
use tokio::sync::mpsc::{self, Receiver, Sender};

use bridge::{SharedUiState, SlintUiSink, dispatch_to_ui, lock_unpoisoned, send_cmd};
use host::{WindowHost, clear_ui_host, install_ui_host, show_window_logged, with_ui_host};
use ui_gen::MainWindow;
use win_shell::single_instance::{self, parse_cli_args};
use win_shell::tray::{SystemTray, TrayAction};

pub(crate) fn sync_clipboard_monitor(enabled: bool) {
    host::sync_clipboard_monitor(enabled);
}

fn main() {
    logging::install_panic_hook();
    if let Err(err) = run_app() {
        let msg = format!("FluxDL failed to start: {err}");
        logging::error(&msg);
        platform::show_error_dialog("FluxDL Startup Error", &msg);
        std::process::exit(1);
    }
}

fn run_app() -> Result<(), Box<dyn std::error::Error>> {
    let cli = parse_cli_args(std::env::args().skip(1));

    // Enforce single instance unless running in explicit isolated test mode (`--allow-multiple`).
    let _single_guard = if cli.allow_multiple {
        None
    } else {
        let Some(guard) = single_instance::acquire_or_wake_existing(&cli.payload) else {
            return Ok(());
        };
        Some(guard)
    };

    select_renderer()?;
    let startup = resolve_startup_context();

    let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_CHANNEL_CAPACITY);
    let initial_payload = (!cli.payload.is_empty()).then_some(cli.payload);
    let shared_state = Arc::new(Mutex::new(SharedUiState::new(
        startup.prefs.clone(),
        startup.initial_conf_path,
        initial_payload.clone(),
    )));
    let tray_slot: Arc<Mutex<Option<SystemTray>>> = Arc::new(Mutex::new(None));
    let weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>> = Arc::new(Mutex::new(None));
    let shutdown_complete = Arc::new(AtomicBool::new(false));

    let host = WindowHost::new(
        Arc::clone(&weak_slot),
        cmd_tx.clone(),
        startup.exe_path,
        Arc::clone(&shared_state),
        Arc::clone(&tray_slot),
    );
    install_ui_host(&host);

    *lock_unpoisoned(&tray_slot) = spawn_tray_handler(startup.prefs.language, &cmd_tx);

    let on_restart_for_update: Arc<dyn Fn() + Send + Sync> =
        Arc::new(|| dispatch_to_ui(|| with_ui_host(WindowHost::quit)));
    let sink = SlintUiSink::new(
        Arc::clone(&weak_slot),
        Arc::clone(&shared_state),
        Arc::clone(&tray_slot),
        cmd_tx.clone(),
        on_restart_for_update,
        Arc::clone(&shutdown_complete),
    );
    let backend_thread = spawn_backend_thread(startup.controller_cfg, cmd_rx, sink)?;

    if cli.start_minimized && initial_payload.is_none() && host.has_active_tray() {
        send_cmd(&cmd_tx, Command::SetUiVisible(false));
        host.schedule_memory_trim(Duration::from_millis(500));
        host.refresh_clipboard_monitor_cadence();
    } else {
        host.show_window(false, None)?;
        host.schedule_memory_trim(Duration::from_millis(1500));
    }

    slint::run_event_loop_until_quit()?;
    cleanup_before_exit(
        &host,
        &tray_slot,
        &cmd_tx,
        &shutdown_complete,
        backend_thread,
    );
    Ok(())
}

struct StartupContext {
    exe_path: PathBuf,
    prefs: UiPrefs,
    initial_conf_path: PathBuf,
    controller_cfg: ControllerConfig,
}

fn resolve_startup_context() -> StartupContext {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fluxdl.exe"));
    let exe_dir = exe_path
        .parent()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    fluxdl::app::updater::cleanup_old_update_artifacts(&exe_dir);

    let data_dir = resolve_data_dir(&exe_dir);
    let _log_path = logging::init_file_logger(&data_dir.join("logs"));
    logging::info(&format!(
        "starting FluxDL v{} (data_dir={})",
        fluxdl::app::updater::CURRENT_VERSION,
        data_dir.display()
    ));
    let download_dir = dirs::download_dir().unwrap_or_else(|| data_dir.join("downloads"));
    let prefs = load_prefs(&data_dir.join("ui.ini"));
    let initial_conf_path = prefs
        .conf_path
        .clone()
        .filter(|p| p.is_file())
        .unwrap_or_else(|| data_dir.join("aria2.conf"));
    let controller_cfg = ControllerConfig {
        data_dir,
        exe_dir,
        download_dir,
        conf_override: prefs.conf_path.clone(),
    };

    StartupContext {
        exe_path,
        prefs,
        initial_conf_path,
        controller_cfg,
    }
}

fn spawn_tray_handler(
    initial_lang: fluxdl::app::prefs::Lang,
    cmd_tx: &Sender<Command>,
) -> Option<SystemTray> {
    let tx = cmd_tx.clone();
    SystemTray::spawn(initial_lang, move |action| {
        let tx = tx.clone();
        dispatch_to_ui(move || match action {
            TrayAction::ShowWindow => with_ui_host(|h| show_window_logged(h, false, None)),
            TrayAction::NewTask => with_ui_host(|h| show_window_logged(h, true, None)),
            TrayAction::OpenPayload(payload) => {
                with_ui_host(|h| show_window_logged(h, true, Some(payload)));
            }
            TrayAction::ResumeAll => send_cmd(&tx, Command::ResumeAll),
            TrayAction::PauseAll => send_cmd(&tx, Command::PauseAll),
            TrayAction::Quit => with_ui_host(WindowHost::quit),
        });
    })
}

fn spawn_backend_thread(
    controller_cfg: ControllerConfig,
    cmd_rx: Receiver<Command>,
    sink: SlintUiSink,
) -> std::io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("fluxdl-backend".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match rt {
                Ok(rt) => rt.block_on(run_controller(controller_cfg, cmd_rx, sink)),
                Err(err) => {
                    logging::error(&format!("failed to build tokio runtime: {err}"));
                    sink.emit(UiEvent::Backend(BackendState::StartFailed {
                        detail: err.to_string(),
                    }));
                }
            }
        })
}

fn cleanup_before_exit(
    host: &Rc<WindowHost>,
    tray_slot: &Mutex<Option<SystemTray>>,
    cmd_tx: &Sender<Command>,
    shutdown_complete: &AtomicBool,
    backend_thread: thread::JoinHandle<()>,
) {
    host.release_all_resources();
    clear_ui_host();

    // Tear down tray icon before exiting so no ghost icon remains.
    if let Some(tray) = lock_unpoisoned(tray_slot).take() {
        tray.shutdown();
    }

    send_cmd(cmd_tx, Command::Shutdown);
    // If the event loop exited abnormally before `ShutdownComplete`, wait briefly (up to 2s)
    // so `aria2.saveSession` and pending `ui.ini` flushes can finish cleanly.
    if !shutdown_complete.load(Ordering::Acquire) {
        for _ in 0..80 {
            if shutdown_complete.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
    if shutdown_complete.load(Ordering::Acquire)
        && let Err(err) = backend_thread.join()
    {
        logging::error(&format!("backend thread panicked during shutdown: {err:?}"));
    }
}

fn select_renderer() -> Result<(), slint::PlatformError> {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return Ok(());
    }

    // Prefer Slint's dirty-region software renderer by default to avoid loading ~60-100 MB
    // of Windows GPU OpenGL ICD driver memory for a lightweight 2D utility UI.
    // Power users can still opt into OpenGL via `SLINT_BACKEND=winit-femtovg`.
    if slint::BackendSelector::new()
        .renderer_name("software".into())
        .select()
        .is_ok()
    {
        return Ok(());
    }

    slint::BackendSelector::new()
        .renderer_name("femtovg".into())
        .select()
}
