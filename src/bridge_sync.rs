//! Mapping and synchronization helpers between Rust app models and Slint UI properties.

use std::collections::BTreeMap;
use std::path::Path;

use fluxdl::app::event::{
    BackendState, ConfErrorKind as AppConfErrorKind, Notice, SyncState, TaskDetailView,
    TaskFileView, TaskKind as AppTaskKind, TaskState as AppTaskState, TaskView,
    UpdateStatus as AppUpdateStatus,
};
use fluxdl::config_sync::schema::{FILE_ALLOCATION_VALUES, LOG_LEVEL_VALUES};
use slint::{Model, ModelRc, SharedString, VecModel};

use crate::single_instance::LaunchPayload;
use crate::ui_gen::{
    BackendStatus, ConfErrorKind, MainWindow, NoticeKind, RecentDirItem, SettingSearchHit,
    SyncStatus, TaskDetailData, TaskFileRowData, TaskKind, TaskRowData, TaskState, UpdateStatus,
};

pub enum ModelUpdate {
    Rebuild(Vec<TaskView>),
    Patch(Vec<(usize, TaskView)>),
}

pub fn apply_model_update(model: ModelRc<TaskRowData>, update: ModelUpdate) {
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

pub fn to_slint_row(v: TaskView) -> TaskRowData {
    TaskRowData {
        gid: SharedString::from(v.gid),
        name: SharedString::from(v.name),
        state: map_task_state(v.state),
        progress: v.progress,
        percent: SharedString::from(v.percent),
        completed: SharedString::from(v.completed),
        total: SharedString::from(v.total),
        speed: SharedString::from(v.speed),
        eta: SharedString::from(v.eta),
        kind: map_task_kind(v.kind),
        path: SharedString::from(v.path),
        dir: SharedString::from(v.dir),
        error_code: SharedString::from(v.error_code),
        error_message: SharedString::from(v.error_message),
        primary_uri: SharedString::from(v.primary_uri),
    }
}

pub fn to_slint_detail(d: &TaskDetailView) -> TaskDetailData {
    TaskDetailData {
        loaded: true,
        gid: SharedString::from(d.gid.as_str()),
        name: SharedString::from(d.name.as_str()),
        state: map_task_state(d.state),
        kind: map_task_kind(d.kind),
        progress: d.progress,
        percent: SharedString::from(d.percent.as_str()),
        completed: SharedString::from(d.completed.as_str()),
        total: SharedString::from(d.total.as_str()),
        uploaded: SharedString::from(d.uploaded.as_str()),
        down_speed: SharedString::from(d.down_speed.as_str()),
        up_speed: SharedString::from(d.up_speed.as_str()),
        eta: SharedString::from(d.eta.as_str()),
        connections: d.connections.min(i32::MAX as u64) as i32,
        num_seeders: d.num_seeders.unwrap_or(0).min(i32::MAX as u64) as i32,
        has_seeders: d.num_seeders.is_some(),
        dir: SharedString::from(d.dir.as_str()),
        path: SharedString::from(d.path.as_str()),
        primary_uri: SharedString::from(d.primary_uri.as_str()),
        info_hash: SharedString::from(d.info_hash.as_str()),
        error_code: SharedString::from(d.error_code.as_str()),
        error_message: SharedString::from(d.error_message.as_str()),
    }
}

pub fn to_slint_file_row(f: &TaskFileView) -> TaskFileRowData {
    TaskFileRowData {
        index: f.index.min(i32::MAX as u64) as i32,
        name: SharedString::from(f.name.as_str()),
        size: SharedString::from(f.size.as_str()),
        completed: SharedString::from(f.completed.as_str()),
        progress: f.progress,
        percent: SharedString::from(f.percent.as_str()),
        selected: f.selected,
    }
}

pub fn set_recent_dirs_model(win: &MainWindow, dirs: &[String]) {
    let model = win.get_recent_dirs();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<RecentDirItem>>() else {
        return;
    };
    let items: Vec<RecentDirItem> = dirs
        .iter()
        .map(|p| {
            let label = Path::new(p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| p.clone());
            RecentDirItem {
                label: SharedString::from(label),
                path: SharedString::from(p.as_str()),
            }
        })
        .collect();
    vec_model.set_vec(items);
}

pub fn set_settings_search_results(
    win: &MainWindow,
    hits: Vec<fluxdl::view::settings_search::SettingsSearchResult>,
) {
    let model = win.get_settings_search_results();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<SettingSearchHit>>() else {
        return;
    };
    let mapped: Vec<SettingSearchHit> = hits
        .into_iter()
        .map(|h| SettingSearchHit {
            title: SharedString::from(h.title),
            category: SharedString::from(h.category),
            section_index: h.section_index,
        })
        .collect();
    vec_model.set_vec(mapped);
}

pub fn apply_launch_payload(win: &MainWindow, payload: &LaunchPayload) {
    if let Some(urls) = payload.urls_text() {
        win.set_new_task_uris_text(SharedString::from(urls));
    }
    if let Some(ref torrent) = payload.torrent_path {
        let name = torrent
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| torrent.to_string_lossy().into_owned());
        win.set_new_task_torrent_path(SharedString::from(torrent.to_string_lossy().as_ref()));
        win.set_new_task_torrent_name(SharedString::from(name));
    }
    win.set_new_task_open(true);
}

