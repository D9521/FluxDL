//! Bridge between the background controller (`UiEvent` / `Command`), system tray, taskbar, and Slint `MainWindow`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use fluxdl::app::command::{Command, TaskOptions};
use fluxdl::app::event::{
    BackendState, GlobalView, SyncState, TaskView, UiEvent, UiSink, UpdateStatus as AppUpdateStatus,
};
use fluxdl::app::prefs::{AfterAllDone, Lang, ThemeMode, UiPrefs, UpdateMode};
use fluxdl::app::updater::CURRENT_VERSION;
use fluxdl::config_sync::schema::{find_ui_setting, validate};
use fluxdl::platform;
use fluxdl::process_manager::generate_secret;
use fluxdl::view::diff::{DiffPlan, plan};
use fluxdl::view::filter::{
    TaskSortBy, TaskStatusFilter, count_download_statuses, filter_and_sort_downloads,
    filter_by_query,
};
use fluxdl::view::settings_search::search_settings;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::bridge_sync::{
    ModelUpdate, apply_backend_to_window, apply_launch_payload, apply_model_update,
    apply_notice_toast, apply_settings_to_window, apply_sync_to_window,
    apply_update_status_to_window, set_recent_dirs_model, set_settings_search_results,
    to_slint_detail, to_slint_file_row,
};
use crate::single_instance::LaunchPayload;
use crate::taskbar::{self, compute_taskbar_progress};
use crate::tray::{SystemTray, format_tray_tooltip};
use crate::ui_gen::{
    MainWindow, NavPage, NoticeKind, RecentDirItem, SettingSearchHit, TaskFileRowData, TaskRowData,
};

/// Shared runtime UI state synchronized between callbacks, event sink, and tray actions.
pub struct SharedUiState {
    pub prefs: UiPrefs,
    pub active_conf_path: PathBuf,
    pub conf_is_custom: bool,
    pub search_query: String,
    pub status_filter: TaskStatusFilter,
    pub sort_by: TaskSortBy,
    pub settings_search_query: String,
    /// Last active navigation page index (`0=downloads`, `1=completed`, `2=settings`).
    pub current_page: u8,
    pub last_seen_clipboard: Option<String>,
    pub raw_downloading: Vec<TaskView>,
    pub raw_completed: Vec<TaskView>,
    pub shown_downloading: Vec<TaskView>,
    pub shown_completed: Vec<TaskView>,
    pub last_stat: GlobalView,
    pub last_backend: BackendState,
    pub last_settings: BTreeMap<&'static str, String>,
    pub last_sync: SyncState,
    pub last_update: AppUpdateStatus,
    pub startup_update_checked: bool,
    pub updating_trackers: bool,
    pub shutdown_pending: bool,
    pub system_dark: Option<bool>,
    pub pending_launch_payload: Option<LaunchPayload>,
}

impl SharedUiState {
    pub fn new(
        initial_prefs: UiPrefs,
        initial_conf: PathBuf,
        initial_payload: Option<LaunchPayload>,
    ) -> Self {
        let conf_is_custom = initial_prefs.conf_path.is_some();
        let initial_clip = if initial_prefs.watch_clipboard {
            platform::read_clipboard_text()
        } else {
            None
        };
        Self {
            prefs: initial_prefs,
            active_conf_path: initial_conf,
            conf_is_custom,
            search_query: String::new(),
            status_filter: TaskStatusFilter::All,
            sort_by: TaskSortBy::Default,
            settings_search_query: String::new(),
            current_page: 0,
            last_seen_clipboard: initial_clip,
            raw_downloading: Vec::new(),
            raw_completed: Vec::new(),
            shown_downloading: Vec::new(),
            shown_completed: Vec::new(),
            last_stat: GlobalView::default(),
            last_backend: BackendState::Starting,
            last_settings: BTreeMap::new(),
            last_sync: SyncState::Synced,
            last_update: AppUpdateStatus::Idle,
            startup_update_checked: false,
            updating_trackers: false,
            shutdown_pending: false,
            system_dark: None,
            pending_launch_payload: initial_payload,
        }
    }
}

/// Frees cached UI task snapshots while the window is torn down in the system tray.
pub fn release_hidden_ui_caches(shared: &Arc<Mutex<SharedUiState>>) {
    let mut guard = shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    guard.raw_downloading = Vec::new();
    guard.raw_completed = Vec::new();
    guard.shown_downloading = Vec::new();
    guard.shown_completed = Vec::new();
}

