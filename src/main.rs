#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;
mod bridge_sync;
mod single_instance;
mod taskbar;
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
use fluxdl::app::event::BackendState;
use fluxdl::app::prefs::{Lang, ThemeMode, load_prefs};
use fluxdl::config_sync::template::resolve_data_dir;
use fluxdl::platform;
use slint::{
    CloseRequestResponse, ComponentHandle, LogicalSize, Timer, TimerMode, Weak, WindowSize,
};
use tokio::sync::mpsc;

use bridge::{
    SharedUiState, SlintUiSink, apply_bundled_language, apply_launch_payload_to_window,
    hydrate_window_from_state, release_hidden_ui_caches, wire_window,
};
use single_instance::{LaunchPayload, parse_cli_args};
use taskbar::compute_taskbar_progress;
use tray::{SystemTray, TrayAction};
use ui_gen::{MainWindow, NavPage, Theme};

/// Manages the lazily-created Slint `MainWindow` on the UI thread so minimizing to the tray
/// can tear down the window, framebuffer, and widget tree to minimize idle RAM usage.
struct WindowHost {
    window: RefCell<Option<MainWindow>>,
    weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
    teardown_timer: RefCell<Option<Timer>>,
    trim_timer: RefCell<Option<Timer>>,
    shutdown_timer: RefCell<Option<Timer>>,
    cmd_tx: mpsc::UnboundedSender<Command>,
    exe_path: PathBuf,
    shared: Arc<Mutex<SharedUiState>>,
    tray: Arc<Mutex<Option<SystemTray>>>,
}

impl WindowHost {
    fn has_active_tray(&self) -> bool {
        self.tray
            .lock()
            .ok()
            .is_some_and(|g| g.as_ref().is_some_and(SystemTray::is_active))
    }

    fn cancel_background_timers(&self) {
        *self.teardown_timer.borrow_mut() = None;
        *self.trim_timer.borrow_mut() = None;
    }

    fn schedule_memory_trim(self: &Rc<Self>, delay: Duration) {
        let timer = Timer::default();
        timer.start(TimerMode::SingleShot, delay, || {
            platform::trim_process_memory();
        });
        *self.trim_timer.borrow_mut() = Some(timer);
    }

    fn show_window(
        self: &Rc<Self>,
        open_new_task: bool,
        payload: Option<LaunchPayload>,
    ) -> Result<(), slint::PlatformError> {
        self.cancel_background_timers();

        if let Some(win) = self.window.borrow().as_ref() {
            restore_window(win);
            taskbar::attach_ui_thread_window();
            self.sync_taskbar_from_state();
            apply_new_task_request(win, open_new_task, payload, &self.shared);
            return Ok(());
        }

        let win = MainWindow::new()?;
        let (prefs, cached_sys_dark) = {
            let g = self
                .shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (g.prefs.clone(), g.system_dark)
        };

        // Slint requires `select_bundled_translation` to run after creating a component.
        apply_bundled_language(prefs.language);

        win.window().set_size(WindowSize::Logical(LogicalSize {
            width: prefs.window_width as f32,
            height: prefs.window_height as f32,
        }));

        // Snapshot system dark preference once before applying any manual override.
        let system_dark = match cached_sys_dark {
            Some(dark) => dark,
            None => {
                let detected = win.global::<Theme>().get_dark();
                let mut g = self
                    .shared
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.system_dark = Some(detected);
                detected
            }
        };
        win.global::<Theme>().set_system_dark(system_dark);

        let theme_idx = match prefs.theme {
            ThemeMode::System => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        };
        win.set_theme_index(theme_idx);
        win.invoke_apply_color_scheme(theme_idx);

        let lang_idx = match prefs.language {
            Lang::ZhTw => 0,
            Lang::En => 1,
        };
        win.set_lang_index(lang_idx);

        wire_window(
            &win,
            self.cmd_tx.clone(),
            self.exe_path.clone(),
            Arc::clone(&self.shared),
            Arc::clone(&self.tray),
        );
        hydrate_window_from_state(&win, &self.shared);

        // Intercept window close: tear down to system tray or perform graceful shutdown.
        {
            let host = Rc::clone(self);
            win.window().on_close_requested(move || {
                let close_to_tray = host
                    .shared
                    .lock()
                    .ok()
                    .is_some_and(|g| g.prefs.close_to_tray);
                if host.has_active_tray() && close_to_tray {
                    host.hide_to_tray();
                } else {
                    host.quit();
                }
                CloseRequestResponse::KeepWindowShown
            });
        }

        if let Ok(mut slot) = self.weak_slot.lock() {
            *slot = Some(win.as_weak());
        }

        let _ = self.cmd_tx.send(Command::SetUiVisible(true));
        win.show()?;
        taskbar::attach_ui_thread_window();
        self.sync_taskbar_from_state();
        apply_new_task_request(&win, open_new_task, payload, &self.shared);
        *self.window.borrow_mut() = Some(win);
        Ok(())
    }