pub fn apply_notice_toast(win: &MainWindow, notice: Notice) {
    match notice {
        Notice::TaskAdded => {
            win.invoke_show_toast(NoticeKind::TaskAdded, SharedString::new(), 0);
        }
        Notice::TaskRetried => {
            win.invoke_show_toast(NoticeKind::TaskRetried, SharedString::new(), 0);
        }
        Notice::FailedRetried { count } => {
            win.invoke_show_toast(
                NoticeKind::FailedRetried,
                SharedString::new(),
                count.min(i32::MAX as usize) as i32,
            );
        }
        Notice::FailedCleared { count } => {
            win.invoke_show_toast(
                NoticeKind::FailedCleared,
                SharedString::new(),
                count.min(i32::MAX as usize) as i32,
            );
        }
        Notice::TaskPrioritized => {
            win.invoke_show_toast(NoticeKind::TaskPrioritized, SharedString::new(), 0);
        }
        Notice::FileSelectionApplied => {
            win.invoke_show_toast(NoticeKind::FileSelectionApplied, SharedString::new(), 0);
        }
        Notice::FileSelectionEmpty => {
            win.invoke_show_toast(NoticeKind::FileSelectionEmpty, SharedString::new(), 0);
        }
        Notice::FileNotFound => {
            win.invoke_show_toast(NoticeKind::FileNotFound, SharedString::new(), 0);
        }
        Notice::SpeedLimitChanged { limit } => {
            win.invoke_show_toast(NoticeKind::SpeedLimitChanged, SharedString::from(limit), 0);
        }
        Notice::BrowserRpcConfigured => {
            win.invoke_show_toast(NoticeKind::BrowserRpcConfigured, SharedString::new(), 0);
        }
        Notice::TrackersUpdating => {
            win.invoke_show_toast(NoticeKind::TrackersUpdating, SharedString::new(), 0);
        }
        Notice::TrackersUpdated { count } => {
            win.invoke_show_toast(
                NoticeKind::TrackersUpdated,
                SharedString::new(),
                count.min(i32::MAX as usize) as i32,
            );
        }
        Notice::TrackersUpdateFailed { detail } => {
            win.invoke_show_toast(
                NoticeKind::TrackersUpdateFailed,
                SharedString::from(first_line_summary(&detail)),
                0,
            );
        }
        Notice::UpdateAvailable { version } => {
            win.invoke_show_toast(NoticeKind::UpdateAvailable, SharedString::from(version), 0);
        }
        Notice::UpdateUpToDate => {
            win.invoke_show_toast(NoticeKind::UpdateUpToDate, SharedString::new(), 0);
        }
        Notice::UpdateDownloading { version } => {
            win.invoke_show_toast(
                NoticeKind::UpdateDownloading,
                SharedString::from(version),
                0,
            );
        }
        Notice::UpdateReadyToRestart { version } => {
            win.invoke_show_toast(
                NoticeKind::UpdateReadyToRestart,
                SharedString::from(version),
                0,
            );
        }
        Notice::UpdateFailed { detail } => {
            win.invoke_show_toast(
                NoticeKind::UpdateFailed,
                SharedString::from(first_line_summary(&detail)),
                0,
            );
        }
        Notice::ActionFailed { detail } => {
            win.invoke_show_toast(
                NoticeKind::ActionFailed,
                SharedString::from(first_line_summary(&detail)),
                0,
            );
        }
        Notice::CompletedCleared => {
            win.invoke_show_toast(NoticeKind::CompletedCleared, SharedString::new(), 0);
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
            win.invoke_show_toast(NoticeKind::ConfigReloaded, SharedString::new(), 0);
        }
        Notice::ConfPathSwitched => {
            win.invoke_show_toast(NoticeKind::ConfPathSwitched, SharedString::new(), 0);
        }
        Notice::InvalidSetting { key } => {
            win.invoke_show_toast(NoticeKind::InvalidSetting, SharedString::from(key), 0);
        }
        Notice::SleepTriggered => {
            win.invoke_show_toast(NoticeKind::SleepTriggered, SharedString::new(), 0);
        }
        Notice::ShutdownScheduled => {
            win.invoke_show_toast(NoticeKind::ShutdownScheduled, SharedString::new(), 0);
        }
        Notice::ShutdownCancelled => {
            win.invoke_show_toast(NoticeKind::ShutdownCancelled, SharedString::new(), 0);
        }
    }
}

