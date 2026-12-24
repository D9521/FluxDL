//! Mapping and synchronization helpers between Rust app models and Slint UI properties.

use std::collections::{BTreeMap, HashSet};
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

const DEFAULT_LOG_LEVEL_INDEX: i32 = 3; // "warn"

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerPolicy {
    Preserve,
    Reset,
}

pub enum ModelUpdate<'a> {
    Rebuild(&'a [TaskView]),
    Patch(Vec<(usize, &'a TaskView)>),
}

pub fn clamp_usize_i32(val: usize) -> i32 {
    i32::try_from(val).unwrap_or(i32::MAX)
}

pub fn clamp_u64_i32(val: u64) -> i32 {
    i32::try_from(val).unwrap_or(i32::MAX)
}

pub fn path_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn apply_model_update(
    model: &ModelRc<TaskRowData>,
    update: ModelUpdate<'_>,
    selected_gids: &HashSet<String>,
) {
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<TaskRowData>>() else {
        return;
    };
    match update {
        ModelUpdate::Rebuild(rows) => {
            let mapped: Vec<TaskRowData> = rows
                .iter()
                .map(|r| to_slint_row(r, selected_gids.contains(&r.gid)))
                .collect();
            vec_model.set_vec(mapped);
        }
        ModelUpdate::Patch(patches) => {
            let count = vec_model.row_count();
            for (idx, row) in patches {
                if idx < count {
                    let selected = selected_gids.contains(&row.gid);
                    vec_model.set_row_data(idx, to_slint_row(row, selected));
                }
            }
        }
    }
}

pub fn to_slint_row(v: &TaskView, selected: bool) -> TaskRowData {
    TaskRowData {
        gid: SharedString::from(v.gid.as_str()),
        name: SharedString::from(v.name.as_str()),
        state: map_task_state(v.state),
        progress: v.progress,
        percent: SharedString::from(v.percent.as_str()),
        completed: SharedString::from(v.completed.as_str()),
        total: SharedString::from(v.total.as_str()),
        speed: SharedString::from(v.speed.as_str()),
        eta: SharedString::from(v.eta.as_str()),
        kind: map_task_kind(v.kind),
        path: SharedString::from(v.path.as_str()),
        dir: SharedString::from(v.dir.as_str()),
        error_code: SharedString::from(v.error_code.as_str()),
        error_message: SharedString::from(v.error_message.as_str()),
        primary_uri: SharedString::from(v.primary_uri.as_str()),
        selected,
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
        connections: clamp_u64_i32(d.connections),
        num_seeders: clamp_u64_i32(d.num_seeders.unwrap_or(0)),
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
        index: clamp_u64_i32(f.index),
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
        .map(|p| RecentDirItem {
            label: SharedString::from(path_display_name(Path::new(p))),
            path: SharedString::from(p.as_str()),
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
        win.set_new_task_torrent_path(SharedString::from(torrent.to_string_lossy().as_ref()));
        win.set_new_task_torrent_name(SharedString::from(path_display_name(torrent)));
    }
    win.set_new_task_open(true);
}

pub fn apply_notice_toast(win: &MainWindow, notice: Notice) {
    let (kind, detail, count) = notice_toast_parts(notice);
    win.invoke_show_toast(kind, detail, count);
}

fn notice_toast_parts(notice: Notice) -> (NoticeKind, SharedString, i32) {
    let empty = SharedString::new;
    let line = |d: String| SharedString::from(first_line_summary(&d));
    let count = clamp_usize_i32;
    match notice {
        Notice::TaskAdded => (NoticeKind::TaskAdded, empty(), 0),
        Notice::TaskRetried => (NoticeKind::TaskRetried, empty(), 0),
        Notice::FailedRetried { count: n } => (NoticeKind::FailedRetried, empty(), count(n)),
        Notice::FailedCleared { count: n } => (NoticeKind::FailedCleared, empty(), count(n)),
        Notice::TaskPrioritized => (NoticeKind::TaskPrioritized, empty(), 0),
        Notice::FileSelectionApplied => (NoticeKind::FileSelectionApplied, empty(), 0),
        Notice::FileSelectionEmpty => (NoticeKind::FileSelectionEmpty, empty(), 0),
        Notice::FileNotFound => (NoticeKind::FileNotFound, empty(), 0),
        Notice::SpeedLimitChanged { limit } => (NoticeKind::SpeedLimitChanged, limit.into(), 0),
        Notice::UploadSpeedLimitChanged { limit } => {
            (NoticeKind::UploadSpeedLimitChanged, limit.into(), 0)
        }
        Notice::BrowserRpcConfigured => (NoticeKind::BrowserRpcConfigured, empty(), 0),
        Notice::TrackersUpdating => (NoticeKind::TrackersUpdating, empty(), 0),
        Notice::TrackersUpdated { count: n } => (NoticeKind::TrackersUpdated, empty(), count(n)),
        Notice::TrackersUpdateFailed { detail } => {
            (NoticeKind::TrackersUpdateFailed, line(detail), 0)
        }
        Notice::UpdateAvailable { version } => (NoticeKind::UpdateAvailable, version.into(), 0),
        Notice::UpdateUpToDate => (NoticeKind::UpdateUpToDate, empty(), 0),
        Notice::UpdateDownloading { version } => (NoticeKind::UpdateDownloading, version.into(), 0),
        Notice::UpdateReadyToRestart { version } => {
            (NoticeKind::UpdateReadyToRestart, version.into(), 0)
        }
        Notice::UpdateFailed { detail } => (NoticeKind::UpdateFailed, line(detail), 0),
        Notice::ActionFailed { detail } => (NoticeKind::ActionFailed, line(detail), 0),
        Notice::CompletedCleared => (NoticeKind::CompletedCleared, empty(), 0),
        Notice::Copied => (NoticeKind::Copied, empty(), 0),
        Notice::AddFailed { detail } => (NoticeKind::AddFailed, line(detail), 0),
        Notice::DeleteFilesFailed { count: n } => {
            (NoticeKind::DeleteFilesFailed, empty(), count(n))
        }
        Notice::ConfigReloaded => (NoticeKind::ConfigReloaded, empty(), 0),
        Notice::ConfPathSwitched => (NoticeKind::ConfPathSwitched, empty(), 0),
        Notice::InvalidSetting { key } => (NoticeKind::InvalidSetting, key.into(), 0),
        Notice::SleepTriggered => (NoticeKind::SleepTriggered, empty(), 0),
        Notice::ShutdownScheduled => (NoticeKind::ShutdownScheduled, empty(), 0),
        Notice::ShutdownCancelled => (NoticeKind::ShutdownCancelled, empty(), 0),
    }
}

pub fn apply_update_status_to_window(
    win: &MainWindow,
    state: &AppUpdateStatus,
    policy: BannerPolicy,
) {
    let reset = policy == BannerPolicy::Reset;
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
            set_update_progress(win, UpdateStatus::Available, version, reset);
        }
        AppUpdateStatus::Downloading { version } => {
            set_update_progress(win, UpdateStatus::Downloading, version, reset);
        }
        AppUpdateStatus::ReadyToRestart { version } => {
            set_update_progress(win, UpdateStatus::ReadyToRestart, version, reset);
        }
        AppUpdateStatus::Failed { detail } => {
            win.set_update_status(UpdateStatus::Failed);
            win.set_update_detail(SharedString::from(first_line_summary(detail)));
        }
    }
}

fn set_update_progress(win: &MainWindow, status: UpdateStatus, version: &str, reset: bool) {
    win.set_update_status(status);
    win.set_update_version(SharedString::from(version));
    win.set_update_detail(SharedString::new());
    if reset {
        win.set_update_banner_dismissed(false);
    }
}

pub fn apply_backend_to_window(win: &MainWindow, state: &BackendState, policy: BannerPolicy) {
    let reset = policy == BannerPolicy::Reset;
    let should_reset_banner = match state {
        BackendState::Starting => {
            win.set_backend_status(BackendStatus::Starting);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
            false
        }
        BackendState::Connected { version, rpc_port } => {
            win.set_backend_status(BackendStatus::Connected);
            win.set_aria2_version(SharedString::from(version.as_str()));
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::from(format!(
                "http://127.0.0.1:{rpc_port}/jsonrpc"
            )));
            true
        }
        BackendState::NotFound => {
            win.set_backend_status(BackendStatus::NotFound);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
            true
        }
        BackendState::StartFailed { detail } => {
            win.set_backend_status(BackendStatus::StartFailed);
            win.set_backend_detail(SharedString::from(first_line_summary(detail)));
            win.set_active_rpc_endpoint(SharedString::new());
            true
        }
        BackendState::Disconnected => {
            win.set_backend_status(BackendStatus::Disconnected);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
            true
        }
        BackendState::Restarting => {
            win.set_backend_status(BackendStatus::Restarting);
            win.set_backend_detail(SharedString::new());
            win.set_active_rpc_endpoint(SharedString::new());
            false
        }
    };
    if reset && should_reset_banner {
        win.set_banner_dismissed(false);
    }
}

pub fn apply_sync_to_window(win: &MainWindow, state: &SyncState, policy: BannerPolicy) {
    match state {
        SyncState::Synced => {
            win.set_sync_status(SyncStatus::Synced);
            win.set_restart_keys(SharedString::new());
            win.set_conf_error_line(0);
            win.set_conf_error_kind(ConfErrorKind::None);
            win.set_conf_error_key(SharedString::new());
        }
        SyncState::Saving => win.set_sync_status(SyncStatus::Saving),
        SyncState::RestartRequired(keys) => {
            win.set_sync_status(SyncStatus::RestartRequired);
            win.set_restart_keys(SharedString::from(keys.join(", ")));
        }
        SyncState::ConfError { line, kind, key } => {
            win.set_sync_status(SyncStatus::ConfError);
            win.set_conf_error_line(clamp_usize_i32(*line));
            win.set_conf_error_kind(map_conf_error_kind(*kind));
            win.set_conf_error_key(SharedString::from(key.as_str()));
            if policy == BannerPolicy::Reset {
                win.set_banner_dismissed(false);
            }
        }
        SyncState::BackendPending => win.set_sync_status(SyncStatus::BackendPending),
    }
}

pub fn apply_settings_to_window(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    apply_download_settings(win, values, prev);
    apply_speed_and_network_settings(win, values, prev);
    apply_bt_rpc_and_advanced_settings(win, values, prev);
    if prev.is_none() {
        win.invoke_reset_settings_validation();
    }
}

fn setting_changed(
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) -> bool {
    match prev {
        None => true,
        Some(old) => old.get(key) != values.get(key),
    }
}

fn patch_str(
    target: &mut SharedString,
    dirty: &mut bool,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) {
    if setting_changed(values, prev, key)
        && let Some(v) = values.get(key)
    {
        *target = SharedString::from(v.as_str());
        *dirty = true;
    }
}

fn patch_bool(
    target: &mut bool,
    dirty: &mut bool,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) {
    if setting_changed(values, prev, key)
        && let Some(v) = values.get(key)
    {
        *target = v == "true";
        *dirty = true;
    }
}

fn patch_i32(
    target: &mut i32,
    dirty: &mut bool,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) {
    if setting_changed(values, prev, key)
        && let Some(v) = parse_i32(values, key)
    {
        *target = v;
        *dirty = true;
    }
}

fn apply_download_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut dl = win.get_dl_settings();
    let mut dirty = false;
    patch_str(&mut dl.dir, &mut dirty, values, prev, "dir");
    patch_i32(
        &mut dl.max_concurrent,
        &mut dirty,
        values,
        prev,
        "max-concurrent-downloads",
    );
    patch_i32(
        &mut dl.max_conn_per_server,
        &mut dirty,
        values,
        prev,
        "max-connection-per-server",
    );
    patch_i32(&mut dl.split, &mut dirty, values, prev, "split");
    patch_bool(&mut dl.continue_dl, &mut dirty, values, prev, "continue");
    patch_bool(
        &mut dl.auto_rename,
        &mut dirty,
        values,
        prev,
        "auto-file-renaming",
    );
    patch_bool(
        &mut dl.allow_overwrite,
        &mut dirty,
        values,
        prev,
        "allow-overwrite",
    );
    if setting_changed(values, prev, "file-allocation")
        && let Some(v) = values.get("file-allocation")
    {
        dl.file_alloc_index = enum_index(FILE_ALLOCATION_VALUES, v, 0);
        dirty = true;
    }
    patch_str(&mut dl.disk_cache, &mut dirty, values, prev, "disk-cache");
    patch_bool(
        &mut dl.check_integrity,
        &mut dirty,
        values,
        prev,
        "check-integrity",
    );
    if dirty {
        win.set_dl_settings(dl);
    }
}