/// Pre-fills `NewTaskDialog` with URLs and/or a `.torrent` path and opens it.
pub fn apply_launch_payload_to_window(win: &MainWindow, payload: &LaunchPayload) {
    apply_launch_payload(win, payload);
}

/// Event sink forwarding [`UiEvent`] safely onto the Slint UI event loop via a replaceable `Weak`.
pub struct SlintUiSink {
    weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
    shared: Arc<Mutex<SharedUiState>>,
    tray: Arc<Mutex<Option<SystemTray>>>,
    cmd_tx: UnboundedSender<Command>,
    on_restart_for_update: Arc<dyn Fn() + Send + Sync>,
}

impl SlintUiSink {
    pub fn new(
        weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
        shared: Arc<Mutex<SharedUiState>>,
        tray: Arc<Mutex<Option<SystemTray>>>,
        cmd_tx: UnboundedSender<Command>,
        on_restart_for_update: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            weak_slot,
            shared,
            tray,
            cmd_tx,
            on_restart_for_update,
        }
    }

    fn current_weak(&self) -> Option<Weak<MainWindow>> {
        self.weak_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

fn update_tray_tooltip(tray: &Arc<Mutex<Option<SystemTray>>>, lang: Lang, stat: &GlobalView) {
    if let Ok(guard) = tray.lock()
        && let Some(tr) = guard.as_ref()
    {
        let tip = format_tray_tooltip(lang, &stat.down_speed, stat.num_active);
        tr.set_tooltip(&tip);
    }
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
                let counts = count_download_statuses(&downloading);
                let total_dl = counts.all.min(i32::MAX as usize) as i32;
                let total_comp = completed.len().min(i32::MAX as usize) as i32;
                let active_dl = counts.active.min(i32::MAX as usize) as i32;
                let paused_dl = counts.paused.min(i32::MAX as usize) as i32;
                let failed_dl = counts.error.min(i32::MAX as usize) as i32;
                let taskbar_state = compute_taskbar_progress(&downloading);

                let (lang, dl_update, comp_update) = {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.last_stat = stat.clone();
                    guard.raw_downloading = downloading;
                    guard.raw_completed = completed;
                    let filtered_dl = filter_and_sort_downloads(
                        &guard.raw_downloading,
                        &guard.search_query,
                        guard.status_filter,
                        guard.sort_by,
                    );
                    let filtered_comp = filter_by_query(&guard.raw_completed, &guard.search_query);
                    let dl = compute_model_update(&mut guard.shown_downloading, filtered_dl);
                    let comp = compute_model_update(&mut guard.shown_completed, filtered_comp);
                    (guard.prefs.language, dl, comp)
                };

                update_tray_tooltip(&self.tray, lang, &stat);

                let Some(weak) = self.current_weak() else {
                    return;
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    win.set_down_speed(SharedString::from(stat.down_speed));
                    win.set_up_speed(SharedString::from(stat.up_speed));
                    win.set_active_count(stat.num_active.min(i32::MAX as u64) as i32);
                    win.set_total_downloading_count(total_dl);
                    win.set_total_completed_count(total_comp);
                    win.set_count_active_downloads(active_dl);
                    win.set_count_paused_downloads(paused_dl);
                    win.set_count_failed_downloads(failed_dl);

                    apply_model_update(win.get_downloading_tasks(), dl_update);
                    apply_model_update(win.get_completed_tasks(), comp_update);
                    taskbar::update_ui_thread(taskbar_state);
                });
            }
            UiEvent::TrayStat(stat) => {
                let lang = {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.last_stat = stat.clone();
                    guard.prefs.language
                };
                update_tray_tooltip(&self.tray, lang, &stat);
            }
            UiEvent::TaskDetail(detail) => {
                let Some(weak) = self.current_weak() else {
                    return;
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    if !win.get_task_detail_open()
                        || win.get_task_detail_data().gid.as_str() != detail.gid
                    {
                        return;
                    }
                    win.set_task_detail_data(to_slint_detail(&detail));
                    if !win.get_task_detail_selection_dirty()
                        && let Some(vec_model) = win
                            .get_task_detail_files()
                            .as_any()
                            .downcast_ref::<VecModel<TaskFileRowData>>()
                    {
                        let rows: Vec<TaskFileRowData> =
                            detail.files.iter().map(to_slint_file_row).collect();
                        vec_model.set_vec(rows);
                    }
                });
            }
            UiEvent::TaskDetailFailed { gid } => {
                let Some(weak) = self.current_weak() else {
                    return;
                };
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    if win.get_task_detail_open() && win.get_task_detail_data().gid.as_str() == gid
                    {
                        win.set_task_detail_open(false);
                    }
                });
            }
            UiEvent::TrackersUpdating(active) => {
                {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.updating_trackers = active;
                }
                if let Some(weak) = self.current_weak() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = weak.upgrade() {
                            win.set_updating_trackers(active);
                        }
                    });
                }
            }
            UiEvent::UpdateState(status) => {
                {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.last_update = status.clone();
                }
                if let Some(weak) = self.current_weak() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = weak.upgrade() {
                            apply_update_status_to_window(&win, &status, true);
                        }
                    });
                }
            }
            UiEvent::RestartForUpdate => {
                (self.on_restart_for_update)();
            }
            UiEvent::Backend(state) => {
                let (pending_payload, startup_update_cmd) = {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.last_backend = state.clone();
                    if matches!(state, BackendState::Connected { .. }) {
                        let cmd = if !guard.startup_update_checked {
                            guard.startup_update_checked = true;
                            match guard.prefs.update_mode {
                                UpdateMode::Off => None,
                                UpdateMode::Notify => Some(Command::CheckForUpdates {
                                    manual: false,
                                    auto_install: false,
                                }),
                                UpdateMode::Auto => Some(Command::CheckForUpdates {
                                    manual: false,
                                    auto_install: true,
                                }),
                            }
                        } else {
                            None
                        };
                        (guard.pending_launch_payload.take(), cmd)
                    } else {
                        (None, None)
                    }
                };
                if let Some(cmd) = startup_update_cmd {
                    let _ = self.cmd_tx.send(cmd);
                }
                if let Some(weak) = self.current_weak() {
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = weak.upgrade() else {
                            return;
                        };
                        apply_backend_to_window(&win, &state, true);
                        if let Some(payload) = pending_payload {
                            apply_launch_payload(&win, &payload);
                        }
                    });
                }
            }
            UiEvent::Settings(values) => {
                {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.last_settings = values.clone();
                }
                if let Some(weak) = self.current_weak() {
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = weak.upgrade() else {
                            return;
                        };
                        apply_settings_to_window(&win, &values);
                    });
                }
            }
            UiEvent::ConfPathChanged { path, is_custom } => {
                {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.active_conf_path = path.clone();
                    guard.conf_is_custom = is_custom;
                }
                if let Some(weak) = self.current_weak() {
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = weak.upgrade() else {
                            return;
                        };
                        win.set_conf_path(SharedString::from(path.to_string_lossy().as_ref()));
                        win.set_conf_is_custom(is_custom);
                    });
                }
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
            UiEvent::AllTasksCompleted => {
                let (action, lang) = {
                    let guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    (guard.prefs.after_all_done, guard.prefs.language)
                };
                match action {
                    AfterAllDone::None => {}
                    AfterAllDone::Sleep => {
                        let weak = self.current_weak();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(win) = weak.and_then(|w| w.upgrade()) {
                                win.invoke_show_toast(
                                    NoticeKind::SleepTriggered,
                                    SharedString::new(),
                                    0,
                                );
                            }
                            let _ = platform::suspend_system();
                        });
                    }
                    AfterAllDone::Shutdown => {
                        if platform::schedule_shutdown(60).is_ok() {
                            {
                                let mut guard = self
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                guard.shutdown_pending = true;
                            }
                            if let Ok(tray_guard) = self.tray.lock()
                                && let Some(tray) = tray_guard.as_ref()
                            {
                                let (title, body) = match lang {
                                    Lang::ZhTw => {
                                        ("所有下載已完成", "系統將於 60 秒後關機，可於設置中取消")
                                    }
                                    Lang::En => (
                                        "All Downloads Finished",
                                        "System will shut down in 60s (cancel in Settings)",
                                    ),
                                };
                                tray.notify(title, body, false);
                            }
                            if let Some(weak) = self.current_weak() {
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = weak.upgrade() {
                                        win.set_shutdown_pending(true);
                                        win.invoke_show_toast(
                                            NoticeKind::ShutdownScheduled,
                                            SharedString::new(),
                                            0,
                                        );
                                    }
                                });
                            }
                        }
                    }
                }
            }
            UiEvent::Sync(state) => {
                {
                    let mut guard = self
                        .shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.last_sync = state.clone();
                }
                if let Some(weak) = self.current_weak() {
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(win) = weak.upgrade() else {
                            return;
                        };
                        apply_sync_to_window(&win, &state, true);
                    });
                }
            }
            UiEvent::Notice(notice) => {
                let Some(weak) = self.current_weak() else {
                    return;
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = weak.upgrade() {
                        apply_notice_toast(&win, notice);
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
    window.set_downloading_tasks(ModelRc::from(Rc::new(VecModel::<TaskRowData>::default())));
    window.set_completed_tasks(ModelRc::from(Rc::new(VecModel::<TaskRowData>::default())));
    window.set_recent_dirs(ModelRc::from(Rc::new(VecModel::<RecentDirItem>::default())));
    window.set_task_detail_files(ModelRc::from(Rc::new(
        VecModel::<TaskFileRowData>::default(),
    )));
    window.set_settings_search_results(ModelRc::from(Rc::new(
        VecModel::<SettingSearchHit>::default(),
    )));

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
        window.set_pref_clipboard_prefill(guard.prefs.clipboard_prefill);
        window.set_pref_watch_clipboard(guard.prefs.watch_clipboard);
        window.set_pref_default_delete_files(guard.prefs.default_delete_files);
        window.set_pref_after_all_done(guard.prefs.after_all_done.to_index());
        window.set_pref_update_mode(guard.prefs.update_mode.to_index());
        window.set_current_version(SharedString::from(CURRENT_VERSION));
        set_recent_dirs_model(window, &guard.prefs.recent_dirs);
    }
    window.set_pref_autostart(platform::is_autostart_enabled());

    // Synchronous validation for settings fields.
    window.on_validate_setting(|key, val| {
        find_ui_setting(key.as_str())
            .is_some_and(|spec| validate(&spec.kind, val.as_str().trim()).is_ok())
    });

    // Auto-fill clipboard URL/Magnet when opening New Task dialog if enabled and input is empty.
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_prepare_new_task(move || {
            let enabled = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .prefs
                .clipboard_prefill;
            if !enabled {
                return;
            }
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

    // Live search, status filter, and sort over cached snapshots (U5).
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_search_changed(move |query| {
            let (dl_update, comp_update) = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.search_query = query.to_string();
                let filtered_dl = filter_and_sort_downloads(
                    &guard.raw_downloading,
                    &guard.search_query,
                    guard.status_filter,
                    guard.sort_by,
                );
                let filtered_comp = filter_by_query(&guard.raw_completed, &guard.search_query);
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
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_status_filter_changed(move |idx| {
            let dl_update = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.status_filter = TaskStatusFilter::from_index(idx);
                let filtered_dl = filter_and_sort_downloads(
                    &guard.raw_downloading,
                    &guard.search_query,
                    guard.status_filter,
                    guard.sort_by,
                );
                compute_model_update(&mut guard.shown_downloading, filtered_dl)
            };
            if let Some(win) = weak.upgrade() {
                apply_model_update(win.get_downloading_tasks(), dl_update);
            }
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_sort_by_changed(move |idx| {
            let dl_update = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.sort_by = TaskSortBy::from_index(idx);
                let filtered_dl = filter_and_sort_downloads(
                    &guard.raw_downloading,
                    &guard.search_query,
                    guard.status_filter,
                    guard.sort_by,
                );
                compute_model_update(&mut guard.shown_downloading, filtered_dl)
            };
            if let Some(win) = weak.upgrade() {
                apply_model_update(win.get_downloading_tasks(), dl_update);
            }
        });
    }

    // U14: Bilingual live settings keyword search.
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_settings_search_changed(move |query| {
            let lang = {
                let mut guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.settings_search_query = query.to_string();
                guard.prefs.language
            };
            let hits = search_settings(query.as_str(), lang, 8);
            if let Some(win) = weak.upgrade() {
                set_settings_search_results(&win, hits);
            }
        });
    }

    // Submit new task (URLs / Magnet and/or .torrent) with U1 advanced options & U2 recent dirs.
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_submit_new_task(move |uris_text, torrent_path, save_dir, raw_opts| {
            let dir = non_empty_trimmed(save_dir.as_str());
            if let Some(ref d) = dir {
                let maybe_prefs = {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard.prefs.record_recent_dir(d) {
                        Some(guard.prefs.clone())
                    } else {
                        None
                    }
                };
                if let Some(updated) = maybe_prefs {
                    if let Some(win) = weak.upgrade() {
                        set_recent_dirs_model(&win, &updated.recent_dirs);
                    }
                    let _ = tx.send(Command::SavePrefs(updated));
                }
            }

            let options = TaskOptions {
                out: non_empty_trimmed(raw_opts.out_filename.as_str()),
                referer: non_empty_trimmed(raw_opts.referer.as_str()),
                cookie: non_empty_trimmed(raw_opts.cookie.as_str()),
                all_proxy: non_empty_trimmed(raw_opts.proxy.as_str()),
                max_connection_per_server: non_empty_trimmed(raw_opts.max_conn.as_str()),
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
                    options: options.clone(),
                });
            }

            let t_path = torrent_path.as_str().trim();
            if !t_path.is_empty() {
                let _ = tx.send(Command::AddTorrent {
                    path: PathBuf::from(t_path),
                    dir,
                    options,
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

    // Task operations (including U4, U6, U7, U8, U11).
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
        window.on_retry_all_failed(move || {
            let _ = tx.send(Command::RetryAllFailed);
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_clear_failed(move || {
            let _ = tx.send(Command::ClearFailed);
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_prioritize_task(move |gid| {
            let _ = tx.send(Command::PrioritizeTask(gid.into()));
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_redownload_task(move |uri, dir| {
            let trimmed = uri.as_str().trim();
            if !trimmed.is_empty() {
                let _ = tx.send(Command::AddUris {
                    uris: vec![trimmed.to_string()],
                    dir: non_empty_trimmed(dir.as_str()),
                    options: TaskOptions::default(),
                });
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        let weak = window.as_weak();
        window.on_fetch_task_detail(move |gid| {
            if let Some(win) = weak.upgrade()
                && !win.get_task_detail_selection_dirty()
                && win.get_task_detail_data().gid.as_str() != gid.as_str()
                && let Some(vec_model) = win
                    .get_task_detail_files()
                    .as_any()
                    .downcast_ref::<VecModel<TaskFileRowData>>()
            {
                vec_model.set_vec(Vec::new());
            }
            let _ = tx.send(Command::FetchTaskDetail(gid.into()));
        });
    }
    {
        let weak = window.as_weak();
        window.on_toggle_file_selection(move |idx| {
            let Some(win) = weak.upgrade() else {
                return;
            };
            let model = win.get_task_detail_files();
            let Some(vec_model) = model.as_any().downcast_ref::<VecModel<TaskFileRowData>>() else {
                return;
            };
            let i = idx as usize;
            if let Some(mut row) = vec_model.row_data(i) {
                row.selected = !row.selected;
                vec_model.set_row_data(i, row);
                win.set_task_detail_selection_dirty(true);
            }
        });
    }
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_apply_file_selection(move |gid| {
            let Some(win) = weak.upgrade() else {
                return;
            };
            let model = win.get_task_detail_files();
            let mut selected = Vec::new();
            for i in 0..model.row_count() {
                if let Some(row) = model.row_data(i)
                    && row.selected
                    && row.index > 0
                {
                    selected.push(row.index as u64);
                }
            }
            if selected.is_empty() {
                win.invoke_show_toast(NoticeKind::FileSelectionEmpty, SharedString::new(), 0);
                return;
            }
            win.set_task_detail_selection_dirty(false);
            let _ = tx.send(Command::SelectTaskFiles {
                gid: gid.into(),
                selected_indices: selected,
            });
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

    // Copy text to clipboard (RPC endpoint, RPC secret, task link, local path, error report).
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_copy_text(move |text| {
            let s = text.as_str().trim();
            if !s.is_empty() && platform::copy_to_clipboard(s) {
                {
                    let mut g = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    g.last_seen_clipboard = Some(s.to_string());
                }
                if let Some(win) = weak.upgrade() {
                    win.invoke_show_toast(NoticeKind::Copied, SharedString::new(), 0);
                }
            }
        });
    }

    // OS file / folder openers (U11: explicit toast when completed file is missing).
    {
        let weak = window.as_weak();
        window.on_open_file(move |path| {
            let p = path.as_str().trim();
            if p.is_empty() {
                return;
            }
            let target = Path::new(p);
            if !target.exists() {
                if let Some(win) = weak.upgrade() {
                    win.invoke_show_toast(NoticeKind::FileNotFound, SharedString::new(), 0);
                }
                return;
            }
            if let Err(err) = platform::open_path(target)
                && let Some(win) = weak.upgrade()
            {
                if err.kind() == std::io::ErrorKind::NotFound {
                    win.invoke_show_toast(NoticeKind::FileNotFound, SharedString::new(), 0);
                } else {
                    win.invoke_show_toast(
                        NoticeKind::ActionFailed,
                        SharedString::from(err.to_string()),
                        0,
                    );
                }
            }
        });
    }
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

    // Settings updates & U9 quick throttle + U15 ecosystem helpers.
    {
        let tx = cmd_tx.clone();
        window.on_apply_setting(move |key, val| {
            let k = key.to_string();
            let normalized = if k == "bt-tracker" {
                val.as_str()
                    .split([',', '\n', '\r', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(",")
            } else {
                val.as_str().trim().to_string()
            };
            let is_optional_text = matches!(
                k.as_str(),
                "all-proxy" | "rpc-secret" | "no-proxy" | "user-agent" | "bt-tracker"
            );
            let value = if is_optional_text && normalized.is_empty() {
                None
            } else {
                Some(normalized)
            };
            let _ = tx.send(Command::ApplySetting { key: k, value });
        });
    }
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_quick_set_down_limit(move |limit| {
            let val = limit.as_str().trim().to_string();
            let _ = tx.send(Command::ApplySetting {
                key: "max-overall-download-limit".to_string(),
                value: Some(val.clone()),
            });
            if let Some(win) = weak.upgrade() {
                win.invoke_show_toast(NoticeKind::SpeedLimitChanged, SharedString::from(val), 0);
            }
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
    {
        let tx = cmd_tx.clone();
        window.on_enable_browser_integration(move || {
            let _ = tx.send(Command::EnableBrowserIntegration);
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_update_public_trackers(move || {
            let _ = tx.send(Command::UpdatePublicTrackers);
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
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_clipboard_prefill(move |enabled| {
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.clipboard_prefill = enabled;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_watch_clipboard(move |enabled| {
            let current_clip = if enabled {
                platform::read_clipboard_text()
            } else {
                None
            };
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.watch_clipboard = enabled;
                // Snapshot current clipboard when enabling so stale links do not pop up immediately.
                g.last_seen_clipboard = current_clip;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_default_delete_files(move |enabled| {
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.default_delete_files = enabled;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_after_all_done(move |idx| {
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.after_all_done = AfterAllDone::from_index(idx);
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        window.on_set_update_mode(move |idx| {
            let mode = UpdateMode::from_index(idx);
            let updated = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.update_mode = mode;
                g.prefs.clone()
            };
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_check_for_updates(move || {
            let _ = tx.send(Command::CheckForUpdates {
                manual: true,
                auto_install: false,
            });
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_install_update(move || {
            let _ = tx.send(Command::InstallUpdate);
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(&shared);
        window.on_cancel_shutdown(move || {
            let _ = platform::cancel_scheduled_shutdown();
            {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.shutdown_pending = false;
            }
            if let Some(win) = weak.upgrade() {
                win.set_shutdown_pending(false);
                win.invoke_show_toast(NoticeKind::ShutdownCancelled, SharedString::new(), 0);
            }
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
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let state = Arc::clone(&shared);
        let tray_ref = Arc::clone(&tray);
        window.on_set_language(move |idx| {
            let lang = if idx == 1 { Lang::En } else { Lang::ZhTw };
            apply_bundled_language(lang);
            let (updated, stat, settings_q) = {
                let mut g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.prefs.language = lang;
                (
                    g.prefs.clone(),
                    g.last_stat.clone(),
                    g.settings_search_query.clone(),
                )
            };
            if let Ok(t) = tray_ref.lock()
                && let Some(tr) = t.as_ref()
            {
                tr.set_language(lang);
                let tip = format_tray_tooltip(lang, &stat.down_speed, stat.num_active);
                tr.set_tooltip(&tip);
            }
            if !settings_q.is_empty()
                && let Some(win) = weak.upgrade()
            {
                set_settings_search_results(&win, search_settings(&settings_q, lang, 8));
            }
            let _ = tx.send(Command::SavePrefs(updated));
        });
    }

    // Advanced config actions (open, open folder, switch custom path, reset path, reload, restart).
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
        let state = Arc::clone(&shared);
        window.on_open_conf_dir(move || {
            let path = {
                let g = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                g.active_conf_path.clone()
            };
            let _ = platform::reveal_in_folder(&path);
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

/// Hydrates a newly created `MainWindow` with the latest backend, settings, sync, and task state.
pub fn hydrate_window_from_state(win: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    let (
        stat,
        backend,
        settings,
        sync,
        update_state,
        conf_path,
        conf_is_custom,
        search_query,
        status_filter,
        sort_by,
        current_page,
        shutdown_pending,
        updating_trackers,
        counts,
        total_comp,
        dl_rows,
        comp_rows,
        pending_payload,
    ) = {
        let mut g = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let counts = count_download_statuses(&g.raw_downloading);
        let total_comp = g.raw_completed.len().min(i32::MAX as usize) as i32;
        let filtered_dl = filter_and_sort_downloads(
            &g.raw_downloading,
            &g.search_query,
            g.status_filter,
            g.sort_by,
        );
        let filtered_comp = filter_by_query(&g.raw_completed, &g.search_query);
        g.shown_downloading = filtered_dl.clone();
        g.shown_completed = filtered_comp.clone();
        let pending = if matches!(g.last_backend, BackendState::Connected { .. }) {
            g.pending_launch_payload.take()
        } else {
            None
        };
        (
            g.last_stat.clone(),
            g.last_backend.clone(),
            g.last_settings.clone(),
            g.last_sync.clone(),
            g.last_update.clone(),
            g.active_conf_path.clone(),
            g.conf_is_custom,
            g.search_query.clone(),
            g.status_filter,
            g.sort_by,
            g.current_page,
            g.shutdown_pending,
            g.updating_trackers,
            counts,
            total_comp,
            filtered_dl,
            filtered_comp,
            pending,
        )
    };

    win.set_current_page(match current_page {
        1 => NavPage::Completed,
        2 => NavPage::Settings,
        _ => NavPage::Downloads,
    });
    win.set_search_query(SharedString::from(search_query));
    win.set_download_status_filter(status_filter.to_index());
    win.set_download_sort_by(sort_by.to_index());
    win.set_conf_path(SharedString::from(conf_path.to_string_lossy().as_ref()));
    win.set_conf_is_custom(conf_is_custom);
    win.set_shutdown_pending(shutdown_pending);
    win.set_updating_trackers(updating_trackers);
    win.set_down_speed(SharedString::from(stat.down_speed));
    win.set_up_speed(SharedString::from(stat.up_speed));
    win.set_active_count(stat.num_active.min(i32::MAX as u64) as i32);
    win.set_total_downloading_count(counts.all.min(i32::MAX as usize) as i32);
    win.set_count_active_downloads(counts.active.min(i32::MAX as usize) as i32);
    win.set_count_paused_downloads(counts.paused.min(i32::MAX as usize) as i32);
    win.set_count_failed_downloads(counts.error.min(i32::MAX as usize) as i32);
    win.set_total_completed_count(total_comp);

    apply_backend_to_window(win, &backend, false);
    if !settings.is_empty() {
        apply_settings_to_window(win, &settings);
    }
    apply_sync_to_window(win, &sync, false);
    apply_update_status_to_window(win, &update_state, false);
    apply_model_update(win.get_downloading_tasks(), ModelUpdate::Rebuild(dl_rows));
    apply_model_update(win.get_completed_tasks(), ModelUpdate::Rebuild(comp_rows));

    if let Some(payload) = pending_payload {
        apply_launch_payload(win, &payload);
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

fn non_empty_trimmed(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}
