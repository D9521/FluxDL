//! Single-actor background controller orchestrating `aria2c`, JSON-RPC polling, and `aria2.conf` sync.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::Instant;

use crate::config_sync::document::{IssueKind, ParseIssue};
use crate::config_sync::template::ensure_initialized;
use crate::config_sync::watcher::{ConfWatcher, DEFAULT_DEBOUNCE, debounce, watch};
use crate::config_sync::{ConfigError, ConfigSync, ExternalChange};
use crate::process_manager::{
    Aria2Process, SpawnConfig, StartError, find_aria2c, generate_secret, pick_port,
};
use crate::rpc_client::Aria2Rpc;
use crate::rpc_client::types::{DownloadStatus, Snapshot, TaskStatus};
use crate::view::format::{format_bytes, format_eta, format_speed, format_speed_or_zero};

use super::command::Command;
use super::delete::delete_task_files_with_bt;
use super::event::{
    BackendState, ConfErrorKind, GlobalView, Notice, SyncState, TaskKind, TaskState, TaskView,
    UiEvent, UiSink,
};
use super::prefs::save_prefs;

const DEFAULT_RPC_PORT: u16 = 6800;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Startup paths supplied to [`run`].
#[derive(Debug, Clone)]
pub struct ControllerConfig {
    pub data_dir: PathBuf,
    pub exe_dir: PathBuf,
    pub download_dir: PathBuf,
}

/// Computes the adaptive polling interval: 1s while tasks are active, 4s when idle.
pub fn next_poll_interval(num_active: u64) -> Duration {
    if num_active > 0 {
        Duration::from_secs(1)
    } else {
        Duration::from_secs(4)
    }
}

struct RunningBackend {
    process: Aria2Process,
    rpc: Aria2Rpc,
    consecutive_failures: u8,
}

struct SyncTracker {
    restart_required: BTreeSet<String>,
    backend_pending: bool,
}

impl SyncTracker {
    fn new() -> Self {
        Self {
            restart_required: BTreeSet::new(),
            backend_pending: false,
        }
    }

    fn current_state(&self, sync: &ConfigSync) -> SyncState {
        if let Some(err) = first_conf_error(&sync.issues(), &sync.bad_values()) {
            return err;
        }
        if self.backend_pending {
            return SyncState::BackendPending;
        }
        if !self.restart_required.is_empty() {
            return SyncState::RestartRequired(self.restart_required.iter().cloned().collect());
        }
        SyncState::Synced
    }
}

