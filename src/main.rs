#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod single_instance;
mod tray;

#[allow(clippy::all)]
mod ui_gen {
    slint::include_modules!();
}

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use fluxdl::app::command::Command;
use fluxdl::app::controller::{ControllerConfig, run as run_controller};
use fluxdl::app::prefs::{Lang, ThemeMode, load_prefs};
use fluxdl::config_sync::template::resolve_data_dir;
use fluxdl::platform;
use slint::{
    CloseRequestResponse, ComponentHandle, LogicalSize, SharedString, Timer, TimerMode, WindowSize,
};
use tokio::sync::mpsc;

use bridge::{SharedUiState, SlintUiSink, apply_bundled_language, wire_window};
use tray::{SystemTray, TrayAction};
use ui_gen::{BackendStatus, MainWindow, Theme};

fn main() {
    if let Err(err) = run_app() {
        eprintln!("FluxDL failed to start: {err}");
        std::process::exit(1);
    }
}

fn run_app() -> Result<(), Box<dyn std::error::Error>> {
    // Enforce single instance unless running in explicit isolated test mode (`--allow-multiple`).
    let allow_multiple = std::env::args().any(|a| a == "--allow-multiple");
    let _single_guard = if allow_multiple {
        None
    } else {
        match single_instance::acquire_or_wake_existing() {
            Some(guard) => Some(guard),
            None => return Ok(()),
        }
    };

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    select_renderer()?;

    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fluxdl.exe"));
    let exe_dir = exe_path
        .parent()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    let data_dir = resolve_data_dir(&exe_dir);
    let download_dir = dirs::download_dir().unwrap_or_else(|| data_dir.join("downloads"));
    let ui_ini_path = data_dir.join("ui.ini");
    let default_conf_path = data_dir.join("aria2.conf");

    let prefs = load_prefs(&ui_ini_path);
    let initial_conf_path = prefs
        .conf_path
        .clone()
        .filter(|p| p.is_file())
        .unwrap_or(default_conf_path);

    let window = MainWindow::new()?;
    // Slint requires `select_bundled_translation` to run after creating the first component.
    apply_bundled_language(prefs.language);

    // Restore persisted window dimensions.
    window.window().set_size(WindowSize::Logical(LogicalSize {
        width: prefs.window_width as f32,
        height: prefs.window_height as f32,
    }));

    // Snapshot initial system dark preference before applying any manual override.
    let initial_dark = window.global::<Theme>().get_dark();
    window.global::<Theme>().set_system_dark(initial_dark);

    let theme_idx = match prefs.theme {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    };
    window.set_theme_index(theme_idx);
    window.invoke_apply_color_scheme(theme_idx);

    let lang_idx = match prefs.language {
        Lang::ZhTw => 0,
        Lang::En => 1,
    };
    window.set_lang_index(lang_idx);

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let shared_state = Arc::new(Mutex::new(SharedUiState::new(
        prefs.clone(),
        initial_conf_path,
    )));
    let tray_slot: Arc<Mutex<Option<SystemTray>>> = Arc::new(Mutex::new(None));

    // Helper closure invoked for graceful shutdown (from Quit menu or close when minimize-to-tray is off).
    let shutdown_timer: Rc<RefCell<Option<Timer>>> = Rc::new(RefCell::new(None));
    let trigger_quit: Rc<dyn Fn()> = {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared_state);
        let timer_slot = Rc::clone(&shutdown_timer);
        Rc::new(move || {
            if let Some(win) = weak.upgrade() {
                persist_window_size(&win, &state, &tx);
                let _ = win.hide();
            }
            let _ = tx.send(Command::Shutdown);

            let fallback = Timer::default();
            fallback.start(TimerMode::SingleShot, Duration::from_secs(8), || {
                let _ = slint::quit_event_loop();
            });
            *timer_slot.borrow_mut() = Some(fallback);
        })
    };

    // Spawn native Windows system tray icon (if available).
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared_state);
        let tray_instance = SystemTray::spawn(prefs.language, move |action| {
            let weak = weak.clone();
            let tx = tx.clone();
            let state = Arc::clone(&state);
            let _ = slint::invoke_from_event_loop(move || match action {
                TrayAction::ShowWindow => {
                    if let Some(win) = weak.upgrade() {
                        restore_window(&win);
                    }
                }
                TrayAction::NewTask => {
                    if let Some(win) = weak.upgrade() {
                        restore_window(&win);
                        win.invoke_open_new_task_dialog();
                    }
                }
                TrayAction::ResumeAll => {
                    let _ = tx.send(Command::ResumeAll);
                }
                TrayAction::PauseAll => {
                    let _ = tx.send(Command::PauseAll);
                }
                TrayAction::Quit => {
                    if let Some(win) = weak.upgrade() {
                        persist_window_size(&win, &state, &tx);
                        let _ = win.hide();
                    }
                    let _ = tx.send(Command::Shutdown);
                    let fallback = Timer::default();
                    fallback.start(TimerMode::SingleShot, Duration::from_secs(8), || {
                        let _ = slint::quit_event_loop();
                    });
                    // Leak the one-shot fallback timer intentionally for the final <8s before process exit.
                    std::mem::forget(fallback);
                }
            });
        });

        if let Ok(mut guard) = tray_slot.lock() {
            *guard = tray_instance;
        }
    }

    wire_window(
        &window,
        cmd_tx.clone(),
        exe_path,
        Arc::clone(&shared_state),
        Arc::clone(&tray_slot),
    );

    let sink = SlintUiSink::new(
        window.as_weak(),
        Arc::clone(&shared_state),
        Arc::clone(&tray_slot),
    );
    let controller_cfg = ControllerConfig {
        data_dir,
        exe_dir,
        download_dir,
        conf_override: prefs.conf_path,
    };

    let backend_thread = thread::Builder::new()
        .name("fluxdl-backend".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            if let Ok(rt) = rt {
                rt.block_on(run_controller(controller_cfg, cmd_rx, sink));
            }
        })?;

    // Background clipboard monitor: when enabled, newly copied download links open New Task automatically.
    let clipboard_timer = Timer::default();
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared_state);
        clipboard_timer.start(TimerMode::Repeated, Duration::from_millis(900), move || {
            let watch_enabled = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .prefs
                .watch_clipboard;
            if !watch_enabled {
                return;
            }
            let Some(clip) = platform::read_clipboard_text() else {
                return;
            };
            let changed = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if g.last_seen_clipboard.as_deref() == Some(clip.as_str()) {
                    false
                } else {
                    g.last_seen_clipboard = Some(clip.clone());
                    true
                }
            };
            if !changed {
                return;
            }
            let Some(urls) = platform::extract_clipboard_download_urls(&clip) else {
                return;
            };
            if let Some(win) = weak.upgrade()
                && win.get_backend_status() == BackendStatus::Connected
                && !win.get_new_task_open()
            {
                restore_window(&win);
                win.set_new_task_uris_text(SharedString::from(urls));
                win.set_new_task_open(true);
            }
        });
    }

    // Intercept window close: either hide to system tray or perform graceful shutdown.
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared_state);
        let tray_ref = Arc::clone(&tray_slot);
        let quit_fn = Rc::clone(&trigger_quit);
        window.window().on_close_requested(move || {
            let has_active_tray = tray_ref
                .lock()
                .ok()
                .is_some_and(|g| g.as_ref().is_some_and(SystemTray::is_active));
            let close_to_tray = state.lock().ok().is_some_and(|g| g.prefs.close_to_tray);

            if has_active_tray && close_to_tray {
                if let Some(win) = weak.upgrade() {
                    persist_window_size(&win, &state, &tx);
                    let _ = win.hide();
                }
                CloseRequestResponse::KeepWindowShown
            } else {
                quit_fn();
                CloseRequestResponse::KeepWindowShown
            }
        });
    }

    let has_active_tray = tray_slot
        .lock()
        .ok()
        .is_some_and(|g| g.as_ref().is_some_and(SystemTray::is_active));
    if !(start_minimized && has_active_tray) {
        window.show()?;
    }

    slint::run_event_loop_until_quit()?;

    // Tear down tray icon before exiting so no ghost icon remains.
    if let Ok(mut guard) = tray_slot.lock()
        && let Some(tray) = guard.take()
    {
        tray.shutdown();
    }

    let _ = cmd_tx.send(Command::Shutdown);
    let _ = backend_thread.join();

    Ok(())
}

fn restore_window(win: &MainWindow) {
    win.window().set_minimized(false);
    let _ = win.show();
}

fn persist_window_size(
    win: &MainWindow,
    state: &Arc<Mutex<SharedUiState>>,
    tx: &mpsc::UnboundedSender<Command>,
) {
    let scale = win.window().scale_factor().max(0.5);
    let phys = win.window().size();
    let logical_w = (phys.width as f32 / scale).round() as u32;
    let logical_h = (phys.height as f32 / scale).round() as u32;
    if logical_w < 400 || logical_h < 300 {
        return;
    }
    let updated = {
        let mut g = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if g.prefs.window_width == logical_w && g.prefs.window_height == logical_h {
            return;
        }
        g.prefs.window_width = logical_w;
        g.prefs.window_height = logical_h;
        g.prefs.clone()
    };
    let _ = tx.send(Command::SavePrefs(updated));
}

fn select_renderer() -> Result<(), slint::PlatformError> {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return Ok(());
    }

    if slint::BackendSelector::new()
        .renderer_name("femtovg".into())
        .select()
        .is_ok()
    {
        return Ok(());
    }

    slint::BackendSelector::new()
        .renderer_name("software".into())
        .select()
}
