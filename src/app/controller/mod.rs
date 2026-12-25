//! Single-actor background controller orchestrating `aria2c`, JSON-RPC polling, and `aria2.conf` sync.

mod background;
mod config;
mod lifecycle;
mod snapshot;
mod tasks;

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, Sleep};

use crate::config_sync::ConfigSync;
use crate::config_sync::template::{DataPaths, ensure_initialized};
use crate::config_sync::watcher::ConfWatcher;
use crate::process_manager::Aria2Process;
use crate::rpc_client::Aria2Rpc;

use super::command::Command;
use super::event::{BackendState, GlobalView, Notice, SyncState, UiEvent, UiSink, UpdateStatus};
use super::prefs::{UiPrefs, save_prefs};
use super::temp_fetch::InternalGidSet;
use super::updater::UpdateRuntime;

use background::{
    BackgroundJobs, BgEvent, UpdateContext, begin_stage_or_launch, on_update_checked,
    on_update_staged,
};
use config::{
    ReloadMode, finish_public_trackers_update, first_conf_error, handle_apply_setting,
    handle_enable_browser_integration, handle_reload_config, reconcile_pending_hot_options,
};
use lifecycle::{StartMode, drain_until_shutdown, start_backend, start_watcher};
use snapshot::{CompletionTracker, SnapshotCache, poll_once};
use tasks::{
    handle_add_torrent, handle_add_uris, handle_batch_pause, handle_batch_remove,
    handle_batch_resume, handle_clear_completed, handle_clear_failed, handle_fetch_task_detail,
    handle_prioritize_task, handle_remove, handle_retry, handle_retry_all_failed,
    handle_select_task_files,
};

const MAX_CRASH_AUTO_RESTARTS: usize = 3;
const CRASH_RESTART_WINDOW: Duration = Duration::from_secs(60);
const PREFS_SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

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
#[must_use]
pub fn next_poll_interval(num_active: u64) -> Duration {
    next_poll_interval_for_visibility(num_active, true)
}

/// Computes the adaptive polling interval, lengthening polls while minimized or in the tray.
#[must_use]
pub fn next_poll_interval_for_visibility(num_active: u64, ui_visible: bool) -> Duration {
    if num_active > 0 {
        if ui_visible {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(2)
        }
    } else if ui_visible {
        Duration::from_secs(4)
    } else {
        Duration::from_secs(15)
    }
}

pub(super) struct RunningBackend {
    pub(super) process: Aria2Process,
    pub(super) rpc: Aria2Rpc,
    pub(super) rpc_port: u16,
    pub(super) rpc_secret: String,
    pub(super) consecutive_failures: u8,
}

pub(super) struct SyncTracker {
    pub(super) restart_required: BTreeSet<String>,
    pub(super) pending_hot: BTreeMap<String, String>,
    pub(super) backend_pending: bool,
}

impl SyncTracker {
    pub(super) fn new() -> Self {
        Self {
            restart_required: BTreeSet::new(),
            pending_hot: BTreeMap::new(),
            backend_pending: false,
        }
    }