/// Runs the background controller actor until [`Command::Shutdown`] is received or `rx` closes.
pub async fn run(cfg: ControllerConfig, mut rx: UnboundedReceiver<Command>, sink: impl UiSink) {
    let paths = match ensure_initialized(&cfg.data_dir, &cfg.download_dir) {
        Ok(p) => p,
        Err(err) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            while let Some(cmd) = rx.recv().await {
                if matches!(cmd, Command::Shutdown) {
                    sink.emit(UiEvent::ShutdownComplete);
                    return;
                }
            }
            return;
        }
    };

    let mut config_sync = match ConfigSync::load(&paths.conf) {
        Ok(cs) => cs,
        Err(err) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            while let Some(cmd) = rx.recv().await {
                if matches!(cmd, Command::Shutdown) {
                    sink.emit(UiEvent::ShutdownComplete);
                    return;
                }
            }
            return;
        }
    };

    let mut tracker = SyncTracker::new();
    sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
    sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));

    let (raw_tx, raw_rx) = mpsc::unbounded_channel();
    let mut watcher: Option<ConfWatcher> = watch(&paths.conf, raw_tx).ok();
    let mut conf_rx = debounce(raw_rx, DEFAULT_DEBOUNCE);

    let mut backend = start_backend(&cfg.exe_dir, &config_sync, false, &sink).await;
    let mut poll_interval = Duration::from_secs(4);

    if let Some(ref mut b) = backend {
        poll_interval = poll_once(b, &sink).await;
    }

    let poll_sleep = tokio::time::sleep(poll_interval);
    tokio::pin!(poll_sleep);

    loop {
        let polling_enabled = backend.is_some();
        tokio::select! {
            maybe_cmd = rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                match cmd {
                    Command::Shutdown => {
                        watcher.take();
                        if let Some(mut b) = backend.take() {
                            let _ = b.process.shutdown(&mut b.rpc).await;
                        }
                        sink.emit(UiEvent::ShutdownComplete);
                        return;
                    }
                    Command::SavePrefs(prefs) => {
                        let _ = save_prefs(&paths.ui_ini, &prefs);
                    }
                    Command::RefreshNow => {
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_and_check(b, &sink).await;
                            if b.consecutive_failures >= 2 && b.process.try_wait().ok().flatten().is_some() {
                                backend = None;
                                sink.emit(UiEvent::Backend(BackendState::Disconnected));
                            } else {
                                poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                            }
                        }
                    }
                    Command::AddUris { uris, dir } => {
                        handle_add_uris(&mut backend, uris, dir, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::AddTorrent { path, dir } => {
                        handle_add_torrent(&mut backend, &path, dir, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Pause(gid) => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.pause(&gid).await;
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Resume(gid) => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.unpause(&gid).await;
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::PauseAll => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.pause_all().await;
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::ResumeAll => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.unpause_all().await;
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Remove { gid, delete_files } => {
                        handle_remove(&mut backend, &gid, delete_files, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::ApplySetting { key, value } => {
                        handle_apply_setting(
                            &mut config_sync,
                            &mut backend,
                            &mut tracker,
                            &key,
                            value.as_deref(),
                            &sink,
                        ).await;
                    }
                    Command::ReloadConfig => {
                        handle_reload_config(
                            &mut config_sync,
                            &mut backend,
                            &mut tracker,
                            true,
                            &sink,
                        ).await;
                    }
                    Command::RestartBackend => {
                        if let Some(mut b) = backend.take() {
                            sink.emit(UiEvent::Backend(BackendState::Restarting));
                            let _ = b.process.shutdown(&mut b.rpc).await;
                        }
                        // Pick up latest valid config values (e.g. port / secret) before respawning.
                        let _ = config_sync.on_file_changed();
                        sink.emit(UiEvent::Settings(config_sync.ui_settings().values));

                        backend = start_backend(&cfg.exe_dir, &config_sync, true, &sink).await;
                        if let Some(ref mut b) = backend {
                            tracker.restart_required.clear();
                            tracker.backend_pending = false;
                            sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));
                            poll_interval = poll_once(b, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        } else {
                            sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));
                        }
                    }
                }
            }
            () = &mut poll_sleep, if polling_enabled => {
                if let Some(ref mut b) = backend {
                    poll_interval = poll_and_check(b, &sink).await;
                    if b.consecutive_failures >= 2 && b.process.try_wait().ok().flatten().is_some() {
                        backend = None;
                        sink.emit(UiEvent::Backend(BackendState::Disconnected));
                    } else {
                        poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                    }
                }
            }
            maybe_fs = conf_rx.recv() => {
                if maybe_fs.is_some() {
                    handle_reload_config(
                        &mut config_sync,
                        &mut backend,
                        &mut tracker,
                        false,
                        &sink,
                    ).await;
                }
            }
        }
    }

    watcher.take();
    if let Some(mut b) = backend.take() {
        let _ = b.process.shutdown(&mut b.rpc).await;
    }
}

