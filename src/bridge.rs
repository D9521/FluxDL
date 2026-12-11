//! Bridge between the background controller (`UiEvent` / `Command`), system tray, and Slint `MainWindow`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use fluxdl::app::command::Command;
use fluxdl::app::event::{
    BackendState, ConfErrorKind as AppConfErrorKind, Notice, SyncState, TaskKind as AppTaskKind,
    TaskState as AppTaskState, TaskView, UiEvent, UiSink,
};
use fluxdl::app::prefs::{Lang, ThemeMode, UiPrefs};
use fluxdl::config_sync::schema::{find_ui_setting, validate};
use fluxdl::platform;
use fluxdl::process_manager::generate_secret;
use fluxdl::view::diff::{DiffPlan, plan};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::tray::SystemTray;
use crate::ui_gen::{
    BackendStatus, ConfErrorKind, MainWindow, NoticeKind, SyncStatus, TaskKind, TaskRowData,
    TaskState,
};

/// Shared runtime UI state synchronized between callbacks, event sink, and tray actions.
pub struct SharedUiState {
    pub prefs: UiPrefs,
    pub active_conf_path: PathBuf,
    pub search_query: String,
    pub raw_downloading: Vec<TaskView>,
    pub raw_completed: Vec<TaskView>,
    pub shown_downloading: Vec<TaskView>,
    pub shown_completed: Vec<TaskView>,
}

impl SharedUiState {
    pub fn new(initial_prefs: UiPrefs, initial_conf: PathBuf) -> Self {
        Self {
            prefs: initial_prefs,
            active_conf_path: initial_conf,
            search_query: String::new(),
            raw_downloading: Vec::new(),
            raw_completed: Vec::new(),
            shown_downloading: Vec::new(),
            shown_completed: Vec::new(),
        }
    }
}

/// Event sink forwarding [`UiEvent`] safely onto the Slint UI event loop via `Weak`.
pub struct SlintUiSink {
    weak: Weak<MainWindow>,
    shared: Arc<Mutex<SharedUiState>>,
    tray: Arc<Mutex<Option<SystemTray>>>,
}

impl SlintUiSink {
    pub fn new(
        weak: Weak<MainWindow>,
        shared: Arc<Mutex<SharedUiState>>,
        tray: Arc<Mutex<Option<SystemTray>>>,
    ) -> Self {
        Self { weak, shared, tray }
    }
}

enum ModelUpdate {
    Rebuild(Vec<TaskView>),
    Patch(Vec<(usize, TaskView)>),
}

fn filter_tasks(tasks: &[TaskView], query: &str) -> Vec<TaskView> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return tasks.to_vec();
    }
    tasks
        .iter()
        .filter(|t| t.name.to_lowercase().contains(&q))
        .cloned()
        .collect()
}

fn compute_model_update(prev: &mut Vec<TaskView>, next: Vec<TaskView>) -> ModelUpdate {
    let update = match plan(prev, &next) {
        DiffPlan::Rebuild => ModelUpdate::Rebuild(next.clone()),
        DiffPlan::Patch(indices) => {
            let patches = indices
                .into_iter()
                .filter_map(|i| next.get(i).cloned().map(|v| (i, v)))
                .collect();
            ModelUpdate::Patch(patches)
        }
    };
    *prev = next;
    update
}

