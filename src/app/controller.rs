//! Single-actor background controller orchestrating `aria2c`, JSON-RPC polling, and `aria2.conf` sync.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::Instant;

use crate::config_sync::document::{IssueKind, ParseIssue};
use crate::config_sync::template::ensure_initialized;
use crate::config_sync::watcher::{ConfWatcher, DEFAULT_DEBOUNCE, debounce, watch};
use crate::config_sync::{ConfigError, ConfigSync, ExternalChange};
use crate::platform::normalize_native_path;
use crate::process_manager::{
    Aria2Process, SpawnConfig, StartError, find_aria2c, generate_secret, pick_port,
};
use crate::rpc_client::Aria2Rpc;
use crate::rpc_client::types::{DownloadStatus, Snapshot, TaskStatus};
use crate::view::format::{format_bytes, format_eta, format_speed, format_speed_or_zero};

use super::command::{Command, TaskOptions};
use super::delete::delete_task_files_with_bt;
use super::detail::{build_task_detail_view, format_select_file_option};
use super::event::{
    BackendState, ConfErrorKind, GlobalView, Notice, SyncState, TaskKind, TaskState, TaskView,
    UiEvent, UiSink,
};
use super::prefs::save_prefs;
use super::trackers::{PUBLIC_TRACKER_SOURCES, format_trackers_csv, parse_tracker_list};
use super::updater::{UpdateRuntime, run_check_for_updates, run_install_update};

const DEFAULT_RPC_PORT: u16 = 6800;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Startup paths supplied to [`run`].
#[derive(Debug, Clone)]
pub struct ControllerConfig {
    pub data_dir: PathBuf,
    pub exe_dir: PathBuf,
    pub download_dir: PathBuf,
    /// Optional custom `aria2.conf` path persisted in `ui.ini`.
    pub conf_override: Option<PathBuf>,
}

/// Computes the adaptive polling interval: 1s while tasks are active, 4s when idle.
pub fn next_poll_interval(num_active: u64) -> Duration {
    next_poll_interval_for_visibility(num_active, true)
}