    pub(super) fn current_state(&self, sync: &ConfigSync) -> SyncState {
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

struct ControllerState {
    exe_dir: PathBuf,
    paths: DataPaths,
    config_sync: ConfigSync,
    tracker: SyncTracker,
    completions: CompletionTracker,
    update_runtime: UpdateRuntime,
    internal_gids: InternalGidSet,
    bg_jobs: BackgroundJobs,
    bg_tx: UnboundedSender<BgEvent>,
    bg_rx: UnboundedReceiver<BgEvent>,
    crash_times: VecDeque<Instant>,
    watcher: Option<ConfWatcher>,
    conf_rx: UnboundedReceiver<()>,
    conf_rx_open: bool,
    backend: Option<RunningBackend>,
    ui_visible: bool,
    last_tray_stat: Option<GlobalView>,
    snapshot_cache: SnapshotCache,
    pending_prefs: Option<UiPrefs>,
}

impl ControllerState {
    async fn init(cfg: ControllerConfig, sink: &impl UiSink) -> Result<Self, String> {
        let paths =
            ensure_initialized(&cfg.data_dir, &cfg.download_dir).map_err(|err| err.to_string())?;
        let (active_conf_path, is_custom_conf) = match cfg.conf_override {
            Some(custom) if custom.is_file() => (custom, true),
            _ => (paths.conf.clone(), false),
        };
        let mut config_sync = ConfigSync::load(&active_conf_path).map_err(|err| err.to_string())?;
        if let Err(err) = config_sync.ensure_session_file_ready(&paths.session) {
            crate::logging::warn(&format!("session file check failed: {err}"));
        }

        let tracker = SyncTracker::new();
        sink.emit(UiEvent::ConfPathChanged {
            path: active_conf_path.clone(),
            is_custom: is_custom_conf,
        });
        sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
        sink.emit(UiEvent::Sync(tracker.current_state(&config_sync)));

        let (watcher, conf_rx) = start_watcher(&active_conf_path);
        let conf_rx_open = watcher.is_some();
        let backend = start_backend(&cfg.exe_dir, &config_sync, StartMode::Initial, sink).await;
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();

        Ok(Self {
            exe_dir: cfg.exe_dir,
            paths,
            config_sync,
            tracker,
            completions: CompletionTracker::default(),
            update_runtime: UpdateRuntime::default(),
            internal_gids: Arc::new(Mutex::new(HashSet::new())),
            bg_jobs: BackgroundJobs::default(),
            bg_tx,
            bg_rx,
            crash_times: VecDeque::new(),
            watcher,
            conf_rx,
            conf_rx_open,
            backend,
            ui_visible: true,
            last_tray_stat: None,
            snapshot_cache: SnapshotCache::default(),
            pending_prefs: None,
        })
    }

    fn flush_pending_prefs(&mut self) {
        if let Some(prefs) = self.pending_prefs.take()
            && let Err(err) = save_prefs(&self.paths.ui_ini, &prefs)
        {
            crate::logging::warn(&format!("failed to save ui.ini: {err}"));
        }
    }

    fn backend_endpoint(&self) -> Option<(u16, String)> {
        self.backend
            .as_ref()
            .map(|b| (b.rpc_port, b.rpc_secret.clone()))
    }

    fn rpc_mut(&mut self) -> Option<&mut Aria2Rpc> {
        self.backend.as_mut().map(|b| &mut b.rpc)
    }

    async fn poll_and_reschedule(&mut self, poll_sleep: Pin<&mut Sleep>, sink: &impl UiSink) {
        let Some(ref mut b) = self.backend else {
            return;
        };
        let interval = poll_once(
            b,
            &mut self.completions,
            &self.internal_gids,
            self.ui_visible,
            &mut self.last_tray_stat,
            &mut self.snapshot_cache,
            sink,
        )
        .await;
        if b.consecutive_failures == 0 {
            reconcile_pending_hot_options(&mut b.rpc, &mut self.tracker, &self.config_sync, sink)
                .await;
            poll_sleep.reset(Instant::now() + interval);
            return;
        }
        if b.consecutive_failures >= 2
            && let Some(status) = b.process.try_wait().ok().flatten()
        {
            let stderr_tail = b.process.stderr_tail_snapshot();
            self.handle_unexpected_exit(status.code(), &stderr_tail, poll_sleep, sink)
                .await;
        } else {
            poll_sleep.reset(Instant::now() + interval);
        }
    }

    async fn handle_unexpected_exit(
        &mut self,
        exit_code: Option<i32>,
        stderr_tail: &str,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        let trimmed = stderr_tail.trim();
        crate::logging::error(&format!(
            "aria2c exited unexpectedly (code={exit_code:?}): {trimmed}"
        ));
        self.bg_jobs.abort_all();
        self.backend = None;

        let now = Instant::now();
        while self
            .crash_times
            .front()
            .is_some_and(|&t| now.saturating_duration_since(t) > CRASH_RESTART_WINDOW)
        {
            self.crash_times.pop_front();
        }

        if self.crash_times.len() < MAX_CRASH_AUTO_RESTARTS {
            self.crash_times.push_back(now);
            let attempt = self.crash_times.len();
            crate::logging::warn(&format!(
                "attempting automatic aria2c recovery ({attempt}/{MAX_CRASH_AUTO_RESTARTS})"
            ));
            if let Err(err) = self
                .config_sync
                .ensure_session_file_ready(&self.paths.session)
            {
                crate::logging::warn(&format!("session check before recovery failed: {err}"));
            }
            self.backend =
                start_backend(&self.exe_dir, &self.config_sync, StartMode::Restart, sink).await;
            if self.backend.is_some() {
                self.tracker.restart_required.clear();
                self.tracker.pending_hot.clear();
                self.tracker.backend_pending = false;
                sink.emit(UiEvent::Sync(self.tracker.current_state(&self.config_sync)));
                poll_sleep.reset(Instant::now() + Duration::from_millis(500));
                return;
            }
        }

        sink.emit(UiEvent::Backend(BackendState::Disconnected));
        let detail = if trimmed.is_empty() {
            format!("aria2c exited unexpectedly (code={exit_code:?})")
        } else {
            format!("aria2c exited (code={exit_code:?}): {trimmed}")
        };
        emit_action_failed(detail, sink);
    }

    async fn handle_command(
        &mut self,
        cmd: Command,
        poll_sleep: Pin<&mut Sleep>,
        prefs_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) -> bool {
        match cmd {
            Command::Shutdown => {
                self.flush_pending_prefs();
                self.shutdown_backend().await;
                sink.emit(UiEvent::ShutdownComplete);
                return true;
            }
            Command::SavePrefs(prefs) => {
                self.pending_prefs = Some(prefs);
                prefs_sleep.reset(Instant::now() + PREFS_SAVE_DEBOUNCE);
            }
            Command::SetUiVisible(visible) => {
                self.handle_set_ui_visible(visible, poll_sleep, sink).await;
            }
            Command::RefreshNow => {
                self.snapshot_cache.clear();
                self.poll_and_reschedule(poll_sleep, sink).await;
            }
            Command::AddUris { .. }
            | Command::AddTorrent { .. }
            | Command::Pause(_)
            | Command::Resume(_)
            | Command::Retry(_)
            | Command::RetryAllFailed
            | Command::ClearFailed
            | Command::PrioritizeTask(_)
            | Command::FetchTaskDetail(_)
            | Command::SelectTaskFiles { .. }
            | Command::PauseAll
            | Command::ResumeAll
            | Command::Remove { .. }
            | Command::ClearCompleted
            | Command::BatchPause(_)
            | Command::BatchResume(_)
            | Command::BatchRemove { .. } => {
                self.handle_task_command(cmd, poll_sleep, sink).await;
            }
            Command::ApplySetting { .. }
            | Command::QuickSetDownLimit(_)
            | Command::QuickSetUpLimit(_)
            | Command::EnableBrowserIntegration
            | Command::UpdatePublicTrackers
            | Command::CheckForUpdates { .. }
            | Command::InstallUpdate
            | Command::ReloadConfig
            | Command::SwitchConfPath(_)
            | Command::RestartBackend => {
                self.handle_system_command(cmd, poll_sleep, sink).await;
            }
        }
        false
    }

    async fn handle_set_ui_visible(
        &mut self,
        visible: bool,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        let became_visible = !self.ui_visible && visible;
        let became_hidden = self.ui_visible && !visible;
        self.ui_visible = visible;

        if became_visible {
            self.snapshot_cache.clear();
            self.poll_and_reschedule(poll_sleep, sink).await;
        } else if became_hidden {
            self.snapshot_cache.clear();
            let num_active = self.last_tray_stat.as_ref().map_or(0, |s| s.num_active);
            let next = next_poll_interval_for_visibility(num_active, false);
            poll_sleep.reset(Instant::now() + next);
        }
    }

    async fn handle_task_command(
        &mut self,
        cmd: Command,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        if let Command::FetchTaskDetail(gid) = cmd {
            handle_fetch_task_detail(self.rpc_mut(), &gid, sink).await;
            return;
        }
        self.dispatch_mutating_task_command(cmd, sink).await;
        self.poll_and_reschedule(poll_sleep, sink).await;
    }

    async fn dispatch_mutating_task_command(&mut self, cmd: Command, sink: &impl UiSink) {
        match cmd {
            Command::AddUris { uris, dir, options } => {
                handle_add_uris(self.rpc_mut(), uris, dir.as_deref(), &options, sink).await;
            }
            Command::AddTorrent { path, dir, options } => {
                handle_add_torrent(self.rpc_mut(), &path, dir.as_deref(), &options, sink).await;
            }
            Command::Pause(gid) => self.run_pause_resume(Some(gid), true, sink).await,
            Command::Resume(gid) => self.run_pause_resume(Some(gid), false, sink).await,
            Command::PauseAll => self.run_pause_resume(None, true, sink).await,
            Command::ResumeAll => self.run_pause_resume(None, false, sink).await,
            other => self.dispatch_secondary_task_command(other, sink).await,
        }
    }

    async fn dispatch_secondary_task_command(&mut self, cmd: Command, sink: &impl UiSink) {
        match cmd {
            Command::Retry(gid) => handle_retry(self.rpc_mut(), &gid, sink).await,
            Command::RetryAllFailed => handle_retry_all_failed(self.rpc_mut(), sink).await,
            Command::ClearFailed => handle_clear_failed(self.rpc_mut(), sink).await,
            Command::PrioritizeTask(gid) => {
                handle_prioritize_task(self.rpc_mut(), &gid, sink).await;
            }
            Command::SelectTaskFiles {
                gid,
                selected_indices,
            } => {
                handle_select_task_files(self.rpc_mut(), &gid, &selected_indices, sink).await;
            }
            Command::Remove { gid, delete_files } => {
                handle_remove(self.rpc_mut(), &gid, delete_files, sink).await;
            }
            Command::ClearCompleted => handle_clear_completed(self.rpc_mut(), sink).await,
            Command::BatchPause(gids) => {
                handle_batch_pause(self.rpc_mut(), &gids, sink).await;
            }
            Command::BatchResume(gids) => {
                handle_batch_resume(self.rpc_mut(), &gids, sink).await;
            }
            Command::BatchRemove { gids, delete_files } => {
                handle_batch_remove(self.rpc_mut(), &gids, delete_files, sink).await;
            }
            _ => {}
        }
    }

    async fn run_pause_resume(&mut self, gid: Option<String>, pause: bool, sink: &impl UiSink) {
        let Some(rpc) = self.rpc_mut() else {
            return;
        };
        let res = match (gid.as_deref(), pause) {
            (Some(id), true) => rpc.pause(id).await,
            (Some(id), false) => rpc.unpause(id).await,
            (None, true) => rpc.pause_all().await,
            (None, false) => rpc.unpause_all().await,
        };
        if let Err(err) = res {
            emit_action_failed(err.to_string(), sink);
        }
    }

    async fn handle_system_command(
        &mut self,
        cmd: Command,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        match cmd {
            Command::ApplySetting { key, value } => {
                let rpc = self.backend.as_mut().map(|b| &mut b.rpc);
                let _res = handle_apply_setting(
                    &mut self.config_sync,
                    rpc,
                    &mut self.tracker,
                    &key,
                    value.as_deref(),
                    sink,
                )
                .await;
            }
            Command::QuickSetDownLimit(limit) => {
                self.apply_quick_speed_limit(false, limit, sink).await;
            }
            Command::QuickSetUpLimit(limit) => {
                self.apply_quick_speed_limit(true, limit, sink).await;
            }
            Command::EnableBrowserIntegration => {
                let rpc = self.backend.as_mut().map(|b| &mut b.rpc);
                handle_enable_browser_integration(
                    &mut self.config_sync,
                    rpc,
                    &mut self.tracker,
                    sink,
                )
                .await;
            }
            Command::UpdatePublicTrackers => self.handle_update_public_trackers(sink),
            Command::CheckForUpdates {
                manual,
                auto_install,
            } => self.handle_check_updates(manual, auto_install, sink),
            Command::InstallUpdate => self.handle_install_update(sink),
            Command::ReloadConfig => {
                let rpc = self.backend.as_mut().map(|b| &mut b.rpc);
                handle_reload_config(
                    &mut self.config_sync,
                    rpc,
                    &mut self.tracker,
                    ReloadMode::Force,
                    sink,
                )
                .await;
            }
            Command::SwitchConfPath(new_override) => {
                self.handle_switch_conf_path(new_override, poll_sleep, sink)
                    .await;
            }
            Command::RestartBackend => self.handle_restart_backend(poll_sleep, sink).await,
            _ => {}
        }
    }

    async fn apply_quick_speed_limit(
        &mut self,
        is_upload: bool,
        limit: String,
        sink: &impl UiSink,
    ) {
        let key = if is_upload {
            "max-overall-upload-limit"
        } else {
            "max-overall-download-limit"
        };
        let rpc = self.backend.as_mut().map(|b| &mut b.rpc);
        let res = handle_apply_setting(
            &mut self.config_sync,
            rpc,
            &mut self.tracker,
            key,
            Some(&limit),
            sink,
        )
        .await;
        if res.is_ok() {
            let notice = if is_upload {
                Notice::UploadSpeedLimitChanged { limit }
            } else {
                Notice::SpeedLimitChanged { limit }
            };
            sink.emit(UiEvent::Notice(notice));
        }
    }

    fn handle_update_public_trackers(&mut self, sink: &impl UiSink) {
        if self.bg_jobs.is_tracker_running() {
            return;
        }
        let Some((port, secret)) = self.backend_endpoint() else {
            sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed {
                detail: "aria2c offline".to_string(),
            }));
            return;
        };
        sink.emit(UiEvent::TrackersUpdating(true));
        sink.emit(UiEvent::Notice(Notice::TrackersUpdating));
        self.bg_jobs.spawn_fetch_trackers(
            port,
            secret,
            Arc::clone(&self.internal_gids),
            self.bg_tx.clone(),
        );
    }