fn apply_speed_and_network_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    apply_speed_settings(win, values, prev);
    apply_network_settings(win, values, prev);
}

fn apply_speed_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut spd = win.get_speed_settings();
    let mut dirty = false;
    if setting_changed(values, prev, "max-overall-download-limit")
        && let Some(v) = values.get("max-overall-download-limit")
    {
        spd.down_limit = SharedString::from(v.as_str());
        dirty = true;
    }
    if setting_changed(values, prev, "max-overall-upload-limit")
        && let Some(v) = values.get("max-overall-upload-limit")
    {
        spd.up_limit = SharedString::from(v.as_str());
        dirty = true;
    }
    if setting_changed(values, prev, "max-download-limit")
        && let Some(v) = values.get("max-download-limit")
    {
        spd.task_down_limit = SharedString::from(v.as_str());
        dirty = true;
    }
    if setting_changed(values, prev, "max-upload-limit")
        && let Some(v) = values.get("max-upload-limit")
    {
        spd.task_up_limit = SharedString::from(v.as_str());
        dirty = true;
    }
    if setting_changed(values, prev, "lowest-speed-limit")
        && let Some(v) = values.get("lowest-speed-limit")
    {
        spd.lowest_speed = SharedString::from(v.as_str());
        dirty = true;
    }
    if dirty {
        win.set_speed_settings(spd);
    }
}

