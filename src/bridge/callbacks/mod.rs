//! Slint `MainWindow` model initialization and callback wiring grouped by feature domain.

mod prefs;
mod settings;
mod tasks;

use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use fluxdl::app::command::Command;
use fluxdl::app::prefs::UiPrefs;
use fluxdl::app::updater::CURRENT_VERSION;
use fluxdl::config_sync::schema::{find_ui_setting, validate};
use fluxdl::platform;
use slint::{ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::bridge_sync::{first_line_summary, set_recent_dirs_model};
use crate::tray::SystemTray;
use crate::ui_gen::{
    AppPrefsData, MainWindow, NoticeKind, RecentDirItem, SettingSearchHit, TaskFileRowData,
    TaskRowData,
};

use super::{SharedUiState, lock_unpoisoned, send_cmd};

/// Attaches task list models and wires all `MainWindow` callbacks to the background controller.
pub fn wire_window(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    exe_path: PathBuf,
    shared: &Arc<Mutex<SharedUiState>>,
    tray: &Arc<Mutex<Option<SystemTray>>>,
) {
    init_window_models_and_prefs(window, shared);
    tasks::wire_task_filters(window, shared);
    tasks::wire_new_task_callbacks(window, cmd_tx, shared);
    tasks::wire_task_actions(window, cmd_tx);
    super::selection::wire_selection_callbacks(window, cmd_tx, shared);
    tasks::wire_clipboard_and_os_actions(window, shared);
    settings::wire_settings_callbacks(window, cmd_tx, shared);
    prefs::wire_preference_callbacks(window, cmd_tx, exe_path, shared, tray);
    settings::wire_config_callbacks(window, cmd_tx, shared);
}

fn init_window_models_and_prefs(window: &MainWindow, shared: &Mutex<SharedUiState>) {
    window.set_downloading_tasks(ModelRc::from(Rc::new(VecModel::<TaskRowData>::default())));
    window.set_completed_tasks(ModelRc::from(Rc::new(VecModel::<TaskRowData>::default())));
    window.set_recent_dirs(ModelRc::from(Rc::new(VecModel::<RecentDirItem>::default())));
    window.set_task_detail_files(ModelRc::from(Rc::new(
        VecModel::<TaskFileRowData>::default(),
    )));
    window.set_settings_search_results(ModelRc::from(Rc::new(
        VecModel::<SettingSearchHit>::default(),
    )));

    let autostart = platform::is_autostart_enabled();
    {
        let guard = lock_unpoisoned(shared);
        window.set_conf_path(SharedString::from(
            guard.active_conf_path.to_string_lossy().as_ref(),
        ));
        window.set_conf_is_custom(guard.conf_is_custom);
        window.set_prefs(AppPrefsData {
            theme_index: guard.prefs.theme.to_index(),
            lang_index: guard.prefs.language.to_index(),
            close_to_tray: guard.prefs.close_to_tray,
            autostart,
            notify_complete: guard.prefs.notify_on_complete,
            clipboard_prefill: guard.prefs.clipboard_prefill,
            watch_clipboard: guard.prefs.watch_clipboard,
            default_delete_files: guard.prefs.default_delete_files,
            after_all_done: guard.prefs.after_all_done.to_index(),
            update_mode: guard.prefs.update_mode.to_index(),
        });
        window.set_current_version(SharedString::from(CURRENT_VERSION));
        set_recent_dirs_model(window, &guard.prefs.recent_dirs);
    }

    window.on_validate_setting(|key, val| {
        find_ui_setting(key.as_str())
            .is_some_and(|spec| validate(&spec.kind, val.as_str().trim()).is_ok())
    });
    window.on_is_non_blank(|text| !text.as_str().trim().is_empty());
}

pub(super) fn update_and_save_prefs(
    state: &Mutex<SharedUiState>,
    tx: &UnboundedSender<Command>,
    mutate: impl FnOnce(&mut UiPrefs),
) {
    let maybe_updated = {
        let mut g = lock_unpoisoned(state);
        let prev = g.prefs.clone();
        mutate(&mut g.prefs);
        (g.prefs != prev).then(|| g.prefs.clone())
    };
    if let Some(updated) = maybe_updated {
        send_cmd(tx, Command::SavePrefs(updated));
    }
}

pub(super) fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn show_action_error(weak: &Weak<MainWindow>, err: &str) {
    if let Some(win) = weak.upgrade() {
        win.invoke_show_toast(
            NoticeKind::ActionFailed,
            SharedString::from(first_line_summary(err)),
            0,
        );
    }
}

pub(super) fn spawn_ui_local<F: Future<Output = ()> + 'static>(future: F) {
    if let Err(err) = slint::spawn_local(future) {
        fluxdl::logging::warn(&format!("slint::spawn_local failed: {err}"));
    }
}