    fn handle_check_updates(&mut self, manual: bool, auto_install: bool, sink: &impl UiSink) {
        if self.update_runtime.is_restarting() || self.bg_jobs.is_update_running() {
            return;
        }
        let Some((port, secret)) = self.backend_endpoint() else {
            if manual {
                sink.emit(UiEvent::Notice(Notice::UpdateFailed {
                    detail: "aria2c offline".to_string(),
                }));
            }
            return;
        };
        sink.emit(UiEvent::UpdateState(UpdateStatus::Checking));
        self.bg_jobs.spawn_check_updates(
            port,
            secret,
            Arc::clone(&self.internal_gids),
            manual,
            auto_install,
            self.bg_tx.clone(),
        );
    }

    fn handle_install_update(&mut self, sink: &impl UiSink) {
        let endpoint = self.backend_endpoint();
        let mut ctx = UpdateContext {
            runtime: &mut self.update_runtime,
            bg_jobs: &mut self.bg_jobs,
            endpoint,
            internal_gids: &self.internal_gids,
            exe_dir: &self.exe_dir,
            bg_tx: &self.bg_tx,
            sink,
        };
        begin_stage_or_launch(None, false, &mut ctx);
    }

    async fn handle_bg_event(&mut self, event: BgEvent, sink: &impl UiSink) {
        match event {
            BgEvent::TrackersFetched(res) => {
                finish_public_trackers_update(
                    &mut self.config_sync,
                    self.backend.as_mut().map(|b| &mut b.rpc),
                    &mut self.tracker,
                    res,
                    sink,
                )
                .await;
            }
            BgEvent::UpdateChecked {
                manual,
                auto_install,
                result,
            } => {
                let endpoint = self.backend_endpoint();
                let mut ctx = UpdateContext {
                    runtime: &mut self.update_runtime,
                    bg_jobs: &mut self.bg_jobs,
                    endpoint,
                    internal_gids: &self.internal_gids,
                    exe_dir: &self.exe_dir,
                    bg_tx: &self.bg_tx,
                    sink,
                };
                on_update_checked(result, manual, auto_install, &mut ctx);
            }
            BgEvent::UpdateStaged {
                defer_if_busy,
                result,
            } => {
                let num_active = self.last_tray_stat.as_ref().map_or(0, |s| s.num_active);
                on_update_staged(
                    result,
                    defer_if_busy,
                    num_active,
                    &mut self.update_runtime,
                    &self.exe_dir,
                    sink,
                );
            }
        }
    }

