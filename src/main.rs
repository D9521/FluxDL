#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod bridge_sync;
mod file_drop;
mod single_instance;
mod taskbar;
mod tray;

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

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use fluxdl::app::command::Command;
use fluxdl::app::controller::{ControllerConfig, run as run_controller};
use fluxdl::app::event::{BackendState, UiEvent, UiSink};
use fluxdl::app::prefs::{UiPrefs, load_prefs};
use fluxdl::config_sync::template::resolve_data_dir;
use fluxdl::logging;
use fluxdl::platform;
use slint::{
    CloseRequestResponse, ComponentHandle, LogicalSize, Timer, TimerMode, Weak, WindowSize,
};
use tokio::sync::mpsc::{self, UnboundedSender};

use bridge::{
    ActivePage, SharedUiState, SlintUiSink, apply_bundled_language, apply_launch_payload_to_window,
    dispatch_to_ui, hydrate_window_from_state, lock_unpoisoned, release_hidden_ui_caches,
    release_minimized_ui_caches, send_cmd, wire_window,
};
use single_instance::{LaunchPayload, parse_cli_args};
use taskbar::compute_taskbar_progress;
use tray::{SystemTray, TrayAction};
use ui_gen::{MainWindow, Theme};

// Thread-local handle so cross-thread tray callbacks dispatched via `invoke_from_event_loop`
// can safely reach the UI-thread `WindowHost` without requiring `Send`.
thread_local! {
    static UI_HOST: RefCell<Option<Rc<WindowHost>>> = const { RefCell::new(None) };
}

fn with_ui_host(f: impl FnOnce(&Rc<WindowHost>)) {
    UI_HOST.with(|cell| {
        if let Some(host) = cell.borrow().as_ref() {
            f(host);
        }
    });
}

const CLIPBOARD_POLL_VISIBLE: Duration = Duration::from_millis(1200);
const CLIPBOARD_POLL_HIDDEN: Duration = Duration::from_millis(2500);

pub(crate) fn sync_clipboard_monitor(enabled: bool) {
    with_ui_host(|host| host.sync_clipboard_monitor(enabled));
}

/// Manages the lazily-created Slint `MainWindow` on the UI thread so minimizing to the tray
/// can tear down the window, framebuffer, and widget tree to minimize idle RAM usage.
struct WindowHost {
    window: RefCell<Option<MainWindow>>,
    weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
    teardown_timer: RefCell<Option<Timer>>,
    trim_timer: RefCell<Option<Timer>>,
    shutdown_timer: RefCell<Option<Timer>>,
    clipboard_timer: RefCell<Option<Timer>>,
    clipboard_interval: Cell<Option<Duration>>,
    last_clipboard_seq: Cell<Option<u32>>,
    window_minimized: Cell<bool>,
    quitting: Cell<bool>,
    cmd_tx: UnboundedSender<Command>,
    exe_path: PathBuf,
    shared: Arc<Mutex<SharedUiState>>,
    tray: Arc<Mutex<Option<SystemTray>>>,
}

impl WindowHost {
    fn new(
        weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
        cmd_tx: UnboundedSender<Command>,
        exe_path: PathBuf,
        shared: Arc<Mutex<SharedUiState>>,
        tray: Arc<Mutex<Option<SystemTray>>>,
    ) -> Rc<Self> {
        Rc::new(Self {
            window: RefCell::new(None),
            weak_slot,
            teardown_timer: RefCell::new(None),
            trim_timer: RefCell::new(None),
            shutdown_timer: RefCell::new(None),
            clipboard_timer: RefCell::new(None),
            clipboard_interval: Cell::new(None),
            last_clipboard_seq: Cell::new(platform::clipboard_sequence_number()),
            window_minimized: Cell::new(false),
            quitting: Cell::new(false),
            cmd_tx,
            exe_path,
            shared,
            tray,
        })
    }

    fn is_ui_actively_visible(&self) -> bool {
        self.window.borrow().is_some()
            && self.teardown_timer.borrow().is_none()
            && !self.window_minimized.get()
    }

    fn sync_clipboard_monitor(self: &Rc<Self>, enabled: bool) {
        if self.quitting.get() || !enabled {
            *self.clipboard_timer.borrow_mut() = None;
            self.clipboard_interval.set(None);
            return;
        }
        let target = if self.is_ui_actively_visible() {
            CLIPBOARD_POLL_VISIBLE
        } else {
            CLIPBOARD_POLL_HIDDEN
        };
        if self.clipboard_timer.borrow().is_some() && self.clipboard_interval.get() == Some(target)
        {
            return;
        }
        self.last_clipboard_seq
            .set(platform::clipboard_sequence_number());
        *self.clipboard_timer.borrow_mut() =
            Some(start_clipboard_monitor(self, &self.shared, target));
        self.clipboard_interval.set(Some(target));
    }