    fn sync_taskbar_from_state(&self) {
        let state = {
            let g = self
                .shared
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            compute_taskbar_progress(&g.raw_downloading)
        };
        taskbar::update_ui_thread(state);
    }

    fn hide_to_tray(self: &Rc<Self>) {
        taskbar::clear_ui_thread();
        if let Some(win) = self.window.borrow().as_ref() {
            persist_window_state(win, &self.shared, &self.cmd_tx);
            let _ = win.hide();
        }

        if let Ok(mut slot) = self.weak_slot.lock() {
            *slot = None;
        }
        let _ = self.cmd_tx.send(Command::SetUiVisible(false));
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
    }

    fn quit(self: &Rc<Self>) {
        self.cancel_background_timers();
        taskbar::clear_ui_thread();
        if let Some(win) = self.window.borrow().as_ref() {
            persist_window_state(win, &self.shared, &self.cmd_tx);
            let _ = win.hide();
        }
        if let Ok(mut slot) = self.weak_slot.lock() {
            *slot = None;
        }
        let _ = self.cmd_tx.send(Command::Shutdown);

        let fallback = Timer::default();
        fallback.start(TimerMode::SingleShot, Duration::from_secs(8), || {
            let _ = slint::quit_event_loop();
        });
        *self.shutdown_timer.borrow_mut() = Some(fallback);
    }
}

fn main() {
    if let Err(err) = run_app() {
        eprintln!("FluxDL failed to start: {err}");
        std::process::exit(1);
    }
}