    async fn handle_switch_conf_path(
        &mut self,
        new_override: Option<PathBuf>,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        let (target, is_custom) = match new_override {
            Some(p) => (p, true),
            None => (self.paths.conf.clone(), false),
        };
        let new_sync = match ConfigSync::load(&target) {
            Ok(sync) => sync,
            Err(err) => {
                emit_action_failed(err.to_string(), sink);
                return;
            }
        };

        self.config_sync = new_sync;
        if let Err(err) = self
            .config_sync
            .ensure_session_file_ready(&self.paths.session)
        {
            crate::logging::warn(&format!("session check after conf switch failed: {err}"));
        }
        self.watcher.take();
        let (w, rx_new) = start_watcher(&target);
        self.conf_rx_open = w.is_some();
        self.watcher = w;
        self.conf_rx = rx_new;
        self.tracker.restart_required.clear();
        self.tracker.pending_hot.clear();
        self.tracker.backend_pending = false;

        sink.emit(UiEvent::ConfPathChanged {
            path: target,
            is_custom,
        });
        sink.emit(UiEvent::Settings(self.config_sync.ui_settings().values));
        sink.emit(UiEvent::Sync(self.tracker.current_state(&self.config_sync)));
        sink.emit(UiEvent::Notice(Notice::ConfPathSwitched));

        // Restart aria2c so it boots with the newly selected `--conf-path`.
        self.restart_backend_process(poll_sleep, sink).await;
    }

