//! Commands sent from the UI thread to the background controller actor.

use std::path::PathBuf;

use super::prefs::UiPrefs;
pub use super::task_options::TaskOptions;

/// Bounded capacity for UI-to-controller command delivery.
pub const COMMAND_CHANNEL_CAPACITY: usize = 256;

/// Asynchronous command issued by the UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    AddUris {
        uris: Vec<String>,
        dir: Option<String>,
        options: TaskOptions,
    },
    AddTorrent {
        path: PathBuf,
        dir: Option<String>,
        options: TaskOptions,
    },
    Pause(String),
    Resume(String),
    /// Retries a failed task by re-submitting its original URI(s) and directory.
    Retry(String),
    /// Retries all failed tasks in the stopped list.
    RetryAllFailed,
    /// Removes all failed download results without deleting local files.
    ClearFailed,
    /// Moves a waiting/paused task to the front of the download queue (`POS_SET`, 0).
    PrioritizeTask(String),
    /// On-demand detail lookup (`tellStatus` + `getFiles`) for the Task Detail dialog.
    FetchTaskDetail(String),
    /// Applies selective file download (`select-file`) for a multi-file task.
    SelectTaskFiles {
        gid: String,
        selected_indices: Vec<u64>,
    },
    Remove {
        gid: String,
        delete_files: bool,
    },
    /// Clears all completed download records from aria2 without deleting local files.
    ClearCompleted,
    /// Pauses multiple selected tasks in a single batch.
    BatchPause(Vec<String>),
    /// Resumes multiple selected tasks in a single batch.
    BatchResume(Vec<String>),
    /// Removes multiple selected tasks (optionally deleting local files).
    BatchRemove {
        gids: Vec<String>,
        delete_files: bool,
    },
    PauseAll,
    ResumeAll,
    /// Applies a single whitelisted setting change (`None` comments out / unsets the key).
    ApplySetting {
        key: String,
        value: Option<String>,
    },
    /// Applies `max-overall-download-limit` from the quick throttle popup and emits
    /// [`super::event::Notice::SpeedLimitChanged`] only after persistence succeeds.
    QuickSetDownLimit(String),
    /// Applies `max-overall-upload-limit` from the quick throttle popup and emits
    /// [`super::event::Notice::UploadSpeedLimitChanged`] only after persistence succeeds.
    QuickSetUpLimit(String),
    /// Generates a fresh 24-character random RPC secret and persists it to `aria2.conf`.
    GenerateRpcSecret,
    /// One-click browser RPC wizard: enables CORS and ensures a fixed 24-char secret.
    EnableBrowserIntegration,
    /// Downloads public `BitTorrent` trackers via managed `aria2c` and updates `bt-tracker`.
    UpdatePublicTrackers,
    /// Checks GitHub Releases (`D9521/FluxDL`) for a newer version.
    CheckForUpdates {
        manual: bool,
        auto_install: bool,
    },
    /// Downloads (if not already staged) and applies the latest GitHub Release update.
    InstallUpdate,
    /// Force-reloads `aria2.conf` from disk regardless of cached content.
    ReloadConfig,
    /// Switches to a custom `aria2.conf` path (`None` resets to the default data directory path).
    SwitchConfPath(Option<PathBuf>),
    /// Gracefully stops and restarts the managed `aria2c` backend.
    RestartBackend,
    /// Persists UI-only preferences (`ui.ini`).
    SavePrefs(UiPrefs),
    /// Informs the controller whether a GUI window is currently visible so background polling
    /// can skip UI snapshot allocations and lengthen idle intervals while in the tray.
    SetUiVisible(bool),
    /// Triggers an immediate poll refresh.
    RefreshNow,
    /// Gracefully shuts down the backend and emits [`super::event::UiEvent::ShutdownComplete`].
    Shutdown,
}
