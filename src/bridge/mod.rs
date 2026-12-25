//! Bridge between the background controller (`UiEvent` / `Command`), system tray, taskbar, and Slint `MainWindow`.

mod callbacks;
mod selection;
mod sink;
pub mod sync;

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use fluxdl::app::command::Command;
use fluxdl::app::event::{
    BackendState, GlobalView, SyncState, TaskView, UpdateStatus as AppUpdateStatus,
};
use fluxdl::app::prefs::{Lang, UiPrefs};
use fluxdl::platform;
use fluxdl::view::diff::{DiffPlan, plan};
use fluxdl::view::filter::{
    CompletedSortBy, DownloadStatusCounts, TaskSortBy, TaskStatusFilter, count_download_statuses,
    filter_and_sort_completed, filter_and_sort_downloads,
};
use slint::{Model, SharedString, VecModel};
use tokio::sync::mpsc::Sender;
use tokio::sync::mpsc::error::TrySendError;

use crate::ui_gen::{MainWindow, NavPage};
use crate::win_shell::single_instance::LaunchPayload;
use crate::win_shell::tray::{SystemTray, format_tray_tooltip};

use sync::{
    BannerPolicy, ModelUpdate, apply_backend_to_window, apply_launch_payload, apply_model_update,
    apply_settings_to_window, apply_sync_to_window, apply_update_status_to_window, clamp_u64_i32,
    clamp_usize_i32,
};

pub use callbacks::wire_window;
pub use sink::SlintUiSink;

/// Active top-level navigation page persisted across hide-to-tray teardowns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivePage {
    #[default]
    Downloads,
    Completed,
    Settings,
}

impl ActivePage {
    pub fn from_nav(page: NavPage) -> Self {
        match page {
            NavPage::Downloads => Self::Downloads,
            NavPage::Completed => Self::Completed,
            NavPage::Settings => Self::Settings,
        }
    }

    pub fn to_nav(self) -> NavPage {
        match self {
            Self::Downloads => NavPage::Downloads,
            Self::Completed => NavPage::Completed,
            Self::Settings => NavPage::Settings,
        }
    }
}

/// Shared runtime UI state synchronized between callbacks, event sink, and tray actions.
#[expect(
    clippy::struct_excessive_bools,
    reason = "holds independent runtime UI flags synchronized across callbacks and event sink"
)]
pub struct SharedUiState {
    pub prefs: UiPrefs,
    pub active_conf_path: PathBuf,
    pub conf_is_custom: bool,
    pub download_search_query: String,
    pub completed_search_query: String,
    pub status_filter: TaskStatusFilter,
    pub sort_by: TaskSortBy,
    pub completed_sort_by: CompletedSortBy,
    pub settings_search_query: String,
    pub current_page: ActivePage,
    pub last_seen_clipboard: Option<String>,
    pub raw_downloading: Vec<TaskView>,
    pub raw_completed: Vec<TaskView>,
    pub shown_downloading: Vec<TaskView>,
    pub shown_completed: Vec<TaskView>,
    pub selected_gids: HashSet<String>,
    pub selection_anchor_gid: Option<String>,
    pub last_stat: GlobalView,
    pub last_backend: BackendState,
    pub last_settings: BTreeMap<&'static str, String>,
    pub last_sync: SyncState,
    pub last_update: AppUpdateStatus,
    pub startup_update_checked: bool,
    pub updating_trackers: bool,
    pub shutdown_pending: bool,
    pub system_dark: Option<bool>,
    pub pending_launch_payload: Option<LaunchPayload>,
}

impl SharedUiState {
    pub fn new(
        initial_prefs: UiPrefs,
        initial_conf: PathBuf,
        initial_payload: Option<LaunchPayload>,
    ) -> Self {
        let conf_is_custom = initial_prefs.conf_path.is_some();
        let initial_clip = if initial_prefs.watch_clipboard {
            platform::read_clipboard_text()
        } else {
            None
        };
        Self {
            prefs: initial_prefs,
            active_conf_path: initial_conf,
            conf_is_custom,
            download_search_query: String::new(),
            completed_search_query: String::new(),
            status_filter: TaskStatusFilter::All,
            sort_by: TaskSortBy::Default,
            completed_sort_by: CompletedSortBy::Default,
            settings_search_query: String::new(),
            current_page: ActivePage::Downloads,
            last_seen_clipboard: initial_clip,
            raw_downloading: Vec::new(),
            raw_completed: Vec::new(),
            shown_downloading: Vec::new(),
            shown_completed: Vec::new(),
            selected_gids: HashSet::new(),
            selection_anchor_gid: None,
            last_stat: GlobalView::default(),
            last_backend: BackendState::Starting,
            last_settings: BTreeMap::new(),
            last_sync: SyncState::Synced,
            last_update: AppUpdateStatus::Idle,
            startup_update_checked: false,
            updating_trackers: false,
            shutdown_pending: false,
            system_dark: None,
            pending_launch_payload: initial_payload,
        }
    }
}

