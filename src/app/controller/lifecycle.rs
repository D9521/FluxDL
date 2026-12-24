//! Backend process startup, readiness probing, watcher setup, and shutdown helpers.

use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::Sleep;

use crate::config_sync::ConfigSync;
use crate::config_sync::watcher::{ConfWatcher, DEFAULT_DEBOUNCE, debounce, watch};
use crate::process_manager::{
    Aria2Process, SpawnConfig, StartError, find_aria2c, generate_secret, pick_port,
};
use crate::rpc_client::Aria2Rpc;

use super::super::command::Command;
use super::super::event::{BackendState, UiEvent, UiSink};
use super::{ControllerState, RunningBackend};

const DEFAULT_RPC_PORT: u16 = 6800;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(super) enum StartMode {
    Initial,
    /// Caller already emitted `BackendState::Restarting` before shutting down the old process.
    RestartAlreadyAnnounced,
    Restart,
}

pub(super) async fn drain_until_shutdown(rx: &mut UnboundedReceiver<Command>, sink: &impl UiSink) {
    while let Some(cmd) = rx.recv().await {
        if matches!(cmd, Command::Shutdown) {
            sink.emit(UiEvent::ShutdownComplete);
            return;
        }
    }
}

pub(super) fn start_watcher(conf: &Path) -> (Option<ConfWatcher>, UnboundedReceiver<()>) {
    let (raw_tx, raw_rx) = mpsc::unbounded_channel();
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
}
