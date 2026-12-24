//! Multi-select, keyboard list navigation, and batch task operation callbacks.

use std::sync::{Arc, Mutex};

use fluxdl::app::command::Command;
use fluxdl::app::event::{TaskState, TaskView};
use fluxdl::platform;
use slint::{ComponentHandle, SharedString};
use tokio::sync::mpsc::UnboundedSender;

use crate::bridge_sync::{clamp_usize_i32, to_slint_row};
use crate::ui_gen::{MainWindow, NavPage, NoticeKind};

use super::{SharedUiState, lock_unpoisoned, send_cmd, sync_selection_flags_on_ui};

pub(super) fn wire_selection_callbacks(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    wire_click_and_select_all(window, shared);
    wire_clear_and_move_selection(window, shared);
    wire_toggle_selected_pause(window, cmd_tx, shared);
    wire_activate_selected(window, shared);
    wire_request_delete_selected(window, shared);
    wire_batch_commands(window, cmd_tx, shared);
}

fn wire_click_and_select_all(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_select_task(move |gid, ctrl, shift| {
            let Some(win) = weak.upgrade() else {
                return;
            };
            let is_comp = win.get_current_page() == NavPage::Completed;
            {
                let mut guard = lock_unpoisoned(&state);
                let gids = visible_gids(&guard, is_comp);
                apply_click_selection(&mut guard, &gids, gid.as_str(), ctrl, shift);
            }
            sync_selection_flags_on_ui(&win, &state);
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_select_all_tasks(move || {
            let Some(win) = weak.upgrade() else {
                return;
            };
            let is_comp = win.get_current_page() == NavPage::Completed;
            {
                let mut guard = lock_unpoisoned(&state);
                let gids = visible_gids(&guard, is_comp);
                guard.selected_gids = gids.iter().cloned().collect();
                guard.selection_anchor_gid = gids.first().cloned();
            }
            sync_selection_flags_on_ui(&win, &state);
        });
    }
}

fn wire_clear_and_move_selection(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_clear_selection(move || {
            let Some(win) = weak.upgrade() else {
                return;
            };
            {
                let mut guard = lock_unpoisoned(&state);
                guard.selected_gids.clear();
                guard.selection_anchor_gid = None;
            }
            sync_selection_flags_on_ui(&win, &state);
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_move_selection(move |delta| {
            let Some(win) = weak.upgrade() else {
                return;
            };
            let is_comp = win.get_current_page() == NavPage::Completed;
            {
                let mut guard = lock_unpoisoned(&state);
                let gids = visible_gids(&guard, is_comp);
                move_selection_by(&mut guard, &gids, delta);
            }
            sync_selection_flags_on_ui(&win, &state);
        });
    }
}

fn wire_toggle_selected_pause(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    let tx = cmd_tx.clone();
    let state = Arc::clone(shared);
    window.on_toggle_selected_pause(move || {
        let (pause_gids, resume_gids) = {
            let guard = lock_unpoisoned(&state);
            let mut to_pause = Vec::new();
            let mut to_resume = Vec::new();
            for task in &guard.shown_downloading {
                if !guard.selected_gids.contains(&task.gid) {
                    continue;
                }
                match task.state {
                    TaskState::Active | TaskState::Waiting => to_pause.push(task.gid.clone()),
                    TaskState::Paused => to_resume.push(task.gid.clone()),
                    TaskState::Error | TaskState::Complete => {}
                }
            }
            (to_pause, to_resume)
        };
        if !pause_gids.is_empty() {
            send_cmd(&tx, Command::BatchPause(pause_gids));
        } else if !resume_gids.is_empty() {
            send_cmd(&tx, Command::BatchResume(resume_gids));
        }
    });
}

fn wire_activate_selected(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    let weak = window.as_weak();
    let state = Arc::clone(shared);
    window.on_activate_selected_task(move || {
        let Some(win) = weak.upgrade() else {
            return;
        };
        let is_comp = win.get_current_page() == NavPage::Completed;
        let selected = {
            let guard = lock_unpoisoned(&state);
            visible_list(&guard, is_comp)
                .iter()
                .find(|t| guard.selected_gids.contains(&t.gid))
                .cloned()
        };
        let Some(task) = selected else {
            return;
        };
        if is_comp {
            open_completed_task_path(&win, &task.path);
        } else {
            win.invoke_open_task_detail(to_slint_row(&task, true));
        }
    });
}

fn open_completed_task_path(win: &MainWindow, path: &str) {
    if path.is_empty() {
        return;
    }
    if let Err(err) = platform::open_path(std::path::Path::new(path)) {
        if err.kind() == std::io::ErrorKind::NotFound {
            win.invoke_show_toast(NoticeKind::FileNotFound, SharedString::new(), 0);
        } else {
            win.invoke_show_toast(
                NoticeKind::ActionFailed,
                SharedString::from(err.to_string()),
                0,
            );
        }
    }
}

fn wire_request_delete_selected(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    let weak = window.as_weak();
    let state = Arc::clone(shared);
    window.on_request_delete_selected(move || {
        let Some(win) = weak.upgrade() else {
            return;
        };
        let is_comp = win.get_current_page() == NavPage::Completed;
        let (first, count, default_del) = {
            let guard = lock_unpoisoned(&state);
            let selected: Vec<&TaskView> = visible_list(&guard, is_comp)
                .iter()
                .filter(|t| guard.selected_gids.contains(&t.gid))
                .collect();
            (
                selected.first().map(|t| (t.gid.clone(), t.name.clone())),
                selected.len(),
                guard.prefs.default_delete_files,
            )
        };
        let Some((gid, name)) = first else {
            return;
        };
        win.set_delete_target_gid(SharedString::from(gid));
        win.set_delete_target_name(SharedString::from(name));
        win.set_delete_batch_count(clamp_usize_i32(count));
        win.set_delete_dialog_delete_files(default_del);
        win.set_delete_dialog_open(true);
    });
}

fn wire_batch_commands(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(shared);
        window.on_batch_resume_selected(move || {
            let gids = collect_selected_gids(&state, false);
            if !gids.is_empty() {
                send_cmd(&tx, Command::BatchResume(gids));
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(shared);
        window.on_batch_pause_selected(move || {
            let gids = collect_selected_gids(&state, false);
            if !gids.is_empty() {
                send_cmd(&tx, Command::BatchPause(gids));
            }
        });
    }
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        let state = Arc::clone(shared);
        window.on_batch_remove_selected(move |delete_files| {
            let Some(win) = weak.upgrade() else {
                return;
            };
            let is_comp = win.get_current_page() == NavPage::Completed;
            let gids = collect_selected_gids(&state, is_comp);
            if gids.is_empty() {
                return;
            }
            {
                let mut guard = lock_unpoisoned(&state);
                guard.selected_gids.clear();
                guard.selection_anchor_gid = None;
            }
            sync_selection_flags_on_ui(&win, &state);
            send_cmd(&tx, Command::BatchRemove { gids, delete_files });
        });
    }
}

fn visible_gids(state: &SharedUiState, is_completed: bool) -> Vec<String> {
    visible_list(state, is_completed)
        .iter()
        .map(|t| t.gid.clone())
        .collect()
}

fn visible_list(state: &SharedUiState, is_completed: bool) -> &[TaskView] {
    if is_completed {
        &state.shown_completed
    } else {
        &state.shown_downloading
    }
}

fn collect_selected_gids(shared: &Mutex<SharedUiState>, is_completed: bool) -> Vec<String> {
    let guard = lock_unpoisoned(shared);
    visible_list(&guard, is_completed)
        .iter()
        .filter(|t| guard.selected_gids.contains(&t.gid))
        .map(|t| t.gid.clone())
        .collect()
}

fn apply_click_selection(
    state: &mut SharedUiState,
    visible_gids: &[String],
    clicked_gid: &str,
    ctrl: bool,
    shift: bool,
) {
    if shift
        && let Some(anchor) = state.selection_anchor_gid.as_deref()
        && let (Some(a), Some(b)) = (
            visible_gids.iter().position(|g| g == anchor),
            visible_gids.iter().position(|g| g == clicked_gid),
        )
    {
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        if !ctrl {
            state.selected_gids.clear();
        }
        for gid in &visible_gids[start..=end] {
            state.selected_gids.insert(gid.clone());
        }
        return;
    }

    if ctrl {
        if !state.selected_gids.remove(clicked_gid) {
            state.selected_gids.insert(clicked_gid.to_string());
        }
        state.selection_anchor_gid = Some(clicked_gid.to_string());
    } else {
        state.selected_gids.clear();
        state.selected_gids.insert(clicked_gid.to_string());
        state.selection_anchor_gid = Some(clicked_gid.to_string());
    }
}

fn move_selection_by(state: &mut SharedUiState, visible_gids: &[String], delta: i32) {
    if visible_gids.is_empty() {
        return;
    }
    let current_idx = state
        .selection_anchor_gid
        .as_deref()
        .and_then(|anchor| visible_gids.iter().position(|g| g == anchor));
    let next_idx = match current_idx {
        None => {
            if delta < 0 {
                visible_gids.len() - 1
            } else {
                0
            }
        }
        Some(idx) if delta < 0 => idx.saturating_sub(1),
        Some(idx) => (idx + 1).min(visible_gids.len() - 1),
    };
    if let Some(target) = visible_gids.get(next_idx) {
        state.selected_gids.clear();
        state.selected_gids.insert(target.clone());
        state.selection_anchor_gid = Some(target.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxdl::app::prefs::UiPrefs;
    use std::path::PathBuf;

    fn test_state() -> SharedUiState {
        SharedUiState::new(UiPrefs::default(), PathBuf::from("aria2.conf"), None)
    }

    #[test]
    fn click_and_keyboard_selection_handle_single_ctrl_shift_and_arrows() {
        let mut state = test_state();
        let gids: Vec<String> = ["g1", "g2", "g3", "g4"]
            .into_iter()
            .map(str::to_string)
            .collect();

        apply_click_selection(&mut state, &gids, "g2", false, false);
        assert_eq!(state.selected_gids.len(), 1);
        assert!(state.selected_gids.contains("g2"));

        // Shift-click selects contiguous range g2..=g4.
        apply_click_selection(&mut state, &gids, "g4", false, true);
        assert_eq!(state.selected_gids.len(), 3);
        assert!(state.selected_gids.contains("g3"));
        assert!(state.selected_gids.contains("g4"));

        // Ctrl-click toggles individual row off.
        apply_click_selection(&mut state, &gids, "g3", true, false);
        assert!(!state.selected_gids.contains("g3"));
        assert_eq!(state.selected_gids.len(), 2);

        // Down arrow moves single selection from anchor g3 -> g4.
        move_selection_by(&mut state, &gids, 1);
        assert_eq!(state.selected_gids.len(), 1);
        assert!(state.selected_gids.contains("g4"));

        // Up arrow moves g4 -> g3.
        move_selection_by(&mut state, &gids, -1);
        assert!(state.selected_gids.contains("g3"));
    }
}