impl UiSink for SlintUiSink {
    fn emit(&self, ev: UiEvent) {
        match ev {
            UiEvent::Snapshot {
                stat,
                downloading,
                completed,
            } => {
                let total_dl = downloading.len().min(i32::MAX as usize) as i32;
                let total_comp = completed.len().min(i32::MAX as usize) as i32;
                let (dl_update, comp_update) = {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.raw_downloading = downloading;
                    guard.raw_completed = completed;
                    let filtered_dl = filter_tasks(&guard.raw_downloading, &guard.search_query);
                    let filtered_comp = filter_tasks(&guard.raw_completed, &guard.search_query);
                    let dl = compute_model_update(&mut guard.shown_downloading, filtered_dl);
                    let comp = compute_model_update(&mut guard.shown_completed, filtered_comp);
                    (dl, comp)
                };

                let weak = self.weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    win.set_down_speed(SharedString::from(stat.down_speed));
                    win.set_up_speed(SharedString::from(stat.up_speed));
                    win.set_active_count(stat.num_active.min(i32::MAX as u64) as i32);
                    win.set_total_downloading_count(total_dl);
                    win.set_total_completed_count(total_comp);

                    apply_model_update(win.get_downloading_tasks(), dl_update);
                    apply_model_update(win.get_completed_tasks(), comp_update);
                });
            }
            UiEvent::Backend(state) => {
                let weak = self.weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    match state {
                        BackendState::Starting => {
                            win.set_backend_status(BackendStatus::Starting);
                            win.set_backend_detail(SharedString::new());
                            win.set_active_rpc_endpoint(SharedString::new());
                        }
                        BackendState::Connected { version, rpc_port } => {
                            win.set_backend_status(BackendStatus::Connected);
                            win.set_aria2_version(SharedString::from(version));
                            win.set_backend_detail(SharedString::new());
                            win.set_active_rpc_endpoint(SharedString::from(format!(
                                "http://127.0.0.1:{rpc_port}/jsonrpc"
                            )));
                            win.set_banner_dismissed(false);
                        }
                        BackendState::NotFound => {
                            win.set_backend_status(BackendStatus::NotFound);
                            win.set_backend_detail(SharedString::new());
                            win.set_active_rpc_endpoint(SharedString::new());
                            win.set_banner_dismissed(false);
                        }
                        BackendState::StartFailed { detail } => {
                            win.set_backend_status(BackendStatus::StartFailed);
                            win.set_backend_detail(SharedString::from(first_line_summary(&detail)));
                            win.set_active_rpc_endpoint(SharedString::new());
                            win.set_banner_dismissed(false);
                        }
                        BackendState::Disconnected => {
                            win.set_backend_status(BackendStatus::Disconnected);
                            win.set_backend_detail(SharedString::new());
                            win.set_active_rpc_endpoint(SharedString::new());
                            win.set_banner_dismissed(false);
                        }
                        BackendState::Restarting => {
                            win.set_backend_status(BackendStatus::Restarting);
                            win.set_backend_detail(SharedString::new());
                            win.set_active_rpc_endpoint(SharedString::new());
                        }
                    }
                });
            }
            UiEvent::Settings(values) => {
                let weak = self.weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    apply_settings_to_window(&win, &values);
                });
            }
            UiEvent::ConfPathChanged { path, is_custom } => {
                {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.active_conf_path = path.clone();
                }
                let weak = self.weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    win.set_conf_path(SharedString::from(path.to_string_lossy().as_ref()));
                    win.set_conf_is_custom(is_custom);
                });
            }
            UiEvent::TaskFinished { name, succeeded } => {
                let (notify_enabled, lang) = {
                    let guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    (guard.prefs.notify_on_complete, guard.prefs.language)
                };
                if notify_enabled
                    && let Ok(tray_guard) = self.tray.lock()
                    && let Some(tray) = tray_guard.as_ref()
                {
                    let title = match (lang, succeeded) {
                        (Lang::ZhTw, true) => "下載完成",
                        (Lang::ZhTw, false) => "下載失敗",
                        (Lang::En, true) => "Download Complete",
                        (Lang::En, false) => "Download Failed",
                    };
                    tray.notify(title, &name, !succeeded);
                }
            }
            UiEvent::Sync(state) => {
                let weak = self.weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    match state {
                        SyncState::Synced => {
                            win.set_sync_status(SyncStatus::Synced);
                            win.set_restart_keys(SharedString::new());
                            win.set_conf_error_line(0);
                            win.set_conf_error_kind(ConfErrorKind::None);
                            win.set_conf_error_key(SharedString::new());
                        }
                        SyncState::Saving => {
                            win.set_sync_status(SyncStatus::Saving);
                        }
                        SyncState::RestartRequired(keys) => {
                            win.set_sync_status(SyncStatus::RestartRequired);
                            win.set_restart_keys(SharedString::from(keys.join(", ")));
                        }
                        SyncState::ConfError { line, kind, key } => {
                            win.set_sync_status(SyncStatus::ConfError);
                            win.set_conf_error_line(line.min(i32::MAX as usize) as i32);
                            win.set_conf_error_kind(map_conf_error_kind(kind));
                            win.set_conf_error_key(SharedString::from(key));
                            win.set_banner_dismissed(false);
                        }
                        SyncState::BackendPending => {
                            win.set_sync_status(SyncStatus::BackendPending);
                        }
                    }
                });
            }
            UiEvent::Notice(notice) => {
                let weak = self.weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    match notice {
                        Notice::TaskAdded => {
                            win.invoke_show_toast(NoticeKind::TaskAdded, SharedString::new(), 0);
                        }
                        Notice::TaskRetried => {
                            win.invoke_show_toast(NoticeKind::TaskRetried, SharedString::new(), 0);
                        }
                        Notice::CompletedCleared => {
                            win.invoke_show_toast(
                                NoticeKind::CompletedCleared,
                                SharedString::new(),
                                0,
                            );
                        }
                        Notice::Copied => {
                            win.invoke_show_toast(NoticeKind::Copied, SharedString::new(), 0);
                        }
                        Notice::AddFailed { detail } => {
                            win.invoke_show_toast(
                                NoticeKind::AddFailed,
                                SharedString::from(first_line_summary(&detail)),
                                0,
                            );
                        }
                        Notice::DeleteFilesFailed { count } => {
                            win.invoke_show_toast(
                                NoticeKind::DeleteFilesFailed,
                                SharedString::new(),
                                count.min(i32::MAX as usize) as i32,
                            );
                        }
                        Notice::ConfigReloaded => {
                            win.invoke_show_toast(
                                NoticeKind::ConfigReloaded,
                                SharedString::new(),
                                0,
                            );
                        }
                        Notice::ConfPathSwitched => {
                            win.invoke_show_toast(
                                NoticeKind::ConfPathSwitched,
                                SharedString::new(),
                                0,
                            );
                        }
                        Notice::InvalidSetting { key } => {
                            win.invoke_show_toast(
                                NoticeKind::InvalidSetting,
                                SharedString::from(key),
                                0,
                            );
                        }
                    }
                });
            }
            UiEvent::ShutdownComplete => {
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            }
        }
    }
}

