//! Non-blocking background tasks (update checks/staging, public tracker downloads) spawned off
//! the main controller actor loop so long network operations never freeze UI commands or shutdown.

use std::fs;
use std::path::Path;

use tokio::sync::mpsc::Sender;
use tokio::task::JoinHandle;

use crate::rpc_client::Aria2Rpc;

use super::super::event::{Notice, UiEvent, UiSink, UpdateStatus};
use super::super::temp_fetch::{
    InternalGidSet, TempDownloadRequest, download_temp_via_aria2, remove_file_best_effort,
};
use super::super::trackers::PUBLIC_TRACKER_SOURCES;
use super::super::updater::{
    ReleaseInfo, StagedUpdate, UpdateRuntime, download_and_stage_release_standalone,
    emit_check_failure, emit_update_error, fetch_latest_release_info, launch_replacement,
    verify_dir_writable,
};

pub(super) enum BgEvent {
    TrackersFetched(Result<String, String>),
    UpdateChecked {
        manual: bool,
        auto_install: bool,
        result: Result<Option<ReleaseInfo>, String>,
    },
    UpdateStaged {
        defer_if_busy: bool,
        result: Result<StagedUpdate, String>,
    },
}

#[derive(Default)]
pub(super) struct BackgroundJobs {
    tracker_task: Option<JoinHandle<()>>,
    update_task: Option<JoinHandle<()>>,
}

impl BackgroundJobs {
    pub(super) fn abort_all(&mut self) {
        if let Some(handle) = self.tracker_task.take() {
            handle.abort();
        }
        if let Some(handle) = self.update_task.take() {
            handle.abort();
        }
    }

    pub(super) fn is_tracker_running(&self) -> bool {
        self.tracker_task.as_ref().is_some_and(|h| !h.is_finished())
    }

    pub(super) fn is_update_running(&self) -> bool {
        self.update_task.as_ref().is_some_and(|h| !h.is_finished())
    }

    pub(super) fn spawn_fetch_trackers(
        &mut self,
        port: u16,
        secret: String,
        internal_gids: InternalGidSet,
        bg_tx: Sender<BgEvent>,
    ) {
        self.tracker_task = Some(tokio::spawn(async move {
            let mut rpc = Aria2Rpc::new(port, Some(secret));
            let res = fetch_public_trackers_raw(&mut rpc, &internal_gids).await;
            let _sent = bg_tx.send(BgEvent::TrackersFetched(res)).await;
        }));
    }

    pub(super) fn spawn_check_updates(
        &mut self,
        port: u16,
        secret: String,
        internal_gids: InternalGidSet,
        manual: bool,
        auto_install: bool,
        bg_tx: Sender<BgEvent>,
    ) {
        self.update_task = Some(tokio::spawn(async move {
            let mut rpc = Aria2Rpc::new(port, Some(secret));
            let result = fetch_latest_release_info(&mut rpc, Some(&internal_gids)).await;
            let _sent = bg_tx
                .send(BgEvent::UpdateChecked {
                    manual,
                    auto_install,
                    result,
                })
                .await;
        }));
    }

    pub(super) fn spawn_stage_update(
        &mut self,
        port: u16,
        secret: String,
        internal_gids: InternalGidSet,
        release: ReleaseInfo,
        defer_if_busy: bool,
        bg_tx: Sender<BgEvent>,
    ) {
        self.update_task = Some(tokio::spawn(async move {
            let mut rpc = Aria2Rpc::new(port, Some(secret));
            let result =
                download_and_stage_release_standalone(&mut rpc, &release, Some(&internal_gids))
                    .await;
            let _sent = bg_tx
                .send(BgEvent::UpdateStaged {
                    defer_if_busy,
                    result,
                })
                .await;
        }));
    }
}

async fn fetch_public_trackers_raw(
    rpc: &mut Aria2Rpc,
    internal_gids: &InternalGidSet,
) -> Result<String, String> {
    let temp_dir = std::env::temp_dir().join("fluxdl-trackers");
    fs::create_dir_all(&temp_dir).map_err(|err| err.to_string())?;

    let temp_name = format!("trackers_{}.txt", std::process::id());
    let temp_file = temp_dir.join(&temp_name);
    let mut last_err = "no public tracker mirror responded".to_string();

    for &url in PUBLIC_TRACKER_SOURCES {
        let req = TempDownloadRequest {
            url,
            dest_dir: &temp_dir,
            out_name: &temp_name,
            headers: &[],
            connections: 1,
            timeout_secs: 15,
            internal_gids: Some(internal_gids),
        };
        if let Err(err) = download_temp_via_aria2(rpc, &req).await {
            last_err = err;
            continue;
        }

        let content = fs::read_to_string(&temp_file);
        remove_file_best_effort(&temp_file);
        match content {
            Ok(text) if !text.trim().is_empty() => return Ok(text),
            Ok(_) => last_err = "downloaded tracker list was empty".to_string(),
            Err(err) => last_err = err.to_string(),
        }
    }

    remove_file_best_effort(&temp_file);
    Err(last_err)
}