pub fn apply_update_status_to_window(
    win: &MainWindow,
    state: &AppUpdateStatus,
    reset_dismiss: bool,
) {
    match state {
        AppUpdateStatus::Idle => {
            win.set_update_status(UpdateStatus::Idle);
            win.set_update_version(SharedString::new());
            win.set_update_detail(SharedString::new());
        }
        AppUpdateStatus::Checking => {
            win.set_update_status(UpdateStatus::Checking);
            win.set_update_detail(SharedString::new());
        }
        AppUpdateStatus::UpToDate => {
            win.set_update_status(UpdateStatus::UpToDate);
            win.set_update_version(SharedString::new());
            win.set_update_detail(SharedString::new());
        }
        AppUpdateStatus::Available { version, .. } => {
            win.set_update_status(UpdateStatus::Available);
            win.set_update_version(SharedString::from(version.as_str()));
            win.set_update_detail(SharedString::new());
            if reset_dismiss {
                win.set_update_banner_dismissed(false);
            }
        }
        AppUpdateStatus::Downloading { version } => {
            win.set_update_status(UpdateStatus::Downloading);
            win.set_update_version(SharedString::from(version.as_str()));
            win.set_update_detail(SharedString::new());
            if reset_dismiss {
                win.set_update_banner_dismissed(false);
            }
        }
        AppUpdateStatus::ReadyToRestart { version } => {
            win.set_update_status(UpdateStatus::ReadyToRestart);
            win.set_update_version(SharedString::from(version.as_str()));
            win.set_update_detail(SharedString::new());
            if reset_dismiss {
                win.set_update_banner_dismissed(false);
            }
        }
        AppUpdateStatus::Failed { detail } => {
            win.set_update_status(UpdateStatus::Failed);
            win.set_update_detail(SharedString::from(first_line_summary(detail)));
        }
    }
}

pub fn apply_backend_to_window(win: &MainWindow, state: &BackendState, reset_banner: bool) {
    match state {
        BackendState::Starting => {
            win.set_backend_status(BackendStatus::Starting);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
        }
        BackendState::Connected { version, rpc_port } => {
            win.set_backend_status(BackendStatus::Connected);
            win.set_aria2_version(SharedString::from(version.as_str()));
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::from(format!(
                "http://127.0.0.1:{rpc_port}/jsonrpc"
            )));
            if reset_banner {
                win.set_banner_dismissed(false);
            }
        }
        BackendState::NotFound => {
            win.set_backend_status(BackendStatus::NotFound);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
            if reset_banner {
                win.set_banner_dismissed(false);
            }
        }
        BackendState::StartFailed { detail } => {
            win.set_backend_status(BackendStatus::StartFailed);
            win.set_backend_detail(SharedString::from(first_line_summary(detail)));
            win.set_active_rpc_endpoint(SharedString::new());
            if reset_banner {
                win.set_banner_dismissed(false);
            }
        }
        BackendState::Disconnected => {
            win.set_backend_status(BackendStatus::Disconnected);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
            if reset_banner {
                win.set_banner_dismissed(false);
            }
        }
        BackendState::Restarting => {
            win.set_backend_status(BackendStatus::Restarting);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
        }
    }
}

pub fn apply_sync_to_window(win: &MainWindow, state: &SyncState, reset_banner: bool) {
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
            win.set_conf_error_line((*line).min(i32::MAX as usize) as i32);
            win.set_conf_error_kind(map_conf_error_kind(*kind));
            win.set_conf_error_key(SharedString::from(key.as_str()));
            if reset_banner {
                win.set_banner_dismissed(false);
            }
        }
        SyncState::BackendPending => {
            win.set_sync_status(SyncStatus::BackendPending);
        }
    }
}