    async fn handle_conf_watcher_event(&mut self, event: Option<()>, sink: &impl UiSink) {
        if event.is_none() {
            self.conf_rx_open = false;
            return;
        }
        handle_reload_config(
            &mut self.config_sync,
            self.backend.as_mut().map(|b| &mut b.rpc),
            &mut self.tracker,
            ReloadMode::External,
            sink,
        )
        .await;
    }
}

/// Runs the background controller actor until [`Command::Shutdown`] is received or `rx` closes.
pub async fn run(cfg: ControllerConfig, mut rx: UnboundedReceiver<Command>, sink: impl UiSink) {
    let mut state = match ControllerState::init(cfg, &sink).await {
        Ok(state) => state,
        Err(detail) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed { detail }));
            drain_until_shutdown(&mut rx, &sink).await;
            return;
        }
    };

    run_event_loop(&mut state, &mut rx, &sink).await;
    state.flush_pending_prefs();
    state.shutdown_backend().await;
}

async fn run_event_loop(
    state: &mut ControllerState,
    rx: &mut UnboundedReceiver<Command>,
    sink: &impl UiSink,
) {
    let poll_sleep = tokio::time::sleep(Duration::from_secs(4));
    let prefs_sleep = tokio::time::sleep(PREFS_SAVE_DEBOUNCE);
    tokio::pin!(poll_sleep);
    tokio::pin!(prefs_sleep);
    state.poll_and_reschedule(poll_sleep.as_mut(), sink).await;

    loop {
        let polling_enabled = state.backend.is_some();
        let conf_rx_open = state.conf_rx_open;
        let has_pending_prefs = state.pending_prefs.is_some();
        tokio::select! {
            maybe_cmd = rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    break;
                };
                if state
                    .handle_command(cmd, poll_sleep.as_mut(), prefs_sleep.as_mut(), sink)
                    .await
                {
                    return;
                }
            }
            () = &mut poll_sleep, if polling_enabled => {
                state.poll_and_reschedule(poll_sleep.as_mut(), sink).await;
            }
            () = &mut prefs_sleep, if has_pending_prefs => {
                state.flush_pending_prefs();
            }
            maybe_bg = state.bg_rx.recv() => {
                if let Some(ev) = maybe_bg {
                    state.handle_bg_event(ev, sink).await;
                }
            }
            maybe_fs = state.conf_rx.recv(), if conf_rx_open => {
                state.handle_conf_watcher_event(maybe_fs, sink).await;
            }
        }
    }
}