/// Acquires a mutex, recovering the inner value if a previous holder panicked.
pub fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends a command to the background controller, logging if the bounded queue saturates.
pub fn send_cmd(tx: &Sender<Command>, cmd: Command) {
    match tx.try_send(cmd) {
        Ok(()) | Err(TrySendError::Closed(_)) => {
            // Closed only during clean application shutdown.
        }
        Err(TrySendError::Full(dropped)) => {
            fluxdl::logging::warn(&format!(
                "controller command queue full; dropped {dropped:?}"
            ));
        }
    }
}

/// Dispatches a UI-thread closure onto the Slint event loop.
pub fn dispatch_to_ui(f: impl FnOnce() + Send + 'static) {
    if let Err(err) = slint::invoke_from_event_loop(f) {
        // Expected only after the Slint event loop has already exited.
        fluxdl::logging::warn(&format!("slint::invoke_from_event_loop skipped: {err}"));
    }
}

/// Frees cached UI task snapshots while the window is torn down in the system tray.
pub fn release_hidden_ui_caches(shared: &Mutex<SharedUiState>) {
    let mut guard = lock_unpoisoned(shared);
    guard.raw_downloading = Vec::new();
    guard.raw_completed = Vec::new();
    guard.shown_downloading = Vec::new();
    guard.shown_completed = Vec::new();
    guard.selected_gids = HashSet::new();
    guard.selection_anchor_gid = None;
    if !guard.prefs.watch_clipboard {
        guard.last_seen_clipboard = None;
    }
}

/// Releases rebuildable raw task snapshots while the window is minimized to the taskbar.
pub fn release_minimized_ui_caches(shared: &Mutex<SharedUiState>) {
    let mut guard = lock_unpoisoned(shared);
    guard.raw_downloading = Vec::new();
    guard.raw_completed = Vec::new();
    if !guard.prefs.watch_clipboard {
        guard.last_seen_clipboard = None;
    }
}

/// Pre-fills `NewTaskDialog` with URLs and/or a `.torrent` path and opens it.
pub fn apply_launch_payload_to_window(win: &MainWindow, payload: &LaunchPayload) {
    apply_launch_payload(win, payload);
}

/// Switches bundled Slint translations at runtime.
pub fn apply_bundled_language(lang: Lang) {
    let code = match lang {
        Lang::ZhTw => "zh_TW",
        Lang::En => "",
    };
    if let Err(err) = slint::select_bundled_translation(code) {
        fluxdl::logging::warn(&format!(
            "failed to select bundled translation {code:?}: {err}"
        ));
    }
}