fn apply_network_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut net = win.get_net_settings();
    let mut dirty = false;
    if setting_changed(values, prev, "all-proxy") {
        net.proxy = SharedString::from(opt_str(values, "all-proxy"));
        dirty = true;
    }
    if setting_changed(values, prev, "no-proxy") {
        net.no_proxy = SharedString::from(opt_str(values, "no-proxy"));
        dirty = true;
    }
    if setting_changed(values, prev, "user-agent") {
        net.user_agent = SharedString::from(opt_str(values, "user-agent"));
        dirty = true;
    }
    if setting_changed(values, prev, "timeout")
        && let Some(v) = parse_i32(values, "timeout")
    {
        net.timeout = v;
        dirty = true;
    }
    if setting_changed(values, prev, "max-tries")
        && let Some(v) = parse_i32(values, "max-tries")
    {
        net.max_tries = v;
        dirty = true;
    }
    if setting_changed(values, prev, "retry-wait")
        && let Some(v) = parse_i32(values, "retry-wait")
    {
        net.retry_wait = v;
        dirty = true;
    }
    if dirty {
        win.set_net_settings(net);
    }
}

fn apply_bt_rpc_and_advanced_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    apply_bt_settings(win, values, prev);
    apply_rpc_and_advanced_settings(win, values, prev);
}