pub(super) fn emit_action_failed(detail: String, sink: &impl UiSink) {
    sink.emit(UiEvent::Notice(Notice::ActionFailed { detail }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::event::ConfErrorKind;

    #[test]
    fn adaptive_poll_interval_scales_with_active_tasks() {
        assert_eq!(next_poll_interval(0), Duration::from_secs(4));
        assert_eq!(next_poll_interval(1), Duration::from_secs(1));
        assert_eq!(next_poll_interval(10), Duration::from_secs(1));
        assert_eq!(
            next_poll_interval_for_visibility(0, false),
            Duration::from_secs(15)
        );
        assert_eq!(
            next_poll_interval_for_visibility(2, false),
            Duration::from_secs(2)
        );
    }

    #[test]
    fn sync_tracker_current_state_respects_priority_order() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        std::fs::write(&conf, "dir=D:\\dl\nsplit=16\n").unwrap();
        let sync = ConfigSync::load(&conf).unwrap();

        let mut tracker = SyncTracker::new();
        assert_eq!(tracker.current_state(&sync), SyncState::Synced);

        tracker.restart_required.insert("rpc-secret".into());
        assert_eq!(
            tracker.current_state(&sync),
            SyncState::RestartRequired(vec!["rpc-secret".into()])
        );

        tracker.backend_pending = true;
        assert_eq!(tracker.current_state(&sync), SyncState::BackendPending);

        // Conf syntax/value errors outrank backend_pending and restart_required.
        std::fs::write(&conf, "dir=D:\\dl\nbad_line_no_eq\n").unwrap();
        let bad_sync = ConfigSync::load(&conf).unwrap();
        assert_eq!(
            tracker.current_state(&bad_sync),
            SyncState::ConfError {
                line: 2,
                kind: ConfErrorKind::MissingEquals,
                key: String::new(),
            }
        );
    }
}
