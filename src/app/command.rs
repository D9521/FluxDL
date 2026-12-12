//! Commands sent from the UI thread to the background controller actor.

use std::path::PathBuf;

use super::prefs::UiPrefs;

/// Asynchronous command issued by the UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    AddUris {
        uris: Vec<String>,
        dir: Option<String>,
    },
    AddTorrent {
        path: PathBuf,
        dir: Option<String>,
    },
    Pause(String),
    Resume(String),
    /// Retries a failed task by re-submitting its original URI(s) and directory.
    Retry(String),
    Remove {
        gid: String,
        delete_files: bool,
    },
    /// Clears all completed download records from aria2 without deleting local files.
    ClearCompleted,
    PauseAll,
    ResumeAll,
    /// Applies a single whitelisted setting change (`None` comments out / unsets the key).
    ApplySetting {
        key: String,
        value: Option<String>,
    },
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