    fn refresh_clipboard_monitor_cadence(self: &Rc<Self>) {
        let enabled = lock_unpoisoned(&self.shared).prefs.watch_clipboard;
        self.sync_clipboard_monitor(enabled);
    }

    fn on_window_minimized(self: &Rc<Self>, minimized: bool) {
        if self.quitting.get() || self.window_minimized.replace(minimized) == minimized {
            return;
        }
        if minimized {
            send_cmd(&self.cmd_tx, Command::SetUiVisible(false));
            release_minimized_ui_caches(&self.shared);
            self.schedule_memory_trim(Duration::from_millis(200));
        } else {
            *self.trim_timer.borrow_mut() = None;
            send_cmd(&self.cmd_tx, Command::SetUiVisible(true));
        }
        self.refresh_clipboard_monitor_cadence();
    }

    fn has_active_tray(&self) -> bool {
        lock_unpoisoned(&self.tray)
            .as_ref()
            .is_some_and(SystemTray::is_active)
    }

    fn cancel_background_timers(&self) {
        *self.teardown_timer.borrow_mut() = None;
        *self.trim_timer.borrow_mut() = None;
    }

    fn schedule_memory_trim(self: &Rc<Self>, delay: Duration) {
        let timer = Timer::default();
        timer.start(TimerMode::SingleShot, delay, platform::trim_process_memory);
        *self.trim_timer.borrow_mut() = Some(timer);
    }

    fn show_window(
        self: &Rc<Self>,
        open_new_task: bool,
        payload: Option<LaunchPayload>,
    ) -> Result<(), slint::PlatformError> {
        if self.quitting.get() {
            return Ok(());
        }
        let was_hiding = self.teardown_timer.borrow().is_some();
        let was_minimized = self.window_minimized.replace(false);
        self.cancel_background_timers();

        if let Some(win) = self.window.borrow().as_ref() {
            if was_hiding || was_minimized {
                // Re-arm `weak_slot`, controller visibility, and hydrated models when
                // `show_window` restores from minimized or cancels hide-to-tray teardown.
                *lock_unpoisoned(&self.weak_slot) = Some(win.as_weak());
                send_cmd(&self.cmd_tx, Command::SetUiVisible(true));
                if was_hiding {
                    hydrate_window_from_state(win, &self.shared);
                }
            }
            restore_window(win);
            taskbar::attach_ui_thread_window();
            self.attach_file_drop_handler();
            self.sync_taskbar_from_state();
            apply_new_task_request(win, open_new_task, payload, &self.shared);
            self.refresh_clipboard_monitor_cadence();
            return Ok(());
        }

        let win = MainWindow::new()?;
        init_window_appearance(&win, &self.shared);
        wire_window(
            &win,
            &self.cmd_tx,
            self.exe_path.clone(),
            &self.shared,
            &self.tray,
        );
        hydrate_window_from_state(&win, &self.shared);
        self.bind_close_handler(&win);

        *lock_unpoisoned(&self.weak_slot) = Some(win.as_weak());
        send_cmd(&self.cmd_tx, Command::SetUiVisible(true));
        win.show()?;
        taskbar::attach_ui_thread_window();
        self.attach_file_drop_handler();
        self.sync_taskbar_from_state();
        apply_new_task_request(&win, open_new_task, payload, &self.shared);
        *self.window.borrow_mut() = Some(win);
        self.refresh_clipboard_monitor_cadence();
        Ok(())
    }

    fn attach_file_drop_handler(self: &Rc<Self>) {
        let cmd_tx = self.cmd_tx.clone();
        file_drop::attach_to_ui_window(
            move |paths| {
                let (payload, extra_torrents) =
                    file_drop::extract_payload_from_dropped_paths(&paths);
                if !payload.is_empty() {
                    with_ui_host(|host| show_window_logged(host, true, Some(payload)));
                }
                for torrent_path in extra_torrents {
                    send_cmd(
                        &cmd_tx,
                        Command::AddTorrent {
                            path: torrent_path,
                            dir: None,
                            options: fluxdl::app::command::TaskOptions::default(),
                        },
                    );
                }
            },
            |minimized| with_ui_host(|host| host.on_window_minimized(minimized)),
        );
    }