pub(crate) fn update_tray_tooltip(tray: &Mutex<Option<SystemTray>>, lang: Lang, stat: &GlobalView) {
    if let Ok(guard) = tray.lock()
        && let Some(tr) = guard.as_ref()
    {
        let tip = format_tray_tooltip(lang, &stat.down_speed, stat.num_active);
        tr.set_tooltip(&tip);
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ListSyncScope {
    DownloadingOnly,
    CompletedOnly,
    All,
}

/// Synchronizes `VecModel`s strictly on the UI thread in lockstep with `shown_*` caches,
/// eliminating out-of-order snapshot vs. filter/sort desynchronization.
pub(crate) fn sync_task_lists_on_ui(
    win: &MainWindow,
    shared: &Mutex<SharedUiState>,
    scope: ListSyncScope,
) {
    let mut guard = lock_unpoisoned(shared);
    let state = &mut *guard;

    let next_dl = matches!(scope, ListSyncScope::DownloadingOnly | ListSyncScope::All).then(|| {
        filter_and_sort_downloads(
            &state.raw_downloading,
            &state.download_search_query,
            state.status_filter,
            state.sort_by,
        )
    });
    let next_comp = matches!(scope, ListSyncScope::CompletedOnly | ListSyncScope::All).then(|| {
        filter_and_sort_completed(
            &state.raw_completed,
            &state.completed_search_query,
            state.completed_sort_by,
        )
    });

    // Prune stale selections for tasks that disappeared from both visible lists.
    let visible_dl_ids: HashSet<&str> = next_dl
        .as_deref()
        .unwrap_or(&state.shown_downloading)
        .iter()
        .map(|t| t.gid.as_str())
        .collect();
    let visible_comp_ids: HashSet<&str> = next_comp
        .as_deref()
        .unwrap_or(&state.shown_completed)
        .iter()
        .map(|t| t.gid.as_str())
        .collect();
    state.selected_gids.retain(|gid| {
        visible_dl_ids.contains(gid.as_str()) || visible_comp_ids.contains(gid.as_str())
    });
    if state
        .selection_anchor_gid
        .as_deref()
        .is_some_and(|a| !visible_dl_ids.contains(a) && !visible_comp_ids.contains(a))
    {
        state.selection_anchor_gid = None;
    }

    let selected = state.selected_gids.clone();
    if let Some(dl) = next_dl {
        apply_diff_and_commit(
            &win.get_downloading_tasks(),
            &mut state.shown_downloading,
            dl,
            &selected,
        );
    }

    if let Some(comp) = next_comp {
        apply_diff_and_commit(
            &win.get_completed_tasks(),
            &mut state.shown_completed,
            comp,
            &selected,
        );
    }

    let sel_count = count_active_page_selection(win.get_current_page(), state);
    if win.get_selected_count() != sel_count {
        win.set_selected_count(sel_count);
    }
}

/// Updates only the `selected` flag on rows whose selection state changed (O(N) without rebuilding).
pub(crate) fn sync_selection_flags_on_ui(win: &MainWindow, shared: &Mutex<SharedUiState>) {
    let (selected, sel_count) = {
        let guard = lock_unpoisoned(shared);
        (
            guard.selected_gids.clone(),
            count_active_page_selection(win.get_current_page(), &guard),
        )
    };
    patch_model_selection(&win.get_downloading_tasks(), &selected);
    patch_model_selection(&win.get_completed_tasks(), &selected);
    if win.get_selected_count() != sel_count {
        win.set_selected_count(sel_count);
    }
}

fn count_active_page_selection(page: NavPage, guard: &SharedUiState) -> i32 {
    let list = match page {
        NavPage::Downloads => &guard.shown_downloading,
        NavPage::Completed => &guard.shown_completed,
        NavPage::Settings => return 0,
    };
    let count = list
        .iter()
        .filter(|t| guard.selected_gids.contains(&t.gid))
        .count();
    clamp_usize_i32(count)
}

fn patch_model_selection(
    model: &slint::ModelRc<crate::ui_gen::TaskRowData>,
    selected_gids: &HashSet<String>,
) {
    let Some(vec_model) = model
        .as_any()
        .downcast_ref::<VecModel<crate::ui_gen::TaskRowData>>()
    else {
        return;
    };
    for idx in 0..vec_model.row_count() {
        if let Some(mut row) = vec_model.row_data(idx) {
            let want = selected_gids.contains(row.gid.as_str());
            if row.selected != want {
                row.selected = want;
                vec_model.set_row_data(idx, row);
            }
        }
    }
}

fn apply_diff_and_commit(
    model: &slint::ModelRc<crate::ui_gen::TaskRowData>,
    shown: &mut Vec<TaskView>,
    next: Vec<TaskView>,
    selected_gids: &HashSet<String>,
) {
    match plan(shown, &next) {
        DiffPlan::Rebuild => apply_model_update(model, ModelUpdate::Rebuild(&next), selected_gids),
        DiffPlan::Patch(indices) => {
            if !indices.is_empty() {
                let patches: Vec<(usize, &TaskView)> = indices
                    .into_iter()
                    .filter_map(|i| next.get(i).map(|v| (i, v)))
                    .collect();
                apply_model_update(model, ModelUpdate::Patch(patches), selected_gids);
            }
        }
    }
    patch_model_selection(model, selected_gids);
    *shown = next;
}

struct HydrationSnapshot {
    stat: GlobalView,
    backend: BackendState,
    settings: BTreeMap<&'static str, String>,
    sync: SyncState,
    update_state: AppUpdateStatus,
    conf_path: PathBuf,
    conf_is_custom: bool,
    download_search_query: String,
    completed_search_query: String,
    status_filter: TaskStatusFilter,
    sort_by: TaskSortBy,
    completed_sort_by: CompletedSortBy,
    current_page: ActivePage,
    shutdown_pending: bool,
    updating_trackers: bool,
    counts: DownloadStatusCounts,
    total_comp: usize,
    pending_payload: Option<LaunchPayload>,
}

/// Hydrates a newly created or re-shown `MainWindow` with the latest backend, settings, sync, and task state.
pub fn hydrate_window_from_state(win: &MainWindow, shared: &Mutex<SharedUiState>) {
    let snap = {
        let mut g = lock_unpoisoned(shared);
        let counts = count_download_statuses(&g.raw_downloading);
        let total_comp = g.raw_completed.len();
        let pending_payload = if matches!(g.last_backend, BackendState::Connected { .. }) {
            g.pending_launch_payload.take()
        } else {
            None
        };
        // Reset `shown_*` so `sync_task_lists_on_ui` populates fresh models cleanly.
        g.shown_downloading.clear();
        g.shown_completed.clear();
        HydrationSnapshot {
            stat: g.last_stat.clone(),
            backend: g.last_backend.clone(),
            settings: g.last_settings.clone(),
            sync: g.last_sync.clone(),
            update_state: g.last_update.clone(),
            conf_path: g.active_conf_path.clone(),
            conf_is_custom: g.conf_is_custom,
            download_search_query: g.download_search_query.clone(),
            completed_search_query: g.completed_search_query.clone(),
            status_filter: g.status_filter,
            sort_by: g.sort_by,
            completed_sort_by: g.completed_sort_by,
            current_page: g.current_page,
            shutdown_pending: g.shutdown_pending,
            updating_trackers: g.updating_trackers,
            counts,
            total_comp,
            pending_payload,
        }
    };

    win.set_current_page(snap.current_page.to_nav());
    win.set_download_search_query(SharedString::from(snap.download_search_query));
    win.set_completed_search_query(SharedString::from(snap.completed_search_query));
    win.set_download_status_filter(snap.status_filter.to_index());
    win.set_download_sort_by(snap.sort_by.to_index());
    win.set_completed_sort_by(snap.completed_sort_by.to_index());
    win.set_conf_path(SharedString::from(
        snap.conf_path.to_string_lossy().as_ref(),
    ));
    win.set_conf_is_custom(snap.conf_is_custom);
    win.set_shutdown_pending(snap.shutdown_pending);
    win.set_updating_trackers(snap.updating_trackers);
    apply_snapshot_counters(win, &snap.stat, snap.counts, snap.total_comp);

    apply_backend_to_window(win, &snap.backend, BannerPolicy::Preserve);
    if !snap.settings.is_empty() {
        apply_settings_to_window(win, &snap.settings, None);
    }
    apply_sync_to_window(win, &snap.sync, BannerPolicy::Preserve);
    apply_update_status_to_window(win, &snap.update_state, BannerPolicy::Preserve);
    sync_task_lists_on_ui(win, shared, ListSyncScope::All);

    if let Some(payload) = snap.pending_payload {
        apply_launch_payload(win, &payload);
    }
}

pub(crate) fn apply_snapshot_counters(
    win: &MainWindow,
    stat: &GlobalView,
    counts: DownloadStatusCounts,
    total_completed: usize,
) {
    if win.get_down_speed().as_str() != stat.down_speed {
        win.set_down_speed(SharedString::from(stat.down_speed.as_str()));
    }
    if win.get_up_speed().as_str() != stat.up_speed {
        win.set_up_speed(SharedString::from(stat.up_speed.as_str()));
    }
    let active = clamp_u64_i32(stat.num_active);
    if win.get_active_count() != active {
        win.set_active_count(active);
    }
    let total_dl = clamp_usize_i32(counts.all);
    if win.get_total_downloading_count() != total_dl {
        win.set_total_downloading_count(total_dl);
    }
    let total_comp = clamp_usize_i32(total_completed);
    if win.get_total_completed_count() != total_comp {
        win.set_total_completed_count(total_comp);
    }
    let c_active = clamp_usize_i32(counts.active);
    if win.get_count_active_downloads() != c_active {
        win.set_count_active_downloads(c_active);
    }
    let c_paused = clamp_usize_i32(counts.paused);
    if win.get_count_paused_downloads() != c_paused {
        win.set_count_paused_downloads(c_paused);
    }
    let c_failed = clamp_usize_i32(counts.error);
    if win.get_count_failed_downloads() != c_failed {
        win.set_count_failed_downloads(c_failed);
    }
}
