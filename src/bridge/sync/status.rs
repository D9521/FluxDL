//! Backend, config-sync, auto-update banner, and toast status synchronization for Slint.

use fluxdl::app::event::{
    BackendState, ConfErrorKind as AppConfErrorKind, Notice, SyncState,
    UpdateStatus as AppUpdateStatus,
};
use slint::SharedString;

use crate::ui_gen::{
    BackendStatus, ConfErrorKind, MainWindow, NoticeKind, SyncStatus, UpdateStatus,
};

use super::{BannerPolicy, clamp_usize_i32, first_line_summary};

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

fn map_conf_error_kind(kind: AppConfErrorKind) -> ConfErrorKind {
    match kind {
        AppConfErrorKind::MissingEquals => ConfErrorKind::MissingEquals,
        AppConfErrorKind::EmptyKey => ConfErrorKind::EmptyKey,
        AppConfErrorKind::IndentedComment => ConfErrorKind::IndentedComment,
        AppConfErrorKind::BadValue => ConfErrorKind::BadValue,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