/// Attaches task list models and wires all `MainWindow` callbacks to the background controller.
pub fn wire_window(
    window: &MainWindow,
    cmd_tx: UnboundedSender<Command>,
    exe_path: PathBuf,
    shared: Arc<Mutex<SharedUiState>>,
    tray: Arc<Mutex<Option<SystemTray>>>,
) {
    let dl_model = Rc::new(VecModel::<TaskRowData>::default());
    let comp_model = Rc::new(VecModel::<TaskRowData>::default());
    window.set_downloading_tasks(ModelRc::from(dl_model));
    window.set_completed_tasks(ModelRc::from(comp_model));

    {
        let guard = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        window.set_conf_path(SharedString::from(
            guard.active_conf_path.to_string_lossy().as_ref(),
        ));
        window.set_conf_is_custom(guard.prefs.conf_path.is_some());
        window.set_pref_close_to_tray(guard.prefs.close_to_tray);
        window.set_pref_notify_complete(guard.prefs.notify_on_complete);
    }
    window.set_pref_autostart(platform::is_autostart_enabled());

    // Synchronous validation for settings fields.
    window.on_validate_setting(|key, val| {
        find_ui_setting(key.as_str())
            .is_some_and(|spec| validate(&spec.kind, val.as_str().trim()).is_ok())
    });

    // Auto-fill clipboard URL/Magnet when opening New Task dialog if input is currently empty.
    {
        let weak = window.as_weak();
        window.on_prepare_new_task(move || {
            let Some(win) = weak.upgrade() else {
                return;
            };
            if win.get_new_task_uris_text().trim().is_empty()
                && let Some(clip) = platform::read_clipboard_text()
                && let Some(urls) = platform::extract_clipboard_download_urls(&clip)
            {
                win.set_new_task_uris_text(SharedString::from(urls));
            }
        });
    }

    // Live search filtering over cached snapshots.
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_search_changed(move |query| {
            let (dl_update, comp_update) = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.search_query = query.to_string();
                let filtered_dl = filter_tasks(&guard.raw_downloading, &guard.search_query);
                let filtered_comp = filter_tasks(&guard.raw_completed, &guard.search_query);
                let dl = compute_model_update(&mut guard.shown_downloading, filtered_dl);
                let comp = compute_model_update(&mut guard.shown_completed, filtered_comp);
                (dl, comp)
            };
            if let Some(win) = weak.upgrade() {
                apply_model_update(win.get_downloading_tasks(), dl_update);
                apply_model_update(win.get_completed_tasks(), comp_update);
            }
        });
    }

    // Submit new task (URLs / Magnet and/or .torrent).
    {
        let tx = cmd_tx.clone();
        window.on_submit_new_task(move |uris_text, torrent_path, save_dir| {
            let dir = {
                let trimmed = save_dir.as_str().trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            };

            let uris: Vec<String> = uris_text
                .as_str()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect();
            if !uris.is_empty() {
                let _ = tx.send(Command::AddUris {
                    uris,
                    dir: dir.clone(),
                });
            }

            let t_path = torrent_path.as_str().trim();
            if !t_path.is_empty() {
                let _ = tx.send(Command::AddTorrent {
                    path: PathBuf::from(t_path),
                    dir,
                });
            }
        });
    }

    // Pick .torrent file asynchronously without blocking the UI loop.
    {
        let weak = window.as_weak();
        window.on_pick_torrent(move || {
            let weak = weak.clone();
            let _ = slint::spawn_local(async move {
                let picked = rfd::AsyncFileDialog::new()
                    .add_filter("BitTorrent", &["torrent"])
                    .pick_file()
                    .await;
                if let (Some(handle), Some(win)) = (picked, weak.upgrade()) {
                    let path = handle.path();
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.to_string_lossy().into_owned());
                    win.set_new_task_torrent_path(SharedString::from(
                        path.to_string_lossy().as_ref(),
                    ));
                    win.set_new_task_torrent_name(SharedString::from(name));
                }
            });
        });
    }

    // Pick custom save directory inside New Task dialog.
    {
        let weak = window.as_weak();
        window.on_pick_new_task_dir(move || {
            let weak = weak.clone();
            let _ = slint::spawn_local(async move {
                let mut dialog = rfd::AsyncFileDialog::new();
                if let Some(win) = weak.upgrade() {
                    let cur = win.get_new_task_save_dir();
                    let fallback = win.get_setting_dir();
                    let start = if !cur.is_empty() {
                        cur.as_str()
                    } else {
                        fallback.as_str()
                    };
                    if !start.is_empty() && Path::new(start).is_dir() {
                        dialog = dialog.set_directory(start);
                    }
                }
                if let (Some(handle), Some(win)) = (dialog.pick_folder().await, weak.upgrade()) {
                    win.set_new_task_save_dir(SharedString::from(
                        handle.path().to_string_lossy().as_ref(),
                    ));
                }
            });
        });
    }

    // Pick default download folder in Settings.
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_pick_download_dir(move || {
            let weak = weak.clone();
            let tx = tx.clone();
            let _ = slint::spawn_local(async move {
                let mut dialog = rfd::AsyncFileDialog::new();
                if let Some(win) = weak.upgrade() {
                    let cur = win.get_setting_dir();
                    if !cur.is_empty() && Path::new(cur.as_str()).is_dir() {
                        dialog = dialog.set_directory(cur.as_str());
                    }
                }
                if let Some(handle) = dialog.pick_folder().await {
                    let path_str = handle.path().to_string_lossy().into_owned();
                    let _ = tx.send(Command::ApplySetting {
                        key: "dir".to_string(),
                        value: Some(path_str),
                    });
                }
            });
        });
    }

    // Task operations.
    {
        let tx = cmd_tx.clone();
        window.on_pause_task(move |gid| {
            let _ = tx.send(Command::Pause(gid.into()));
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_resume_task(move |gid| {
            let _ = tx.send(Command::Resume(gid.into()));
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_retry_task(move |gid| {
            let _ = tx.send(Command::Retry(gid.into()));
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_remove_task(move |gid, delete_files| {
            let _ = tx.send(Command::Remove {
                gid: gid.into(),
                delete_files,
            });
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_clear_completed(move || {
            let _ = tx.send(Command::ClearCompleted);
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_pause_all(move || {
            let _ = tx.send(Command::PauseAll);
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_resume_all(move || {
            let _ = tx.send(Command::ResumeAll);
        });
    }

    // Copy text to clipboard (RPC endpoint, RPC secret, task link).
    {
        let weak = window.as_weak();
        window.on_copy_text(move |text| {
            let s = text.as_str().trim();
            if !s.is_empty()
                && platform::copy_to_clipboard(s)
                && let Some(win) = weak.upgrade()
            {
                win.invoke_show_toast(NoticeKind::Copied, SharedString::new(), 0);
            }
        });
    }

    // OS file / folder openers.
    window.on_open_file(|path| {
        let p = path.as_str().trim();
        if !p.is_empty() {
            let _ = platform::open_path(Path::new(p));
        }
    });
    window.on_reveal_folder(|path, dir| {
        let p = path.as_str().trim();
        let d = dir.as_str().trim();
        let primary = if !p.is_empty() {
            Path::new(p)
        } else {
            Path::new(d)
        };
        let fallback = (!d.is_empty()).then(|| Path::new(d));
        if !primary.as_os_str().is_empty() {
            let _ = platform::reveal_in_folder_with_fallback(primary, fallback);
        }
    });

    // Settings updates.
    {
        let tx = cmd_tx.clone();
        window.on_apply_setting(move |key, val| {
            let k = key.to_string();
            let trimmed = val.as_str().trim();
            let value = if (k == "all-proxy" || k == "rpc-secret") && trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
            let _ = tx.send(Command::ApplySetting { key: k, value });
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_generate_rpc_secret(move || {
            if let Ok(full_hex) = generate_secret() {
                let token: String = full_hex.chars().take(24).collect();
                let _ = tx.send(Command::ApplySetting {
                    key: "rpc-secret".to_string(),
                    value: Some(token),
                });
            }
        });
    }

    // Desktop behavior preferences.
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_close_to_tray(move |enabled| {
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.close_to_tray = enabled;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let weak = window.as_weak();
        let exe = exe_path;
        window.on_set_autostart(move |enabled| {
            if platform::set_autostart(enabled, &exe).is_err()
                && let Some(win) = weak.upgrade()
            {
                win.set_pref_autostart(platform::is_autostart_enabled());
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_notify_complete(move |enabled| {
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.notify_on_complete = enabled;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }

    // Theme & language preferences.
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_theme_mode(move |idx| {
            let mode = match idx {
                1 => ThemeMode::Light,
                2 => ThemeMode::Dark,
                _ => ThemeMode::System,
            };
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.theme = mode;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        let tray_ref = Arc::clone(&tray);
        window.on_set_language(move |idx| {
            let lang = if idx == 1 { Lang::En } else { Lang::ZhTw };
            apply_bundled_language(lang);
            if let Ok(t) = tray_ref.lock()
                && let Some(tr) = t.as_ref()
            {
                tr.set_language(lang);
            }
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.language = lang;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }

    // Advanced config actions (open, switch custom path, reset path, reload, restart).
    {
        let state = Arc::clone(&shared);
        window.on_open_conf(move || {
            let path = {
                let g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.active_conf_path.clone()
            };
            let _ = platform::open_in_editor(&path);
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_pick_conf_path(move || {
            let tx = tx.clone();
            let state = Arc::clone(&state);
            let _ = slint::spawn_local(async move {
                let mut dialog =
                    rfd::AsyncFileDialog::new().add_filter("aria2 config", &["conf", "txt"]);
                let start_dir = {
                    let g = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    g.active_conf_path.parent().map(Path::to_path_buf)
                };
                if let Some(dir) = start_dir
                    && dir.is_dir()
                {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(handle) = dialog.pick_file().await {
                    let chosen = handle.path().to_path_buf();
                    let updated = {
                        let mut g = state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        g.prefs.conf_path = Some(chosen.clone());
                        g.prefs.clone()
                    };
                    let _ = tx.send(Command::SavePrefs(updated));
                    let _ = tx.send(Command::SwitchConfPath(Some(chosen)));
                }
            });
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_reset_conf_path(move || {
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.conf_path = None;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
            let _ = tx.send(Command::SwitchConfPath(None));
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_reload_conf(move || {
            let _ = tx.send(Command::ReloadConfig);
        });
    }
    {
        let tx = cmd_tx;
        window.on_restart_backend(move || {
            let _ = tx.send(Command::RestartBackend);
        });
    }
}

/// Switches bundled Slint translations at runtime.
pub fn apply_bundled_language(lang: Lang) {
    let code = match lang {
        Lang::ZhTw => "zh_TW",
        Lang::En => "",
    };
    let _ = slint::select_bundled_translation(code);
}

fn apply_model_update(model: ModelRc<TaskRowData>, update: ModelUpdate) {
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<TaskRowData>>() else {
        return;
    };
    match update {
        ModelUpdate::Rebuild(rows) => {
            let mapped: Vec<TaskRowData> = rows.into_iter().map(to_slint_row).collect();
            vec_model.set_vec(mapped);
        }
        ModelUpdate::Patch(patches) => {
            for (idx, row) in patches {
                if idx < vec_model.row_count() {
                    vec_model.set_row_data(idx, to_slint_row(row));
                }
            }
        }
    }
}

fn to_slint_row(v: TaskView) -> TaskRowData {
    TaskRowData {
        gid: SharedString::from(v.gid),
        name: SharedString::from(v.name),
        state: match v.state {
            AppTaskState::Active => TaskState::Active,
            AppTaskState::Waiting => TaskState::Waiting,
            AppTaskState::Paused => TaskState::Paused,
            AppTaskState::Error => TaskState::Error,
            AppTaskState::Complete => TaskState::Complete,
        },
        progress: v.progress,
        percent: SharedString::from(v.percent),
        completed: SharedString::from(v.completed),
        total: SharedString::from(v.total),
        speed: SharedString::from(v.speed),
        eta: SharedString::from(v.eta),
        kind: match v.kind {
            AppTaskKind::Http => TaskKind::Http,
            AppTaskKind::Bt => TaskKind::Bt,
            AppTaskKind::Magnet => TaskKind::Magnet,
        },
        path: SharedString::from(v.path),
        dir: SharedString::from(v.dir),
        error_code: SharedString::from(v.error_code),
        error_message: SharedString::from(v.error_message),
        primary_uri: SharedString::from(v.primary_uri),
    }
}

fn apply_settings_to_window(win: &MainWindow, values: &BTreeMap<&'static str, String>) {
    if let Some(v) = values.get("dir") {
        win.set_setting_dir(SharedString::from(v.as_str()));
    }
    if let Some(v) = values
        .get("max-concurrent-downloads")
        .and_then(|s| s.parse().ok())
    {
        win.set_setting_max_concurrent(v);
    }
    if let Some(v) = values
        .get("max-connection-per-server")
        .and_then(|s| s.parse().ok())
    {
        win.set_setting_max_conn_per_server(v);
    }
    if let Some(v) = values.get("split").and_then(|s| s.parse().ok()) {
        win.set_setting_split(v);
    }
    if let Some(v) = values.get("max-overall-download-limit") {
        win.set_setting_down_limit(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("max-overall-upload-limit") {
        win.set_setting_up_limit(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("all-proxy") {
        win.set_setting_proxy(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("seed-ratio") {
        win.set_setting_seed_ratio(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("rpc-listen-port") {
        win.set_setting_rpc_port(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("rpc-secret") {
        win.set_setting_rpc_secret(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("rpc-allow-origin-all") {
        win.set_setting_rpc_allow_origin(v == "true");
    }
    if let Some(v) = values.get("rpc-listen-all") {
        win.set_setting_rpc_listen_all(v == "true");
    }
    win.invoke_reset_settings_validation();
}

fn map_conf_error_kind(kind: AppConfErrorKind) -> ConfErrorKind {
    match kind {
        AppConfErrorKind::MissingEquals => ConfErrorKind::MissingEquals,
        AppConfErrorKind::EmptyKey => ConfErrorKind::EmptyKey,
        AppConfErrorKind::IndentedComment => ConfErrorKind::IndentedComment,
        AppConfErrorKind::BadValue => ConfErrorKind::BadValue,
    }
}

fn first_line_summary(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(text.trim());
    let max_chars = 140;
    if line.chars().count() > max_chars {
        let mut s: String = line.chars().take(max_chars).collect();
        s.push('…');
        s
    } else {
        line.to_string()
    }
}