fn apply_bt_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut bt = win.get_bt_settings();
    let mut dirty = false;
    patch_str(&mut bt.seed_ratio, &mut dirty, values, prev, "seed-ratio");
    patch_i32(&mut bt.seed_time, &mut dirty, values, prev, "seed-time");
    patch_bool(&mut bt.enable_dht, &mut dirty, values, prev, "enable-dht");
    patch_bool(
        &mut bt.enable_pex,
        &mut dirty,
        values,
        prev,
        "enable-peer-exchange",
    );
    patch_bool(
        &mut bt.enable_lpd,
        &mut dirty,
        values,
        prev,
        "bt-enable-lpd",
    );
    patch_i32(&mut bt.max_peers, &mut dirty, values, prev, "bt-max-peers");
    patch_str(&mut bt.listen_port, &mut dirty, values, prev, "listen-port");
    patch_bool(
        &mut bt.save_metadata,
        &mut dirty,
        values,
        prev,
        "bt-save-metadata",
    );
    patch_bool(
        &mut bt.force_encryption,
        &mut dirty,
        values,
        prev,
        "bt-force-encryption",
    );
    if setting_changed(values, prev, "bt-tracker") {
        bt.tracker = SharedString::from(opt_str(values, "bt-tracker"));
        dirty = true;
    }
    if dirty {
        win.set_bt_settings(bt);
    }
}

fn apply_rpc_and_advanced_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut rpc = win.get_rpc_settings();
    let mut rpc_dirty = false;
    if setting_changed(values, prev, "rpc-listen-port")
        && let Some(v) = values.get("rpc-listen-port")
    {
        rpc.port = SharedString::from(v.as_str());
        rpc_dirty = true;
    }
    if setting_changed(values, prev, "rpc-secret") {
        rpc.secret = SharedString::from(opt_str(values, "rpc-secret"));
        rpc_dirty = true;
    }
    if setting_changed(values, prev, "rpc-allow-origin-all")
        && let Some(v) = values.get("rpc-allow-origin-all")
    {
        rpc.allow_origin = v == "true";
        rpc_dirty = true;
    }
    if setting_changed(values, prev, "rpc-listen-all")
        && let Some(v) = values.get("rpc-listen-all")
    {
        rpc.listen_all = v == "true";
        rpc_dirty = true;
    }
    if rpc_dirty {
        win.set_rpc_settings(rpc);
    }
    if setting_changed(values, prev, "save-session-interval")
        && let Some(v) = parse_i32(values, "save-session-interval")
    {
        win.set_setting_save_session_interval(v);
    }
    if setting_changed(values, prev, "log-level")
        && let Some(v) = values.get("log-level")
    {
        let idx = enum_index(LOG_LEVEL_VALUES, v, DEFAULT_LOG_LEVEL_INDEX);
        win.set_setting_log_level_index(idx);
    }
}