fn run_app() -> Result<(), Box<dyn std::error::Error>> {
    let cli = parse_cli_args(std::env::args().skip(1));

    // Enforce single instance unless running in explicit isolated test mode (`--allow-multiple`).
    let _single_guard = if cli.allow_multiple {
        None
    } else {
        match single_instance::acquire_or_wake_existing(&cli.payload) {
            Some(guard) => Some(guard),
            None => return Ok(()),
        }
    };

    select_renderer()?;

    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fluxdl.exe"));
    let exe_dir = exe_path
        .parent()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    fluxdl::app::updater::cleanup_old_update_artifacts(&exe_dir);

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

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let initial_payload = (!cli.payload.is_empty()).then_some(cli.payload);
    let shared_state = Arc::new(Mutex::new(SharedUiState::new(
        prefs.clone(),
        initial_conf_path,
        initial_payload.clone(),
    )));
    let tray_slot: Arc<Mutex<Option<SystemTray>>> = Arc::new(Mutex::new(None));
    let weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>> = Arc::new(Mutex::new(None));

    let host = Rc::new(WindowHost {
        window: RefCell::new(None),
        weak_slot: Arc::clone(&weak_slot),
        teardown_timer: RefCell::new(None),
        trim_timer: RefCell::new(None),
        shutdown_timer: RefCell::new(None),
        cmd_tx: cmd_tx.clone(),
        exe_path,
        shared: Arc::clone(&shared_state),
        tray: Arc::clone(&tray_slot),
    });

    // Thread-local handle so cross-thread tray callbacks dispatched via `invoke_from_event_loop`
    // can safely reach the UI-thread `WindowHost` without requiring `Send`.
    thread_local! {
        static UI_HOST: RefCell<Option<Rc<WindowHost>>> = const { RefCell::new(None) };
    }
    UI_HOST.with(|cell| {
        *cell.borrow_mut() = Some(Rc::clone(&host));
    });

    // Spawn native Windows system tray icon (if available).
    {
        let tx = cmd_tx.clone();
        let tray_instance = SystemTray::spawn(prefs.language, move |action| {
            let tx = tx.clone();
            let _ = slint::invoke_from_event_loop(move || match action {
                TrayAction::ShowWindow => {
                    UI_HOST.with(|cell| {
                        if let Some(h) = cell.borrow().as_ref() {
                            let _ = h.show_window(false, None);
                        }
                    });
                }
                TrayAction::NewTask => {
                    UI_HOST.with(|cell| {
                        if let Some(h) = cell.borrow().as_ref() {
                            let _ = h.show_window(true, None);
                        }
                    });
                }
                TrayAction::OpenPayload(payload) => {
                    UI_HOST.with(|cell| {
                        if let Some(h) = cell.borrow().as_ref() {
                            let _ = h.show_window(true, Some(payload));
                        }
                    });
                }
                TrayAction::ResumeAll => {
                    let _ = tx.send(Command::ResumeAll);
                }
                TrayAction::PauseAll => {
                    let _ = tx.send(Command::PauseAll);
                }
                TrayAction::Quit => {
                    UI_HOST.with(|cell| {
                        if let Some(h) = cell.borrow().as_ref() {
                            h.quit();
                        }
                    });
                }
            });
        });

        if let Ok(mut guard) = tray_slot.lock() {
            *guard = tray_instance;
        }
    }

    let on_restart_for_update: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {
        let _ = slint::invoke_from_event_loop(|| {
            UI_HOST.with(|cell| {
                if let Some(h) = cell.borrow().as_ref() {
                    h.quit();
                }
            });
        });
    });

    let sink = SlintUiSink::new(
        Arc::clone(&weak_slot),
        Arc::clone(&shared_state),
        Arc::clone(&tray_slot),
        cmd_tx.clone(),
        on_restart_for_update,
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
        let host_ref = Rc::clone(&host);
        let state = Arc::clone(&shared_state);
        clipboard_timer.start(TimerMode::Repeated, Duration::from_millis(900), move || {
            let (watch_enabled, backend_connected) = {
                let g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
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
                let _ = host_ref.show_window(true, Some(payload));
            }
        });
    }

    if cli.start_minimized && initial_payload.is_none() && host.has_active_tray() {
        let _ = cmd_tx.send(Command::SetUiVisible(false));
        host.schedule_memory_trim(Duration::from_millis(500));
    } else {
        host.show_window(false, None)?;
        host.schedule_memory_trim(Duration::from_millis(1500));
    }

    slint::run_event_loop_until_quit()?;

    // Release UI-thread window and thread-local references cleanly before exit.
    taskbar::clear_ui_thread();
    *host.window.borrow_mut() = None;
    host.cancel_background_timers();
    *host.shutdown_timer.borrow_mut() = None;
    UI_HOST.with(|cell| {
        *cell.borrow_mut() = None;
    });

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

fn apply_new_task_request(
    win: &MainWindow,
    open_new_task: bool,
    payload: Option<LaunchPayload>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    if let Some(p) = payload
        && !p.is_empty()
    {
        let connected = shared
            .lock()
            .ok()
            .is_some_and(|g| matches!(g.last_backend, BackendState::Connected { .. }));
        if connected {
            apply_launch_payload_to_window(win, &p);
        } else if let Ok(mut g) = shared.lock() {
            g.pending_launch_payload = Some(p);
        }
    } else if open_new_task {
        win.invoke_open_new_task_dialog();
    }
}

fn restore_window(win: &MainWindow) {
    win.window().set_minimized(false);
    let _ = win.show();
}

fn persist_window_state(
    win: &MainWindow,
    state: &Arc<Mutex<SharedUiState>>,
    tx: &mpsc::UnboundedSender<Command>,
) {
    let page_idx = match win.get_current_page() {
        NavPage::Downloads => 0,
        NavPage::Completed => 1,
        NavPage::Settings => 2,
    };
    let scale = win.window().scale_factor().max(0.5);
    let phys = win.window().size();
    let logical_w = (phys.width as f32 / scale).round() as u32;
    let logical_h = (phys.height as f32 / scale).round() as u32;

    let maybe_updated = {
        let mut g = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        g.current_page = page_idx;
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
        let _ = tx.send(Command::SavePrefs(updated));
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
