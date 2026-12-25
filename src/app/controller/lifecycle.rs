//! Backend process startup, readiness probing, watcher setup, and shutdown helpers.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::mpsc::{self, Receiver};
use tokio::time::{Instant, Sleep};

use crate::config_sync::ConfigSync;
use crate::config_sync::watcher::{
    ConfWatcher, DEFAULT_DEBOUNCE, WATCHER_CHANNEL_CAPACITY, debounce, watch,
};
use crate::process_manager::{
    Aria2Process, SpawnConfig, StartError, find_aria2c, generate_secret, pick_port,
};
use crate::rpc_client::Aria2Rpc;

use super::super::command::Command;
use super::super::event::{BackendState, Notice, UiEvent, UiSink};
use super::{ControllerState, RunningBackend, emit_action_failed};

const DEFAULT_RPC_PORT: u16 = 6800;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CRASH_AUTO_RESTARTS: usize = 3;
const CRASH_RESTART_WINDOW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(super) enum StartMode {
    Initial,
    /// Caller already emitted `BackendState::Restarting` before shutting down the old process.
    RestartAlreadyAnnounced,
    Restart,
}

pub(super) async fn drain_until_shutdown(rx: &mut Receiver<Command>, sink: &impl UiSink) {
    while let Some(cmd) = rx.recv().await {
        if matches!(cmd, Command::Shutdown) {
            sink.emit(UiEvent::ShutdownComplete);
            return;
        }
    }
}

pub(super) fn start_watcher(conf: &Path) -> (Option<ConfWatcher>, Receiver<()>) {
    let (raw_tx, raw_rx) = mpsc::channel(WATCHER_CHANNEL_CAPACITY);
    let watcher = watch(conf, raw_tx).ok();
    let debounced = debounce(raw_rx, DEFAULT_DEBOUNCE);
    (watcher, debounced)
}

pub(super) async fn start_backend(
    exe_dir: &Path,
    config_sync: &ConfigSync,
    mode: StartMode,
    sink: &impl UiSink,
) -> Option<RunningBackend> {
    match mode {
        StartMode::Initial => sink.emit(UiEvent::Backend(BackendState::Starting)),
        StartMode::Restart => sink.emit(UiEvent::Backend(BackendState::Restarting)),
        StartMode::RestartAlreadyAnnounced => {}
    }

    let path_env = std::env::var_os("PATH");
    let Some(aria2c) = find_aria2c(exe_dir, path_env.as_deref()) else {
        sink.emit(UiEvent::Backend(BackendState::NotFound));
        return None;
    };

    let (port, secret, pass_secret_on_cli) = match resolve_rpc_endpoint(config_sync) {
        Ok(triple) => triple,
        Err(detail) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed { detail }));
            return None;
        }
    };

    let spawn_cfg = SpawnConfig {
        aria2c,
        conf: config_sync.path().to_path_buf(),
        port,
        secret: secret.clone(),
        pass_secret_on_cli,
    };

    let process = match Aria2Process::spawn(&spawn_cfg) {
        Ok(p) => p,
        Err(err) => {
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            return None;
        }
    };

    wait_backend_ready(process, port, secret, sink).await
}

async fn wait_backend_ready(
    mut process: Aria2Process,
    port: u16,
    secret: String,
    sink: &impl UiSink,
) -> Option<RunningBackend> {
    let mut rpc = Aria2Rpc::new(port, Some(secret.clone()));
    match process.wait_ready(&mut rpc, STARTUP_TIMEOUT).await {
        Ok(version) => {
            sink.emit(UiEvent::Backend(BackendState::Connected {
                version,
                rpc_port: port,
            }));
            Some(RunningBackend {
                process,
                rpc,
                rpc_port: port,
                rpc_secret: secret,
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
            let _report = process.shutdown(&mut rpc).await;
            sink.emit(UiEvent::Backend(BackendState::StartFailed {
                detail: err.to_string(),
            }));
            None
        }
    }
}

fn resolve_rpc_endpoint(config_sync: &ConfigSync) -> Result<(u16, String, bool), String> {
    let preferred_port = config_sync
        .get("rpc-listen-port")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_RPC_PORT);

    let port = pick_port(preferred_port).map_err(|err| err.to_string())?;
    if let Some(existing) = config_sync.get("rpc-secret").filter(|s| !s.is_empty()) {
        // Already configured in `aria2.conf`: omit `--rpc-secret=` CLI arg to avoid process-list leak.
        Ok((port, existing.to_string(), false))
    } else {
        let ephemeral = generate_secret().map_err(|err| err.to_string())?;
        Ok((port, ephemeral, true))
    }
}

impl ControllerState {
    pub(super) async fn shutdown_backend(&mut self) {
        self.bg_jobs.abort_all();
        self.watcher.take();
        if let Some(mut b) = self.backend.take() {
            let report = b.process.shutdown(&mut b.rpc).await;
            crate::logging::info(&format!(
                "aria2c shutdown finished: outcome={:?}, exit_code={:?}",
                report.outcome, report.exit_code
            ));
        }
    }

    pub(super) async fn handle_restart_backend(
        &mut self,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        let start_mode = self.stop_existing_for_restart(sink).await;
        if let Err(err) = self.config_sync.on_file_changed() {
            crate::logging::warn(&format!(
                "failed to refresh aria2.conf before restart: {err}"
            ));
        }
        if let Err(err) = self
            .config_sync
            .ensure_session_file_ready(&self.paths.session)
        {
            crate::logging::warn(&format!("session check before restart failed: {err}"));
        }
        sink.emit(UiEvent::Settings(self.config_sync.ui_settings().values));

        self.backend = start_backend(&self.exe_dir, &self.config_sync, start_mode, sink).await;
        if self.backend.is_some() {
            self.tracker.restart_required.clear();
            self.tracker.pending_hot.clear();
            self.tracker.backend_pending = false;
            sink.emit(UiEvent::Sync(self.tracker.current_state(&self.config_sync)));
            self.poll_and_reschedule(poll_sleep, sink).await;
        } else {
            sink.emit(UiEvent::Sync(self.tracker.current_state(&self.config_sync)));
        }
    }

    pub(super) async fn restart_backend_process(
        &mut self,
        poll_sleep: Pin<&mut Sleep>,
        sink: &impl UiSink,
    ) {
        let start_mode = self.stop_existing_for_restart(sink).await;
        self.backend = start_backend(&self.exe_dir, &self.config_sync, start_mode, sink).await;
        self.poll_and_reschedule(poll_sleep, sink).await;
    }

    async fn stop_existing_for_restart(&mut self, sink: &impl UiSink) -> StartMode {
        self.bg_jobs.abort_all();
        if let Some(mut b) = self.backend.take() {
            sink.emit(UiEvent::Backend(BackendState::Restarting));
            let report = b.process.shutdown(&mut b.rpc).await;
            crate::logging::info(&format!(
                "aria2c stopped for restart: outcome={:?}, exit_code={:?}",
                report.outcome, report.exit_code
            ));
            StartMode::RestartAlreadyAnnounced
        } else {
            StartMode::Restart
        }
    }

    pub(super) async fn handle_unexpected_exit(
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

    pub(super) async fn handle_switch_conf_path(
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
}