fn opt_str<'a>(values: &'a BTreeMap<&'static str, String>, key: &'static str) -> &'a str {
    values.get(key).map_or("", String::as_str)
}

fn parse_i32(values: &BTreeMap<&'static str, String>, key: &'static str) -> Option<i32> {
    values.get(key).and_then(|s| s.parse::<i32>().ok())
}

fn enum_index(options: &[&str], value: &str, fallback: i32) -> i32 {
    options
        .iter()
        .position(|&opt| opt == value)
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(fallback)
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

pub fn first_line_summary(text: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_helpers_saturate_at_i32_max() {
        assert_eq!(clamp_usize_i32(0), 0);
        assert_eq!(clamp_usize_i32(42), 42);
        assert_eq!(clamp_usize_i32(usize::MAX), i32::MAX);

        assert_eq!(clamp_u64_i32(0), 0);
        assert_eq!(clamp_u64_i32(1024), 1024);
        assert_eq!(clamp_u64_i32(u64::MAX), i32::MAX);
    }

    #[test]
    fn enum_index_maps_known_values_and_falls_back() {
        assert_eq!(enum_index(FILE_ALLOCATION_VALUES, "none", 9), 0);
        assert_eq!(enum_index(FILE_ALLOCATION_VALUES, "falloc", 9), 3);
        assert_eq!(enum_index(FILE_ALLOCATION_VALUES, "unknown", 9), 9);

        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "debug", DEFAULT_LOG_LEVEL_INDEX),
            0
        );
        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "warn", DEFAULT_LOG_LEVEL_INDEX),
            3
        );
        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "error", DEFAULT_LOG_LEVEL_INDEX),
            4
        );
        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "verbose", DEFAULT_LOG_LEVEL_INDEX),
            3
        );
    }

    #[test]
    fn first_line_summary_handles_multiline_and_multibyte_utf8_truncation() {
        assert_eq!(
            first_line_summary("\n   \n  first meaningful line  \nsecond line"),
            "first meaningful line"
        );
        assert_eq!(first_line_summary("   "), "");

        // 160 CJK + emoji characters must truncate on char boundary without panicking.
        let long_utf8 = format!("{}🚀{}", "繁體中文測試".repeat(25), "尾巴");
        let summary = first_line_summary(&long_utf8);
        assert!(summary.ends_with('…'));
        assert_eq!(summary.chars().count(), 141);
    }

    #[test]
    fn notice_toast_parts_maps_speed_limits_counts_and_truncated_details() {
        let (kind, detail, count) =
            notice_toast_parts(Notice::SpeedLimitChanged { limit: "2M".into() });
        assert_eq!(kind, NoticeKind::SpeedLimitChanged);
        assert_eq!(detail.as_str(), "2M");
        assert_eq!(count, 0);

        let (kind, detail, count) = notice_toast_parts(Notice::UploadSpeedLimitChanged {
            limit: "500K".into(),
        });
        assert_eq!(kind, NoticeKind::UploadSpeedLimitChanged);
        assert_eq!(detail.as_str(), "500K");
        assert_eq!(count, 0);

        let (kind, detail, count) = notice_toast_parts(Notice::TrackersUpdated { count: 77 });
        assert_eq!(kind, NoticeKind::TrackersUpdated);
        assert!(detail.is_empty());
        assert_eq!(count, 77);

        let (kind, detail, count) =
            notice_toast_parts(Notice::DeleteFilesFailed { count: usize::MAX });
        assert_eq!(kind, NoticeKind::DeleteFilesFailed);
        assert!(detail.is_empty());
        assert_eq!(count, i32::MAX);

        let (kind, detail, _) = notice_toast_parts(Notice::ActionFailed {
            detail: "\n  line one\nline two".into(),
        });
        assert_eq!(kind, NoticeKind::ActionFailed);
        assert_eq!(detail.as_str(), "line one");
    }
}