    fn bind_close_handler(self: &Rc<Self>, win: &MainWindow) {
        let host = Rc::clone(self);
        win.window().on_close_requested(move || {
            let close_to_tray = lock_unpoisoned(&host.shared).prefs.close_to_tray;
            if host.has_active_tray() && close_to_tray {
                host.hide_to_tray();
            } else {
                host.quit();
            }
            CloseRequestResponse::KeepWindowShown
        });
    }

    fn sync_taskbar_from_state(&self) {
        let state = {
            let g = lock_unpoisoned(&self.shared);
            compute_taskbar_progress(&g.raw_downloading)
        };
        taskbar::update_ui_thread(state);
    }

    fn hide_to_tray(self: &Rc<Self>) {
        file_drop::detach_from_ui_window();
        taskbar::clear_ui_thread();
        if let Some(win) = self.window.borrow().as_ref() {
            persist_window_state(win, &self.shared, &self.cmd_tx);
            if let Err(err) = win.hide() {
                logging::warn(&format!("failed to hide window to tray: {err}"));
            }
        }

        *lock_unpoisoned(&self.weak_slot) = None;
        self.window_minimized.set(false);
        send_cmd(&self.cmd_tx, Command::SetUiVisible(false));
        release_hidden_ui_caches(&self.shared);

        // Drop `MainWindow` on the next event-loop turn (outside `on_close_requested`) so its
        // HWND, framebuffer, and widget tree are released, then trim the Windows working set.
        let host = Rc::clone(self);
        let teardown = Timer::default();
        teardown.start(
            TimerMode::SingleShot,
            Duration::from_millis(50),
            move || {
                let _dropped = host.window.borrow_mut().take();
                host.schedule_memory_trim(Duration::from_millis(200));
            },
        );
        *self.teardown_timer.borrow_mut() = Some(teardown);
        self.refresh_clipboard_monitor_cadence();
    }