/// Computes the adaptive polling interval, lengthening idle polls to 10s while minimized to the tray.
pub fn next_poll_interval_for_visibility(num_active: u64, ui_visible: bool) -> Duration {
    if num_active > 0 {
        Duration::from_secs(1)
    } else if ui_visible {
        Duration::from_secs(4)
    } else {
        Duration::from_secs(10)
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

#[derive(Default)]
struct CompletionTracker {
    initialized: bool,
    in_flight: HashSet<String>,
}

impl CompletionTracker {
    fn observe(&mut self, snapshot: &Snapshot, sink: &impl UiSink) {
        let mut next_in_flight = HashSet::new();
        for t in snapshot.active.iter().chain(snapshot.waiting.iter()) {
            if matches!(
                t.status,
                TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Paused
            ) {
                next_in_flight.insert(t.gid.clone());
            }
        }

        if self.initialized {
            let mut completed_any = false;
            for t in &snapshot.stopped {
                if self.in_flight.contains(&t.gid) {
                    match t.status {
                        TaskStatus::Complete => {
                            completed_any = true;
                            sink.emit(UiEvent::TaskFinished {
                                name: t.display_name(),
                                succeeded: true,
                            });
                        }
                        TaskStatus::Error => sink.emit(UiEvent::TaskFinished {
                            name: t.display_name(),
                            succeeded: false,
                        }),
                        _ => {}
                    }
                }
            }
            if completed_any && next_in_flight.is_empty() {
                sink.emit(UiEvent::AllTasksCompleted);
            }
        } else {
            self.initialized = true;
        }

        self.in_flight = next_in_flight;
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
            drain_until_shutdown(&mut rx, &sink).await;
            return;
        }
    };

    let (active_conf_path, is_custom_conf) = match cfg.conf_override {
        Some(custom) if custom.is_file() => (custom, true),
        _ => (paths.conf.clone(), false),
    };

    let mut config_sync = match ConfigSync::load(&active_conf_path) {
        Ok(cs) => cs,
        Err(err) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            drain_until_shutdown(&mut rx, &sink).await;
            return;
        }
    };

    let mut tracker = SyncTracker::new();
    let mut completions = CompletionTracker::default();
    let mut update_runtime = UpdateRuntime::default();
    sink.emit(UiEvent::ConfPathChanged {
        path: active_conf_path.clone(),
        is_custom: is_custom_conf,
    });
    sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
    sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));

    let (mut watcher, mut conf_rx) = start_watcher(&active_conf_path);

    let mut backend = start_backend(&cfg.exe_dir, &config_sync, false, &sink).await;
    let mut ui_visible = true;
    let mut poll_interval = Duration::from_secs(4);
    let mut last_tray_stat: Option<GlobalView> = None;

    if let Some(ref mut b) = backend {
        poll_interval =
            poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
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
                    Command::SetUiVisible(visible) => {
                        let became_visible = !ui_visible && visible;
                        ui_visible = visible;
                        if became_visible {
                            if let Some(ref mut b) = backend {
                                poll_interval =
                                    poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                                if b.consecutive_failures >= 2
                                    && b.process.try_wait().ok().flatten().is_some()
                                {
                                    backend = None;
                                    sink.emit(UiEvent::Backend(BackendState::Disconnected));
                                } else {
                                    poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                                }
                            }
                        } else if !ui_visible {
                            poll_sleep
                                .as_mut()
                                .reset(Instant::now() + next_poll_interval_for_visibility(0, false));
                        }
                    }
                    Command::RefreshNow => {
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            if b.consecutive_failures >= 2 && b.process.try_wait().ok().flatten().is_some() {
                                backend = None;
                                sink.emit(UiEvent::Backend(BackendState::Disconnected));
                            } else {
                                poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                            }
                        }
                    }
                    Command::AddUris { uris, dir, options } => {
                        handle_add_uris(&mut backend, uris, dir, &options, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::AddTorrent { path, dir, options } => {
                        handle_add_torrent(&mut backend, &path, dir, &options, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Pause(gid) => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.pause(&gid).await;
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Resume(gid) => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.unpause(&gid).await;
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Retry(gid) => {
                        handle_retry(&mut backend, &gid, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::RetryAllFailed => {
                        handle_retry_all_failed(&mut backend, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::ClearFailed => {
                        handle_clear_failed(&mut backend, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::PrioritizeTask(gid) => {
                        handle_prioritize_task(&mut backend, &gid, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::FetchTaskDetail(gid) => {
                        handle_fetch_task_detail(&mut backend, &gid, &sink).await;
                    }
                    Command::SelectTaskFiles { gid, selected_indices } => {
                        handle_select_task_files(&mut backend, &gid, &selected_indices, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::PauseAll => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.pause_all().await;
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::ResumeAll => {
                        if let Some(ref mut b) = backend {
                            let _ = b.rpc.unpause_all().await;
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::Remove { gid, delete_files } => {
                        handle_remove(&mut backend, &gid, delete_files, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        }
                    }
                    Command::ClearCompleted => {
                        handle_clear_completed(&mut backend, &sink).await;
                        if let Some(ref mut b) = backend {
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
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
                    Command::EnableBrowserIntegration => {
                        handle_enable_browser_integration(
                            &mut config_sync,
                            &mut backend,
                            &mut tracker,
                            &sink,
                        ).await;
                    }
                    Command::UpdatePublicTrackers => {
                        handle_update_public_trackers(
                            &mut config_sync,
                            &mut backend,
                            &mut tracker,
                            &sink,
                        ).await;
                    }
                    Command::CheckForUpdates { manual, auto_install } => {
                        if let Some(ref mut b) = backend {
                            run_check_for_updates(
                                &mut b.rpc,
                                &mut update_runtime,
                                &cfg.exe_dir,
                                manual,
                                auto_install,
                                &sink,
                            )
                            .await;
                        } else if manual {
                            sink.emit(UiEvent::Notice(Notice::UpdateFailed {
                                detail: "aria2c offline".to_string(),
                            }));
                        }
                    }
                    Command::InstallUpdate => {
                        if let Some(ref mut b) = backend {
                            run_install_update(
                                &mut b.rpc,
                                &mut update_runtime,
                                &cfg.exe_dir,
                                false,
                                &sink,
                            )
                            .await;
                        } else {
                            sink.emit(UiEvent::Notice(Notice::UpdateFailed {
                                detail: "aria2c offline".to_string(),
                            }));
                        }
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
                    Command::SwitchConfPath(new_override) => {
                        let (target, is_custom) = match new_override {
                            Some(p) => (p, true),
                            None => (paths.conf.clone(), false),
                        };
                        match ConfigSync::load(&target) {
                            Ok(new_sync) => {
                                config_sync = new_sync;
                                watcher.take();
                                let (w, rx_new) = start_watcher(&target);
                                watcher = w;
                                conf_rx = rx_new;
                                tracker.restart_required.clear();
                                tracker.backend_pending = false;

                                sink.emit(UiEvent::ConfPathChanged {
                                    path: target,
                                    is_custom,
                                });
                                sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
                                sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));
                                sink.emit(UiEvent::Notice(Notice::ConfPathSwitched));

                                // Restart aria2c so it boots with the newly selected `--conf-path`.
                                if let Some(mut b) = backend.take() {
                                    sink.emit(UiEvent::Backend(BackendState::Restarting));
                                    let _ = b.process.shutdown(&mut b.rpc).await;
                                }
                                backend = start_backend(&cfg.exe_dir, &config_sync, true, &sink).await;
                                if let Some(ref mut b) = backend {
                                    poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                                    poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                                }
                            }
                            Err(err) => {
                                sink.emit(UiEvent::Notice(Notice::AddFailed {
                                    detail: err.to_string(),
                                }));
                            }
                        }
                    }
                    Command::RestartBackend => {
                        if let Some(mut b) = backend.take() {
                            sink.emit(UiEvent::Backend(BackendState::Restarting));
                            let _ = b.process.shutdown(&mut b.rpc).await;
                        }
                        let _ = config_sync.on_file_changed();
                        sink.emit(UiEvent::Settings(config_sync.ui_settings().values));

                        backend = start_backend(&cfg.exe_dir, &config_sync, true, &sink).await;
                        if let Some(ref mut b) = backend {
                            tracker.restart_required.clear();
                            tracker.backend_pending = false;
                            sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));
                            poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
                            poll_sleep.as_mut().reset(Instant::now() + poll_interval);
                        } else {
                            sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));
                        }
                    }
                }
            }
            () = &mut poll_sleep, if polling_enabled => {
                if let Some(ref mut b) = backend {
                    poll_interval = poll_once(b, &mut completions, ui_visible, &mut last_tray_stat, &sink).await;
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

async fn drain_until_shutdown(rx: &mut UnboundedReceiver<Command>, sink: &impl UiSink) {
    while let Some(cmd) = rx.recv().await {
        if matches!(cmd, Command::Shutdown) {
            sink.emit(UiEvent::ShutdownComplete);
            return;
        }
    }
}

fn start_watcher(conf: &Path) -> (Option<ConfWatcher>, UnboundedReceiver<()>) {
    let (raw_tx, raw_rx) = mpsc::unbounded_channel();
    let watcher = watch(conf, raw_tx).ok();
    let debounced = debounce(raw_rx, DEFAULT_DEBOUNCE);
    (watcher, debounced)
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

async fn poll_once(
    backend: &mut RunningBackend,
    completions: &mut CompletionTracker,
    ui_visible: bool,
    last_tray_stat: &mut Option<GlobalView>,
    sink: &impl UiSink,
) -> Duration {
    match backend.rpc.poll_snapshot().await {
        Ok(snapshot) => {
            backend.consecutive_failures = 0;
            completions.observe(&snapshot, sink);
            let interval =
                next_poll_interval_for_visibility(snapshot.global_stat.num_active, ui_visible);
            let stat = GlobalView {
                down_speed: format_speed_or_zero(snapshot.global_stat.download_speed),
                up_speed: format_speed_or_zero(snapshot.global_stat.upload_speed),
                num_active: snapshot.global_stat.num_active,
                num_waiting: snapshot.global_stat.num_waiting,
            };
            if ui_visible {
                *last_tray_stat = Some(stat.clone());
                emit_snapshot(stat, snapshot, sink);
            } else if last_tray_stat.as_ref() != Some(&stat) {
                *last_tray_stat = Some(stat.clone());
                sink.emit(UiEvent::TrayStat(stat));
            }
            interval
        }
        Err(_) => {
            backend.consecutive_failures = backend.consecutive_failures.saturating_add(1);
            if ui_visible {
                Duration::from_secs(4)
            } else {
                Duration::from_secs(10)
            }
        }
    }
}

fn emit_snapshot(stat: GlobalView, snapshot: Snapshot, sink: &impl UiSink) {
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

    // Show the most recently completed downloads first.
    completed.reverse();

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

    let percent = if task.total_length > 0 {
        format!("{:.1}%", (progress * 100.0).clamp(0.0, 100.0))
    } else {
        String::new()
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

    let dir = normalize_native_path(Path::new(&task.dir))
        .to_string_lossy()
        .into_owned();

    let raw_file = task
        .files
        .iter()
        .find(|f| f.selected && !f.path.is_empty() && !f.path.starts_with("[METADATA]"))
        .or_else(|| {
            task.files
                .iter()
                .find(|f| !f.path.is_empty() && !f.path.starts_with("[METADATA]"))
        })
        .map(|f| f.path.as_str());

    let path = match raw_file {
        Some(file_path) => resolve_task_file_path(&dir, file_path),
        None => dir.clone(),
    };

    let primary_uri = task
        .files
        .first()
        .and_then(|f| f.uris.first())
        .map(|u| u.uri.clone())
        .filter(|u| !u.is_empty())
        .or_else(|| {
            task.info_hash
                .as_deref()
                .filter(|h| !h.is_empty())
                .map(|h| format!("magnet:?xt=urn:btih:{h}"))
        })
        .unwrap_or_default();

    let error_message = task
        .error_message
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    TaskView {
        gid: task.gid,
        name,
        state,
        progress,
        percent,
        completed,
        total,
        speed,
        eta,
        kind,
        path,
        dir,
        error_code: task.error_code.unwrap_or_default(),
        error_message,
        primary_uri,
        completed_bytes: task.completed_length,
        total_bytes: task.total_length,
        speed_bytes: task.download_speed,
    }
}

fn resolve_task_file_path(dir: &str, file_path: &str) -> String {
    let norm_file = normalize_native_path(Path::new(file_path));
    let resolved = if norm_file.is_absolute() || dir.is_empty() {
        norm_file
    } else {
        normalize_native_path(&Path::new(dir).join(norm_file))
    };
    resolved.to_string_lossy().into_owned()
}

async fn handle_add_uris(
    backend: &mut Option<RunningBackend>,
    uris: Vec<String>,
    dir: Option<String>,
    options: &TaskOptions,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: "aria2c offline".to_string(),
        }));
        return;
    };

    let valid_uris: Vec<String> = uris
        .into_iter()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .collect();
    if valid_uris.is_empty() {
        return;
    }

    let opts = match options.build_aria2_options(dir.as_deref(), valid_uris.len() == 1) {
        Ok(o) => o,
        Err(detail) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
            return;
        }
    };

    let mut added = 0usize;
    let mut last_err = None;
    for uri in valid_uris {
        match b.rpc.add_uri_with_values(vec![uri], opts.clone()).await {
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
    options: &TaskOptions,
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

    let opts = match options.build_aria2_options(dir.as_deref(), false) {
        Ok(o) => o,
        Err(detail) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
            return;
        }
    };

    match b.rpc.add_torrent_with_values(&bytes, opts).await {
        Ok(_) => sink.emit(UiEvent::Notice(Notice::TaskAdded)),
        Err(err) => sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: err.to_string(),
        })),
    }
}

async fn retry_single_gid(b: &mut RunningBackend, gid: &str) -> Result<(), String> {
    let info = b
        .rpc
        .tell_status(gid, Some(&["dir", "files", "infoHash"]))
        .await
        .map_err(|e| e.to_string())?;

    let mut uris: Vec<String> = Vec::new();
    if let Some(first_file) = info.files.first() {
        for u in &first_file.uris {
            if !u.uri.is_empty() && !uris.contains(&u.uri) {
                uris.push(u.uri.clone());
            }
        }
    }
    if uris.is_empty()
        && let Some(hash) = info.info_hash.as_deref().filter(|h| !h.is_empty())
    {
        uris.push(format!("magnet:?xt=urn:btih:{hash}"));
    }

    if uris.is_empty() {
        return Err("no source URI available to retry".to_string());
    }

    let opts = (!info.dir.trim().is_empty()).then(|| {
        let mut map = BTreeMap::new();
        map.insert("dir".to_string(), info.dir);
        map
    });

    let _ = b.rpc.remove_download_result(gid).await;
    b.rpc
        .add_uri(uris, opts)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn handle_retry(backend: &mut Option<RunningBackend>, gid: &str, sink: &impl UiSink) {
    let Some(b) = backend.as_mut() else {
        return;
    };

    match retry_single_gid(b, gid).await {
        Ok(()) => sink.emit(UiEvent::Notice(Notice::TaskRetried)),
        Err(detail) => sink.emit(UiEvent::Notice(Notice::AddFailed { detail })),
    }
}

async fn handle_retry_all_failed(backend: &mut Option<RunningBackend>, sink: &impl UiSink) {
    let Some(b) = backend.as_mut() else {
        return;
    };
    let Ok(snapshot) = b.rpc.poll_snapshot().await else {
        return;
    };

    let failed_gids: Vec<String> = snapshot
        .stopped
        .into_iter()
        .filter(|t| t.status == TaskStatus::Error)
        .map(|t| t.gid)
        .collect();

    let mut retried = 0usize;
    let mut last_err = None;
    for gid in failed_gids {
        match retry_single_gid(b, &gid).await {
            Ok(()) => retried += 1,
            Err(err) => last_err = Some(err),
        }
    }

    if retried > 0 {
        sink.emit(UiEvent::Notice(Notice::FailedRetried { count: retried }));
    } else if let Some(detail) = last_err {
        sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
    }
}

async fn handle_clear_failed(backend: &mut Option<RunningBackend>, sink: &impl UiSink) {
    let Some(b) = backend.as_mut() else {
        return;
    };
    let Ok(snapshot) = b.rpc.poll_snapshot().await else {
        return;
    };

    let mut cleared = 0usize;
    for task in snapshot
        .stopped
        .iter()
        .filter(|t| t.status == TaskStatus::Error)
    {
        if b.rpc.remove_download_result(&task.gid).await.is_ok() {
            cleared += 1;
        }
    }
    if cleared > 0 {
        sink.emit(UiEvent::Notice(Notice::FailedCleared { count: cleared }));
    }
}

async fn handle_prioritize_task(
    backend: &mut Option<RunningBackend>,
    gid: &str,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        return;
    };
    match b.rpc.change_position(gid, 0, "POS_SET").await {
        Ok(_) => sink.emit(UiEvent::Notice(Notice::TaskPrioritized)),
        Err(err) => sink.emit(UiEvent::Notice(Notice::ActionFailed {
            detail: err.to_string(),
        })),
    }
}

async fn handle_fetch_task_detail(
    backend: &mut Option<RunningBackend>,
    gid: &str,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        sink.emit(UiEvent::TaskDetailFailed {
            gid: gid.to_string(),
        });
        return;
    };

    let Ok(status) = b.rpc.tell_status(gid, None).await else {
        sink.emit(UiEvent::TaskDetailFailed {
            gid: gid.to_string(),
        });
        return;
    };
    let files = b.rpc.get_files(gid).await.unwrap_or_default();
    sink.emit(UiEvent::TaskDetail(Box::new(build_task_detail_view(
        status, files,
    ))));
}

async fn handle_select_task_files(
    backend: &mut Option<RunningBackend>,
    gid: &str,
    selected_indices: &[u64],
    sink: &impl UiSink,
) {
    let Some(select_str) = format_select_file_option(selected_indices) else {
        sink.emit(UiEvent::Notice(Notice::FileSelectionEmpty));
        return;
    };
    let Some(b) = backend.as_mut() else {
        return;
    };

    let mut opts = BTreeMap::new();
    opts.insert("select-file".to_string(), select_str);
    match b.rpc.change_option(gid, &opts).await {
        Ok(_) => {
            sink.emit(UiEvent::Notice(Notice::FileSelectionApplied));
            handle_fetch_task_detail(backend, gid, sink).await;
        }
        Err(err) => sink.emit(UiEvent::Notice(Notice::ActionFailed {
            detail: err.to_string(),
        })),
    }
}

async fn handle_enable_browser_integration(
    config_sync: &mut ConfigSync,
    backend: &mut Option<RunningBackend>,
    tracker: &mut SyncTracker,
    sink: &impl UiSink,
) {
    let mut changes: Vec<(&str, Option<String>)> =
        vec![("rpc-allow-origin-all", Some("true".to_string()))];
    let has_secret = config_sync
        .get("rpc-secret")
        .is_some_and(|s| !s.trim().is_empty());
    if !has_secret && let Ok(full_hex) = generate_secret() {
        let token: String = full_hex.chars().take(24).collect();
        changes.push(("rpc-secret", Some(token)));
    }

    let change_refs: Vec<(&str, Option<&str>)> =
        changes.iter().map(|(k, v)| (*k, v.as_deref())).collect();

    sink.emit(UiEvent::Sync(SyncState::Saving));
    match config_sync.apply_ui_changes(&change_refs) {
        Ok(res) => {
            for r in res.restart_required {
                tracker.restart_required.insert(r);
            }
            push_hot_options(backend, res.hot, tracker).await;
            sink.emit(UiEvent::Settings(res.ui.values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            sink.emit(UiEvent::Notice(Notice::BrowserRpcConfigured));
        }
        Err(err) => {
            sink.emit(UiEvent::Notice(Notice::ActionFailed {
                detail: err.to_string(),
            }));
            sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
        }
    }
}

async fn handle_update_public_trackers(
    config_sync: &mut ConfigSync,
    backend: &mut Option<RunningBackend>,
    tracker: &mut SyncTracker,
    sink: &impl UiSink,
) {
    let Some(b) = backend.as_mut() else {
        sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed {
            detail: "aria2c offline".to_string(),
        }));
        return;
    };

    sink.emit(UiEvent::TrackersUpdating(true));
    sink.emit(UiEvent::Notice(Notice::TrackersUpdating));

    let temp_dir = std::env::temp_dir().join("fluxdl-trackers");
    if let Err(err) = fs::create_dir_all(&temp_dir) {
        sink.emit(UiEvent::TrackersUpdating(false));
        sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed {
            detail: err.to_string(),
        }));
        return;
    }

    let temp_name = format!("trackers_{}.txt", std::process::id());
    let temp_file = temp_dir.join(&temp_name);
    let _ = fs::remove_file(&temp_file);

    let mut last_err = "no public tracker mirror responded".to_string();
    let mut fetched_raw: Option<String> = None;

    for &url in PUBLIC_TRACKER_SOURCES {
        let _ = fs::remove_file(&temp_file);
        let mut opts = BTreeMap::new();
        opts.insert("dir".to_string(), temp_dir.to_string_lossy().into_owned());
        opts.insert("out".to_string(), temp_name.clone());
        opts.insert("allow-overwrite".to_string(), "true".to_string());
        opts.insert("auto-file-renaming".to_string(), "false".to_string());
        opts.insert("max-tries".to_string(), "2".to_string());
        opts.insert("timeout".to_string(), "12".to_string());
        opts.insert("connect-timeout".to_string(), "10".to_string());
        opts.insert("max-connection-per-server".to_string(), "1".to_string());
        opts.insert("split".to_string(), "1".to_string());

        let gid = match b.rpc.add_uri(vec![url.to_string()], Some(opts)).await {
            Ok(g) => g,
            Err(err) => {
                last_err = err.to_string();
                continue;
            }
        };

        let deadline = Instant::now() + Duration::from_secs(15);
        let mut completed = false;
        while Instant::now() < deadline {
            match b
                .rpc
                .tell_status(&gid, Some(&["status", "errorMessage"]))
                .await
            {
                Ok(info) => match info.status {
                    TaskStatus::Complete => {
                        completed = true;
                        break;
                    }
                    TaskStatus::Error | TaskStatus::Removed => {
                        if let Some(msg) = info.error_message.filter(|m| !m.trim().is_empty()) {
                            last_err = msg;
                        }
                        break;
                    }
                    _ => tokio::time::sleep(Duration::from_millis(200)).await,
                },
                Err(err) => {
                    last_err = err.to_string();
                    break;
                }
            }
        }

        if !completed {
            let _ = b.rpc.force_remove(&gid).await;
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        let _ = b.rpc.remove_download_result(&gid).await;

        if completed {
            match fs::read_to_string(&temp_file) {
                Ok(content) if !content.trim().is_empty() => {
                    fetched_raw = Some(content);
                    break;
                }
                Ok(_) => {
                    last_err = "downloaded tracker list was empty".to_string();
                }
                Err(err) => {
                    last_err = err.to_string();
                }
            }
        }
    }

    let _ = fs::remove_file(&temp_file);

    let Some(raw) = fetched_raw else {
        sink.emit(UiEvent::TrackersUpdating(false));
        sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed {
            detail: last_err,
        }));
        return;
    };

    let trackers = parse_tracker_list(&raw);
    if trackers.is_empty() {
        sink.emit(UiEvent::TrackersUpdating(false));
        sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed {
            detail: "no valid tracker URLs parsed".to_string(),
        }));
        return;
    }

    let csv = format_trackers_csv(&trackers);
    let count = trackers.len();
    handle_apply_setting(
        config_sync,
        backend,
        tracker,
        "bt-tracker",
        Some(&csv),
        sink,
    )
    .await;
    sink.emit(UiEvent::TrackersUpdating(false));
    sink.emit(UiEvent::Notice(Notice::TrackersUpdated { count }));
}

async fn handle_clear_completed(backend: &mut Option<RunningBackend>, sink: &impl UiSink) {
    let Some(b) = backend.as_mut() else {
        return;
    };

    let Ok(snapshot) = b.rpc.poll_snapshot().await else {
        return;
    };

    let has_errors = snapshot
        .stopped
        .iter()
        .any(|t| t.status == TaskStatus::Error);

    if !has_errors {
        let _ = b.rpc.purge_download_result().await;
    } else {
        for task in snapshot
            .stopped
            .iter()
            .filter(|t| matches!(t.status, TaskStatus::Complete | TaskStatus::Removed))
        {
            let _ = b.rpc.remove_download_result(&task.gid).await;
        }
    }

    sink.emit(UiEvent::Notice(Notice::CompletedCleared));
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
    use crate::rpc_client::types::{FileEntry, UriEntry};

    #[test]
    fn adaptive_poll_interval_scales_with_active_tasks() {
        assert_eq!(next_poll_interval(0), Duration::from_secs(4));
        assert_eq!(next_poll_interval(1), Duration::from_secs(1));
        assert_eq!(next_poll_interval(10), Duration::from_secs(1));
        assert_eq!(
            next_poll_interval_for_visibility(0, false),
            Duration::from_secs(10)
        );
        assert_eq!(
            next_poll_interval_for_visibility(2, false),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn to_task_view_preserves_error_message_and_normalizes_paths() {
        let status = DownloadStatus {
            gid: "abc123".into(),
            status: TaskStatus::Error,
            total_length: 1024,
            completed_length: 0,
            upload_length: 0,
            download_speed: 0,
            upload_speed: 0,
            connections: 0,
            error_code: Some("22".into()),
            error_message: Some("  The response status is not successful. status=403 \n".into()),
            dir: "D:/Downloads/".into(),
            files: vec![FileEntry {
                index: 1,
                path: "D:\\Downloads/folder/archive.zip".into(),
                length: 1024,
                completed_length: 0,
                selected: true,
                uris: vec![UriEntry {
                    uri: "https://example.com/archive.zip".into(),
                    status: "used".into(),
                }],
            }],
            bittorrent: None,
            info_hash: None,
            num_seeders: None,
            seeder: None,
        };

        let view = to_task_view(status);
        assert_eq!(view.state, TaskState::Error);
        assert_eq!(view.error_code, "22");
        assert_eq!(
            view.error_message,
            "The response status is not successful. status=403"
        );
        #[cfg(windows)]
        {
            assert_eq!(view.dir, r"D:\Downloads");
            assert_eq!(view.path, r"D:\Downloads\folder\archive.zip");
        }
    }
}