/// Borrowed controller context for dispatching background update transitions.
pub(super) struct UpdateContext<'a, S: UiSink> {
    pub runtime: &'a mut UpdateRuntime,
    pub bg_jobs: &'a mut BackgroundJobs,
    pub endpoint: Option<(u16, String)>,
    pub internal_gids: &'a InternalGidSet,
    pub exe_dir: &'a Path,
    pub bg_tx: &'a Sender<BgEvent>,
    pub sink: &'a S,
}

/// Applies the result of a background update check and optionally launches staging.
pub(super) fn on_update_checked<S: UiSink>(
    result: Result<Option<ReleaseInfo>, String>,
    manual: bool,
    auto_install: bool,
    ctx: &mut UpdateContext<'_, S>,
) {
    if ctx.runtime.is_restarting() {
        return;
    }
    match result {
        Ok(None) => {
            ctx.runtime.set_up_to_date();
            ctx.sink.emit(UiEvent::UpdateState(UpdateStatus::UpToDate));
            if manual {
                ctx.sink.emit(UiEvent::Notice(Notice::UpdateUpToDate));
            }
        }
        Ok(Some(release)) => {
            ctx.sink.emit(UiEvent::UpdateState(UpdateStatus::Available {
                version: release.version.clone(),
                asset_name: release.asset_name.clone(),
            }));
            ctx.runtime.set_latest(release.clone());
            if auto_install {
                begin_stage_or_launch(Some(release), true, ctx);
            } else {
                ctx.sink.emit(UiEvent::Notice(Notice::UpdateAvailable {
                    version: release.version,
                }));
            }
        }
        Err(detail) => emit_check_failure(detail, manual, ctx.sink),
    }
}

/// Launches an already-staged update or kicks off background download/staging for `release`.
pub(super) fn begin_stage_or_launch<S: UiSink>(
    release_override: Option<ReleaseInfo>,
    defer_if_busy: bool,
    ctx: &mut UpdateContext<'_, S>,
) {
    if ctx.runtime.is_restarting() || ctx.bg_jobs.is_update_running() {
        return;
    }
    if let Some(staged) = ctx.runtime.ready_staged() {
        launch_replacement(&staged, ctx.runtime, ctx.exe_dir, ctx.sink);
        return;
    }
    let Some((port, secret)) = ctx.endpoint.clone() else {
        emit_update_error("aria2c offline".to_string(), ctx.sink);
        return;
    };
    let Some(release) = release_override.or_else(|| ctx.runtime.latest_release()) else {
        ctx.sink.emit(UiEvent::UpdateState(UpdateStatus::Checking));
        ctx.bg_jobs.spawn_check_updates(
            port,
            secret,
            std::sync::Arc::clone(ctx.internal_gids),
            true,
            true,
            ctx.bg_tx.clone(),
        );
        return;
    };
    if let Err(detail) = verify_dir_writable(ctx.exe_dir) {
        emit_update_error(detail, ctx.sink);
        return;
    }

    ctx.sink
        .emit(UiEvent::UpdateState(UpdateStatus::Downloading {
            version: release.version.clone(),
        }));
    ctx.sink.emit(UiEvent::Notice(Notice::UpdateDownloading {
        version: release.version.clone(),
    }));
    ctx.bg_jobs.spawn_stage_update(
        port,
        secret,
        std::sync::Arc::clone(ctx.internal_gids),
        release,
        defer_if_busy,
        ctx.bg_tx.clone(),
    );
}

/// Completes a background update staging job, deferring restart if downloads are active.
pub(super) fn on_update_staged(
    result: Result<StagedUpdate, String>,
    defer_if_busy: bool,
    num_active: u64,
    runtime: &mut UpdateRuntime,
    exe_dir: &Path,
    sink: &impl UiSink,
) {
    if runtime.is_restarting() {
        return;
    }
    let staged = match result {
        Ok(staged) => staged,
        Err(detail) => {
            emit_update_error(detail, sink);
            return;
        }
    };

    runtime.set_staged(staged.clone());
    if defer_if_busy && num_active > 0 {
        sink.emit(UiEvent::UpdateState(UpdateStatus::ReadyToRestart {
            version: staged.version.clone(),
        }));
        sink.emit(UiEvent::Notice(Notice::UpdateReadyToRestart {
            version: staged.version,
        }));
        return;
    }

    launch_replacement(&staged, runtime, exe_dir, sink);
}