pub fn apply_settings_to_window(win: &MainWindow, values: &BTreeMap<&'static str, String>) {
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
    if let Some(v) = values.get("continue") {
        win.set_setting_continue(v == "true");
    }
    if let Some(v) = values.get("auto-file-renaming") {
        win.set_setting_auto_rename(v == "true");
    }
    if let Some(v) = values.get("allow-overwrite") {
        win.set_setting_allow_overwrite(v == "true");
    }
    if let Some(v) = values.get("file-allocation") {
        let idx = FILE_ALLOCATION_VALUES
            .iter()
            .position(|&opt| opt == v.as_str())
            .unwrap_or(0) as i32;
        win.set_setting_file_alloc_index(idx);
    }
    if let Some(v) = values.get("disk-cache") {
        win.set_setting_disk_cache(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("check-integrity") {
        win.set_setting_check_integrity(v == "true");
    }
    if let Some(v) = values.get("max-overall-download-limit") {
        win.set_setting_down_limit(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("max-overall-upload-limit") {
        win.set_setting_up_limit(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("max-download-limit") {
        win.set_setting_task_down_limit(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("max-upload-limit") {
        win.set_setting_task_up_limit(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("lowest-speed-limit") {
        win.set_setting_lowest_speed(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("all-proxy") {
        win.set_setting_proxy(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("no-proxy") {
        win.set_setting_no_proxy(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("user-agent") {
        win.set_setting_user_agent(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("timeout").and_then(|s| s.parse().ok()) {
        win.set_setting_timeout(v);
    }
    if let Some(v) = values.get("max-tries").and_then(|s| s.parse().ok()) {
        win.set_setting_max_tries(v);
    }
    if let Some(v) = values.get("retry-wait").and_then(|s| s.parse().ok()) {
        win.set_setting_retry_wait(v);
    }
    if let Some(v) = values.get("seed-ratio") {
        win.set_setting_seed_ratio(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("seed-time").and_then(|s| s.parse().ok()) {
        win.set_setting_seed_time(v);
    }
    if let Some(v) = values.get("enable-dht") {
        win.set_setting_enable_dht(v == "true");
    }
    if let Some(v) = values.get("enable-peer-exchange") {
        win.set_setting_enable_pex(v == "true");
    }
    if let Some(v) = values.get("bt-enable-lpd") {
        win.set_setting_enable_lpd(v == "true");
    }
    if let Some(v) = values.get("bt-max-peers").and_then(|s| s.parse().ok()) {
        win.set_setting_bt_max_peers(v);
    }
    if let Some(v) = values.get("listen-port") {
        win.set_setting_listen_port(SharedString::from(v.as_str()));
    }
    if let Some(v) = values.get("bt-save-metadata") {
        win.set_setting_bt_save_metadata(v == "true");
    }
    if let Some(v) = values.get("bt-force-encryption") {
        win.set_setting_bt_force_encryption(v == "true");
    }
    if let Some(v) = values.get("bt-tracker") {
        win.set_setting_bt_tracker(SharedString::from(v.as_str()));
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
    if let Some(v) = values
        .get("save-session-interval")
        .and_then(|s| s.parse().ok())
    {
        win.set_setting_save_session_interval(v);
    }
    if let Some(v) = values.get("log-level") {
        let idx = LOG_LEVEL_VALUES
            .iter()
            .position(|&opt| opt == v.as_str())
            .unwrap_or(3) as i32;
        win.set_setting_log_level_index(idx);
    }
    win.invoke_reset_settings_validation();
}

fn map_task_state(s: AppTaskState) -> TaskState {
    match s {
        AppTaskState::Active => TaskState::Active,
        AppTaskState::Waiting => TaskState::Waiting,
        AppTaskState::Paused => TaskState::Paused,
        AppTaskState::Error => TaskState::Error,
        AppTaskState::Complete => TaskState::Complete,
    }
}

fn map_task_kind(k: AppTaskKind) -> TaskKind {
    match k {
        AppTaskKind::Http => TaskKind::Http,
        AppTaskKind::Bt => TaskKind::Bt,
        AppTaskKind::Magnet => TaskKind::Magnet,
    }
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
