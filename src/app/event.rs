//! Structured events emitted from the background controller to the UI layer.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Event sink implemented by the UI bridge (or a mock collector in tests).
pub trait UiSink: Send + 'static {
    fn emit(&self, ev: UiEvent);
}

/// High-level event pushed to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Snapshot {
        stat: GlobalView,
        downloading: Vec<TaskView>,
        completed: Vec<TaskView>,
    },
    Backend(BackendState),
    Settings(BTreeMap<&'static str, String>),
    Sync(SyncState),
    ConfPathChanged {
        path: PathBuf,
        is_custom: bool,
    },
    TaskFinished {
        name: String,
        succeeded: bool,
    },
    /// Emitted when at least one in-flight task finishes cleanly and no active/waiting/paused tasks remain.
    AllTasksCompleted,
    Notice(Notice),
    ShutdownComplete,
}

/// Global throughput and queue counters for the bottom status bar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalView {
    pub down_speed: String,
    pub up_speed: String,
    pub num_active: u64,
    pub num_waiting: u64,
}

/// Task status bucket used for styling and row actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    Active,
    Waiting,
    Paused,
    Error,
    Complete,
}

/// Download protocol/source category used for row icons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Http,
    Bt,
    Magnet,
}

/// Presentation-ready data for a single task row.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskView {
    pub gid: String,
    pub name: String,
    pub state: TaskState,
    pub progress: f32,
    pub percent: String,
    pub completed: String,
    pub total: String,
    pub speed: String,
    pub eta: String,
    pub kind: TaskKind,
    /// Absolute path of the primary file, or the download directory if unavailable.
    pub path: String,
    pub dir: String,
    pub error_code: String,
    /// Detailed error message reported by aria2 when the task fails.
    pub error_message: String,
    /// Original download URI or magnet link for one-click copy / retry.
    pub primary_uri: String,
}

/// Lifecycle state of the managed `aria2c` backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendState {
    Starting,
    Connected { version: String, rpc_port: u16 },
    NotFound,
    StartFailed { detail: String },
    Disconnected,
    Restarting,
}

/// Classification of configuration file errors surfaced to the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfErrorKind {
    MissingEquals,
    EmptyKey,
    IndentedComment,
    BadValue,
}

/// Synchronization badge state between `aria2.conf`, UI settings, and running `aria2c`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncState {
    Synced,
    Saving,
    RestartRequired(Vec<String>),
    ConfError {
        line: usize,
        kind: ConfErrorKind,
        key: String,
    },
    BackendPending,
}

/// Transient toast notice codes (rendered into localized text by Slint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    TaskAdded,
    TaskRetried,
    CompletedCleared,
    Copied,
    AddFailed { detail: String },
    DeleteFilesFailed { count: usize },
    ConfigReloaded,
    ConfPathSwitched,
    InvalidSetting { key: String },
    SleepTriggered,
    ShutdownScheduled,
    ShutdownCancelled,
}