async fn start_backend(
    exe_dir: &Path,
    config_sync: &ConfigSync,
    is_restart: bool,
    sink: &impl UiSink,
) -> Option<RunningBackend> {
    sink.emit(UiEvent::Backend(if is_restart {
        BackendState::Restarting
    } else {
        BackendState::Starting
    }));

    let path_env = std::env::var_os("PATH");
    let Some(aria2c) = find_aria2c(exe_dir, path_env.as_deref()) else {
        sink.emit(UiEvent::Backend(BackendState::NotFound));
        return None;
    };

    let preferred_port = config_sync
        .get("rpc-listen-port")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_RPC_PORT);

    let port = match pick_port(preferred_port) {
        Ok(p) => p,
        Err(err) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            return None;
        }
    };

    let secret = match config_sync.get("rpc-secret").filter(|s| !s.is_empty()) {
        Some(existing) => existing.to_string(),
        None => match generate_secret() {
            Ok(s) => s,
            Err(err) => {
                sink.emit(UiEvent::Backend(BackendState::StartFailed {
                    detail: err.to_string(),
                }));
                return None;
            }
        },
    };

    let spawn_cfg = SpawnConfig {
        aria2c,
        conf: config_sync.path().to_path_buf(),
        port,
        secret: secret.clone(),
    };

    let mut process = match Aria2Process::spawn(&spawn_cfg) {
        Ok(p) => p,
        Err(err) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            return None;
        }
    };

    let mut rpc = Aria2Rpc::new(port, Some(secret));
    match process.wait_ready(&mut rpc, STARTUP_TIMEOUT).await {
        Ok(version) => {
            sink.emit(UiEvent::Backend(BackendState::Connected {
                version,
                rpc_port: port,
            }));
            Some(RunningBackend {
                process,
                rpc,
                consecutive_failures: 0,
            })
        }
        Err(StartError::Exited { code, stderr_tail }) => {
            let trimmed = stderr_tail.trim();
            let detail = if trimmed.is_empty() {
                format!("exit code {code:?}")
            } else {
                trimmed.to_string()
            };
            sink.emit(UiEvent::Backend(BackendState::StartFailed { detail }));
            None
        }
        Err(err) => {
            let _ = process.shutdown(&mut rpc).await;
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            None
        }
    }
}

async fn poll_once(backend: &mut RunningBackend, sink: &impl UiSink) -> Duration {
    match backend.rpc.poll_snapshot().await {
        Ok(snapshot) => {
            backend.consecutive_failures = 0;
            let interval = next_poll_interval(snapshot.global_stat.num_active);
            emit_snapshot(snapshot, sink);
            interval
        }
        Err(_) => {
            backend.consecutive_failures = backend.consecutive_failures.saturating_add(1);
            Duration::from_secs(4)
        }
    }
}

async fn poll_and_check(backend: &mut RunningBackend, sink: &impl UiSink) -> Duration {
    poll_once(backend, sink).await
}

fn emit_snapshot(snapshot: Snapshot, sink: &impl UiSink) {
    let stat = GlobalView {
        down_speed: format_speed_or_zero(snapshot.global_stat.download_speed),
        up_speed: format_speed_or_zero(snapshot.global_stat.upload_speed),
        num_active: snapshot.global_stat.num_active,
        num_waiting: snapshot.global_stat.num_waiting,
    };

    let mut active_rows = Vec::new();
    let mut waiting_rows = Vec::new();
    let mut paused_rows = Vec::new();
    let mut error_rows = Vec::new();
    let mut completed = Vec::new();

    let all = snapshot
        .active
        .into_iter()
        .chain(snapshot.waiting)
        .chain(snapshot.stopped);

    for task in all {
        match task.status {
            TaskStatus::Active => active_rows.push(to_task_view(task)),
            TaskStatus::Waiting => waiting_rows.push(to_task_view(task)),
            TaskStatus::Paused => paused_rows.push(to_task_view(task)),
            TaskStatus::Error => error_rows.push(to_task_view(task)),
            TaskStatus::Complete => completed.push(to_task_view(task)),
            TaskStatus::Removed => {}
        }
    }

    let mut downloading = Vec::with_capacity(
        active_rows.len() + waiting_rows.len() + paused_rows.len() + error_rows.len(),
    );
    downloading.extend(active_rows);
    downloading.extend(waiting_rows);
    downloading.extend(paused_rows);
    downloading.extend(error_rows);

    sink.emit(UiEvent::Snapshot {
        stat,
        downloading,
        completed,
    });
}

