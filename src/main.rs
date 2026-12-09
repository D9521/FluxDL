#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bridge;

#[allow(clippy::all)]
mod ui_gen {
    slint::include_modules!();
}

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use fluxdl::app::command::Command;
use fluxdl::app::controller::{ControllerConfig, run as run_controller};
use fluxdl::app::prefs::{Lang, ThemeMode, load_prefs};
use fluxdl::config_sync::template::resolve_data_dir;
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use tokio::sync::mpsc;

use bridge::{SlintUiSink, apply_bundled_language, wire_window};
use ui_gen::{MainWindow, Theme};

fn main() {
    if let Err(err) = run_app() {
        eprintln!("FluxDL failed to start: {err}");
        std::process::exit(1);
    }
}

fn run_app() -> Result<(), Box<dyn std::error::Error>> {
    select_renderer()?;

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    let data_dir = resolve_data_dir(&exe_dir);
    let download_dir = dirs::download_dir().unwrap_or_else(|| data_dir.join("downloads"));
    let ui_ini_path = data_dir.join("ui.ini");
    let conf_path = data_dir.join("aria2.conf");

    let prefs = load_prefs(&ui_ini_path);

    let window = MainWindow::new()?;
    // Slint requires `select_bundled_translation` to run after creating the first component.
    apply_bundled_language(prefs.language);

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
    wire_window(&window, cmd_tx.clone(), conf_path, prefs);

    let sink = SlintUiSink::new(window.as_weak());
    let controller_cfg = ControllerConfig {
        data_dir,
        exe_dir,
        download_dir,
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

    // Intercept close: hide window immediately, request graceful aria2 shutdown, and quit on completion.
    let shutdown_timer: Rc<RefCell<Option<Timer>>> = Rc::new(RefCell::new(None));
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let timer_slot = Rc::clone(&shutdown_timer);
        window.window().on_close_requested(move || {
            if let Some(win) = weak.upgrade() {
                let _ = win.hide();
            }
            let _ = tx.send(Command::Shutdown);

            let fallback = Timer::default();
            fallback.start(TimerMode::SingleShot, Duration::from_secs(8), || {
                let _ = slint::quit_event_loop();
            });
            *timer_slot.borrow_mut() = Some(fallback);

            CloseRequestResponse::KeepWindowShown
        });
    }

    window.show()?;
    slint::run_event_loop_until_quit()?;

    // Ensure backend thread finishes cleanly even if the 8s fallback fired.
    let _ = cmd_tx.send(Command::Shutdown);
    let _ = backend_thread.join();

    Ok(())
}

fn select_renderer() -> Result<(), slint::PlatformError> {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return Ok(());
    }

    // Prefer FemtoVG (GPU-accelerated, compact) with automatic Software fallback.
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