    fn quit(self: &Rc<Self>) {
        if self.quitting.replace(true) {
            return;
        }
        self.cancel_background_timers();
        *self.clipboard_timer.borrow_mut() = None;
        file_drop::detach_from_ui_window();
        taskbar::clear_ui_thread();
        if let Some(win) = self.window.borrow().as_ref() {
            persist_window_state(win, &self.shared, &self.cmd_tx);
            if let Err(err) = win.hide() {
                logging::warn(&format!("failed to hide window during quit: {err}"));
            }
        }
        *lock_unpoisoned(&self.weak_slot) = None;
        send_cmd(&self.cmd_tx, Command::Shutdown);

        let fallback = Timer::default();
        fallback.start(TimerMode::SingleShot, Duration::from_secs(8), || {
            logging::warn("shutdown exceeded 8s grace window; forcing event loop exit");
            if let Err(err) = slint::quit_event_loop() {
                logging::error(&format!("fallback quit_event_loop failed: {err}"));
            }
        });
        *self.shutdown_timer.borrow_mut() = Some(fallback);
    }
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

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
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
    UI_HOST.with(|cell| *cell.borrow_mut() = Some(Rc::clone(&host)));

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
    cmd_tx: &UnboundedSender<Command>,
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

fn show_window_logged(host: &Rc<WindowHost>, open_new_task: bool, payload: Option<LaunchPayload>) {
    if let Err(err) = host.show_window(open_new_task, payload) {
        logging::error(&format!("failed to show FluxDL window: {err}"));
    }
}

fn spawn_backend_thread(
    controller_cfg: ControllerConfig,
    cmd_rx: mpsc::UnboundedReceiver<Command>,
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

fn start_clipboard_monitor(
    host: &Rc<WindowHost>,
    shared: &Arc<Mutex<SharedUiState>>,
    interval: Duration,
) -> Timer {
    let timer = Timer::default();
    let host_ref = Rc::clone(host);
    let state = Arc::clone(shared);
    timer.start(TimerMode::Repeated, interval, move || {
        if host_ref.quitting.get() {
            return;
        }
        // Fast O(1) sequence check avoids opening/locking the OS clipboard when nothing changed.
        if let Some(seq) = platform::clipboard_sequence_number() {
            if host_ref.last_clipboard_seq.get() == Some(seq) {
                return;
            }
            host_ref.last_clipboard_seq.set(Some(seq));
        }
        let (watch_enabled, backend_connected) = {
            let g = lock_unpoisoned(&state);
            (
                g.prefs.watch_clipboard,
                matches!(g.last_backend, BackendState::Connected { .. }),
            )
        };
        if !watch_enabled || !backend_connected {
            return;
        }
        let Some(clip) = platform::read_clipboard_text() else {
            return;
        };
        let changed = {
            let mut g = lock_unpoisoned(&state);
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
        let already_open = host_ref
            .window
            .borrow()
            .as_ref()
            .is_some_and(MainWindow::get_new_task_open);
        if !already_open {
            let payload = LaunchPayload {
                urls: urls.lines().map(str::to_string).collect(),
                torrent_path: None,
            };
            show_window_logged(&host_ref, true, Some(payload));
        }
    });
    timer
}

fn cleanup_before_exit(
    host: &Rc<WindowHost>,
    tray_slot: &Mutex<Option<SystemTray>>,
    cmd_tx: &UnboundedSender<Command>,
    shutdown_complete: &AtomicBool,
    backend_thread: thread::JoinHandle<()>,
) {
    file_drop::detach_from_ui_window();
    taskbar::clear_ui_thread();
    *host.window.borrow_mut() = None;
    host.cancel_background_timers();
    *host.clipboard_timer.borrow_mut() = None;
    *host.shutdown_timer.borrow_mut() = None;
    UI_HOST.with(|cell| *cell.borrow_mut() = None);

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

fn init_window_appearance(win: &MainWindow, shared: &Mutex<SharedUiState>) {
    let (prefs, cached_sys_dark) = {
        let g = lock_unpoisoned(shared);
        (g.prefs.clone(), g.system_dark)
    };

    // Slint requires `select_bundled_translation` to run after creating a component.
    apply_bundled_language(prefs.language);

    #[expect(
        clippy::cast_precision_loss,
        reason = "window dimensions are clamped to <= 3840x2160 and fit exactly in f32"
    )]
    win.window().set_size(WindowSize::Logical(LogicalSize {
        width: prefs.window_width as f32,
        height: prefs.window_height as f32,
    }));

    // Snapshot system dark preference once before applying any manual override.
    let system_dark = cached_sys_dark.unwrap_or_else(|| {
        let detected = win.global::<Theme>().get_dark();
        lock_unpoisoned(shared).system_dark = Some(detected);
        detected
    });
    win.global::<Theme>().set_system_dark(system_dark);

    let theme_idx = prefs.theme.to_index();
    let mut ui_prefs = win.get_prefs();
    ui_prefs.theme_index = theme_idx;
    ui_prefs.lang_index = prefs.language.to_index();
    win.set_prefs(ui_prefs);
    win.invoke_apply_color_scheme(theme_idx);
}

fn apply_new_task_request(
    win: &MainWindow,
    open_new_task: bool,
    payload: Option<LaunchPayload>,
    shared: &Mutex<SharedUiState>,
) {
    if let Some(p) = payload
        && !p.is_empty()
    {
        let connected = matches!(
            lock_unpoisoned(shared).last_backend,
            BackendState::Connected { .. }
        );
        if connected {
            apply_launch_payload_to_window(win, &p);
        } else {
            lock_unpoisoned(shared).pending_launch_payload = Some(p);
        }
    } else if open_new_task {
        win.invoke_open_new_task_dialog();
    }
}

fn restore_window(win: &MainWindow) {
    win.window().set_minimized(false);
    if let Err(err) = win.show() {
        logging::warn(&format!("failed to restore window: {err}"));
    }
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "physical window size divided by positive scale factor >= 0.5 fits safely in u32"
)]
fn persist_window_state(
    win: &MainWindow,
    state: &Mutex<SharedUiState>,
    tx: &UnboundedSender<Command>,
) {
    let page = ActivePage::from_nav(win.get_current_page());
    let scale = win.window().scale_factor().max(0.5);
    let phys = win.window().size();
    let logical_w = (phys.width as f32 / scale).round().max(0.0) as u32;
    let logical_h = (phys.height as f32 / scale).round().max(0.0) as u32;

    let maybe_updated = {
        let mut g = lock_unpoisoned(state);
        g.current_page = page;
        if logical_w < 400
            || logical_h < 300
            || (g.prefs.window_width == logical_w && g.prefs.window_height == logical_h)
        {
            None
        } else {
            g.prefs.window_width = logical_w;
            g.prefs.window_height = logical_h;
            Some(g.prefs.clone())
        }
    };
    if let Some(updated) = maybe_updated {
        send_cmd(tx, Command::SavePrefs(updated));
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