fn to_task_view(task: DownloadStatus) -> TaskView {
    let name = task.display_name();
    let progress = task.progress();
    let state = match task.status {
        TaskStatus::Active => TaskState::Active,
        TaskStatus::Waiting => TaskState::Waiting,
        TaskStatus::Paused => TaskState::Paused,
        TaskStatus::Error => TaskState::Error,
        TaskStatus::Complete | TaskStatus::Removed => TaskState::Complete,
    };

    let kind = if task.is_bt_metadata() {
        TaskKind::Magnet
    } else if task.bittorrent.is_some() || task.info_hash.is_some() {
        TaskKind::Bt
    } else {
        TaskKind::Http
    };

    let completed = format_bytes(task.completed_length);
    let total = if task.total_length > 0 {
        format_bytes(task.total_length)
    } else {
        String::new()
    };
    let speed = format_speed(task.download_speed);
    let eta =
        if task.status == TaskStatus::Active && task.total_length > 0 && task.download_speed > 0 {
            format_eta(
                task.total_length.saturating_sub(task.completed_length),
                task.download_speed,
            )
        } else {
            String::new()
        };

    let path = task
        .files
        .iter()
        .find(|f| !f.path.is_empty() && !f.path.starts_with("[METADATA]"))
        .map(|f| f.path.clone())
        .unwrap_or_else(|| task.dir.clone());

    TaskView {
        gid: task.gid,
        name,
        state,
        progress,
        completed,
        total,
        speed,
        eta,
        kind,
        path,
        dir: task.dir,
        error_code: task.error_code.unwrap_or_default(),
    }
}

async fn handle_add_uris(
    backend: &mut Option<RunningBackend>,
    uris: Vec<String>,
    dir: Option<String>,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: "aria2c offline".to_string(),
        }));
        return;
    };

    let opts = dir
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .map(|d| {
            let mut map = BTreeMap::new();
            map.insert("dir".to_string(), d);
            map
        });

    let mut added = 0usize;
    let mut last_err = None;
    for line in uris {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match b.rpc.add_uri(vec![trimmed.to_string()], opts.clone()).await {
            Ok(_) => added += 1,
            Err(err) => last_err = Some(err.to_string()),
        }
    }

    if let Some(detail) = last_err {
        sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
    } else if added > 0 {
        sink.emit(UiEvent::Notice(Notice::TaskAdded));
    }
}

async fn handle_add_torrent(
    backend: &mut Option<RunningBackend>,
    path: &Path,
    dir: Option<String>,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: "aria2c offline".to_string(),
        }));
        return;
    };

    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(err) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed {
                detail: err.to_string(),
            }));
            return;
        }
    };

    let opts = dir
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .map(|d| {
            let mut map = BTreeMap::new();
            map.insert("dir".to_string(), d);
            map
        });

    match b.rpc.add_torrent(&bytes, opts).await {
        Ok(_) => sink.emit(UiEvent::Notice(Notice::TaskAdded)),
        Err(err) => sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: err.to_string(),
        })),
    }
}

async fn handle_remove(
    backend: &mut Option<RunningBackend>,
    gid: &str,
    delete_files: bool,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        return;
    };

    let status_info = b
        .rpc
        .tell_status(gid, Some(&["gid", "status", "dir", "files", "bittorrent"]))
        .await
        .ok();

    let needs_force_remove = status_info.as_ref().is_some_and(|info| {
        matches!(
            info.status,
            TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Paused
        )
    });

    if needs_force_remove {
        let _ = b.rpc.force_remove(gid).await;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match b.rpc.tell_status(gid, Some(&["status"])).await {
                Ok(info) if info.status == TaskStatus::Removed => break,
                Err(_) => break,
                Ok(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    let _ = b.rpc.remove_download_result(gid).await;

    if delete_files && let Some(info) = status_info {
        let file_paths: Vec<PathBuf> = info
            .files
            .into_iter()
            .map(|f| f.path)
            .filter(|p| !p.is_empty() && !p.starts_with("[METADATA]"))
            .map(PathBuf::from)
            .collect();
        let bt_name = info.bittorrent.and_then(|bt| bt.info).and_then(|i| i.name);

        let report =
            delete_task_files_with_bt(Path::new(&info.dir), &file_paths, bt_name.as_deref());
        if report.failed > 0 {
            sink.emit(UiEvent::Notice(Notice::DeleteFilesFailed {
                count: report.failed,
            }));
        }
    }
}

async fn handle_apply_setting(
    config_sync: &mut ConfigSync,
    backend: &mut Option<RunningBackend>,
    tracker: &mut SyncTracker,
    key: &str,
    value: Option<&str>,
    sink: &impl UiSink,
) {
    sink.emit(UiEvent::Sync(SyncState::Saving));
    match config_sync.apply_ui_changes(&[(key, value)]) {
        Ok(res) => {
            for r in res.restart_required {
                tracker.restart_required.insert(r);
            }
            push_hot_options(backend, res.hot, tracker).await;
            sink.emit(UiEvent::Settings(res.ui.values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
        }
        Err(
            ConfigError::Validation { key: bad_key, .. }
            | ConfigError::Patch { key: bad_key, .. }
            | ConfigError::UnknownSetting(bad_key),
        ) => {
            sink.emit(UiEvent::Notice(Notice::InvalidSetting { key: bad_key }));
            sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
        }
        Err(ConfigError::Io(_)) => {
            sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
        }
    }
}

async fn handle_reload_config(
    config_sync: &mut ConfigSync,
    backend: &mut Option<RunningBackend>,
    tracker: &mut SyncTracker,
    force: bool,
    sink: &impl UiSink,
) {
    let result = if force {
        config_sync.reload_force()
    } else {
        config_sync.on_file_changed()
    };

    match result {
        Ok(ExternalChange::Ignored) => {}
        Ok(ExternalChange::Applied {
            hot,
            restart_required,
            ui,
        }) => {
            for r in restart_required {
                tracker.restart_required.insert(r);
            }
            push_hot_options(backend, hot, tracker).await;
            sink.emit(UiEvent::Settings(ui.values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            if force {
                sink.emit(UiEvent::Notice(Notice::ConfigReloaded));
            }
        }
        Ok(ExternalChange::Invalid { issues, bad_values }) => {
            if let Some(err) = first_conf_error(&issues, &bad_values) {
                sink.emit(UiEvent::Sync(err));
            }
        }
        Err(_) => {}
    }
}

async fn push_hot_options(
    backend: &mut Option<RunningBackend>,
    hot: Vec<(String, String)>,
    tracker: &mut SyncTracker,
) {
    if hot.is_empty() {
        return;
    }
    let Some(b) = backend.as_mut() else {
        tracker.backend_pending = true;
        return;
    };
    let map: BTreeMap<String, String> = hot.into_iter().collect();
    match b.rpc.change_global_option(&map).await {
        Ok(_) => tracker.backend_pending = false,
        Err(_) => tracker.backend_pending = true,
    }
}

fn first_conf_error(issues: &[ParseIssue], bad_values: &[(String, usize)]) -> Option<SyncState> {
    if let Some(issue) = issues.first() {
        let kind = match issue.kind {
            IssueKind::MissingEquals => ConfErrorKind::MissingEquals,
            IssueKind::EmptyKey => ConfErrorKind::EmptyKey,
            IssueKind::IndentedComment => ConfErrorKind::IndentedComment,
        };
        return Some(SyncState::ConfError {
            line: issue.line,
            kind,
            key: String::new(),
        });
    }
    if let Some((key, line)) = bad_values.first() {
        return Some(SyncState::ConfError {
            line: *line,
            kind: ConfErrorKind::BadValue,
            key: key.clone(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_poll_interval_scales_with_active_tasks() {
        assert_eq!(next_poll_interval(0), Duration::from_secs(4));
        assert_eq!(next_poll_interval(1), Duration::from_secs(1));
        assert_eq!(next_poll_interval(10), Duration::from_secs(1));
    }
}
