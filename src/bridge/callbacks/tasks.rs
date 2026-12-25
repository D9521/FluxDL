//! Task list filtering, New Task submission, Task Detail / BT file selection, and OS file actions.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use fluxdl::app::command::{Command, TaskOptions};
use fluxdl::platform;
use fluxdl::view::filter::{CompletedSortBy, TaskSortBy, TaskStatusFilter};
use fluxdl::view::settings_search::search_settings;
use slint::{ComponentHandle, Model, SharedString, VecModel};
use tokio::sync::mpsc::UnboundedSender;

use crate::bridge_sync::{path_display_name, set_recent_dirs_model, set_settings_search_results};
use crate::ui_gen::{MainWindow, NewTaskOptionsData, NoticeKind, TaskFileRowData};

use super::super::{
    ListSyncScope, SharedUiState, lock_unpoisoned, send_cmd, sync_task_lists_on_ui,
};
use super::{non_empty_trimmed, show_action_error, spawn_ui_local};

pub(super) fn wire_task_filters(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_download_search_changed(move |query| {
            lock_unpoisoned(&state).download_search_query = query.to_string();
            if let Some(win) = weak.upgrade() {
                sync_task_lists_on_ui(&win, &state, ListSyncScope::DownloadingOnly);
            }
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_completed_search_changed(move |query| {
            lock_unpoisoned(&state).completed_search_query = query.to_string();
            if let Some(win) = weak.upgrade() {
                sync_task_lists_on_ui(&win, &state, ListSyncScope::CompletedOnly);
            }
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_status_filter_changed(move |idx| {
            lock_unpoisoned(&state).status_filter = TaskStatusFilter::from_index(idx);
            if let Some(win) = weak.upgrade() {
                sync_task_lists_on_ui(&win, &state, ListSyncScope::DownloadingOnly);
            }
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_sort_by_changed(move |idx| {
            lock_unpoisoned(&state).sort_by = TaskSortBy::from_index(idx);
            if let Some(win) = weak.upgrade() {
                sync_task_lists_on_ui(&win, &state, ListSyncScope::DownloadingOnly);
            }
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_completed_sort_by_changed(move |idx| {
            lock_unpoisoned(&state).completed_sort_by = CompletedSortBy::from_index(idx);
            if let Some(win) = weak.upgrade() {
                sync_task_lists_on_ui(&win, &state, ListSyncScope::CompletedOnly);
            }
        });
    }
    wire_settings_search_filter(window, shared);
}

fn wire_settings_search_filter(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    let weak = window.as_weak();
    let state = Arc::clone(shared);
    window.on_settings_search_changed(move |query| {
        let lang = {
            let mut guard = lock_unpoisoned(&state);
            guard.settings_search_query = query.to_string();
            guard.prefs.language
        };
        let hits = search_settings(query.as_str(), lang, 8);
        if let Some(win) = weak.upgrade() {
            set_settings_search_results(&win, hits);
        }
    });
}

pub(super) fn wire_new_task_callbacks(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_prepare_new_task(move || {
            if !lock_unpoisoned(&state).prefs.clipboard_prefill {
                return;
            }
            let Some(win) = weak.upgrade() else {
                return;
            };
            if win.get_new_task_uris_text().trim().is_empty()
                && let Some(clip) = platform::read_clipboard_text()
                && let Some(urls) = platform::extract_clipboard_download_urls(&clip)
            {
                win.set_new_task_uris_text(SharedString::from(urls));
            }
        });
    }

    wire_submit_new_task(window, cmd_tx, shared);
    wire_torrent_picker(window);
    wire_dir_pickers(window, cmd_tx);
}

fn wire_submit_new_task(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    let weak = window.as_weak();
    let tx = cmd_tx.clone();
    let state = Arc::clone(shared);
    window.on_submit_new_task(move |uris_text, torrent_path, save_dir, raw_opts| {
        let dir = non_empty_trimmed(save_dir.as_str());
        if let Some(ref d) = dir {
            let maybe_prefs = {
                let mut guard = lock_unpoisoned(&state);
                guard
                    .prefs
                    .record_recent_dir(d)
                    .then(|| guard.prefs.clone())
            };
            if let Some(updated) = maybe_prefs {
                if let Some(win) = weak.upgrade() {
                    set_recent_dirs_model(&win, &updated.recent_dirs);
                }
                send_cmd(&tx, Command::SavePrefs(updated));
            }
        }

        let options = map_new_task_options(&raw_opts);

        let uris: Vec<String> = uris_text
            .as_str()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect();
        if !uris.is_empty() {
            send_cmd(
                &tx,
                Command::AddUris {
                    uris,
                    dir: dir.clone(),
                    options: options.clone(),
                },
            );
        }

        let t_path = torrent_path.as_str().trim();
        if !t_path.is_empty() {
            send_cmd(
                &tx,
                Command::AddTorrent {
                    path: PathBuf::from(t_path),
                    dir,
                    options,
                },
            );
        }
    });
}

fn map_new_task_options(raw_opts: &NewTaskOptionsData) -> TaskOptions {
    TaskOptions {
        out: non_empty_trimmed(raw_opts.out_filename.as_str()),
        user_agent: non_empty_trimmed(raw_opts.user_agent.as_str()),
        referer: non_empty_trimmed(raw_opts.referer.as_str()),
        cookie: non_empty_trimmed(raw_opts.cookie.as_str()),
        custom_headers: non_empty_trimmed(raw_opts.custom_headers.as_str()),
        http_user: non_empty_trimmed(raw_opts.http_user.as_str()),
        http_passwd: non_empty_trimmed(raw_opts.http_passwd.as_str()),
        all_proxy: non_empty_trimmed(raw_opts.proxy.as_str()),
        max_connection_per_server: non_empty_trimmed(raw_opts.max_conn.as_str()),
        split: non_empty_trimmed(raw_opts.split.as_str()),
        min_split_size: non_empty_trimmed(raw_opts.min_split_size.as_str()),
        max_download_limit: non_empty_trimmed(raw_opts.max_download_limit.as_str()),
        checksum: non_empty_trimmed(raw_opts.checksum.as_str()),
        start_paused: raw_opts.start_paused,
        allow_overwrite: raw_opts.allow_overwrite,
    }
}

fn wire_torrent_picker(window: &MainWindow) {
    let weak = window.as_weak();
    window.on_pick_torrent(move || {
        let weak = weak.clone();
        spawn_ui_local(async move {
            let picked = rfd::AsyncFileDialog::new()
                .add_filter("BitTorrent", &["torrent"])
                .pick_file()
                .await;
            if let (Some(handle), Some(win)) = (picked, weak.upgrade()) {
                let path = handle.path();
                win.set_new_task_torrent_path(SharedString::from(path.to_string_lossy().as_ref()));
                win.set_new_task_torrent_name(SharedString::from(path_display_name(path)));
            }
        });
    });
}

fn wire_dir_pickers(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    {
        let weak = window.as_weak();
        window.on_pick_new_task_dir(move || {
            let weak = weak.clone();
            spawn_ui_local(async move {
                let mut dialog = rfd::AsyncFileDialog::new();
                if let Some(win) = weak.upgrade() {
                    let cur = win.get_new_task_save_dir();
                    let fallback = win.get_dl_settings().dir;
                    let start = if cur.is_empty() {
                        fallback.as_str()
                    } else {
                        cur.as_str()
                    };
                    if !start.is_empty() && Path::new(start).is_dir() {
                        dialog = dialog.set_directory(start);
                    }
                }
                if let (Some(handle), Some(win)) = (dialog.pick_folder().await, weak.upgrade()) {
                    win.set_new_task_save_dir(SharedString::from(
                        handle.path().to_string_lossy().as_ref(),
                    ));
                }
            });
        });
    }
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_pick_download_dir(move || {
            let weak = weak.clone();
            let tx = tx.clone();
            spawn_ui_local(async move {
                let mut dialog = rfd::AsyncFileDialog::new();
                if let Some(win) = weak.upgrade() {
                    let cur = win.get_dl_settings().dir;
                    if !cur.is_empty() && Path::new(cur.as_str()).is_dir() {
                        dialog = dialog.set_directory(cur.as_str());
                    }
                }
                if let Some(handle) = dialog.pick_folder().await {
                    send_cmd(
                        &tx,
                        Command::ApplySetting {
                            key: "dir".to_string(),
                            value: Some(handle.path().to_string_lossy().into_owned()),
                        },
                    );
                }
            });
        });
    }
}

pub(super) fn wire_task_actions(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    wire_simple_task_commands(window, cmd_tx);
    wire_task_detail_actions(window, cmd_tx);
}

fn wire_simple_task_commands(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    let tx = cmd_tx.clone();
    window.on_pause_task(move |gid| send_cmd(&tx, Command::Pause(gid.into())));
    let tx = cmd_tx.clone();
    window.on_resume_task(move |gid| send_cmd(&tx, Command::Resume(gid.into())));
    let tx = cmd_tx.clone();
    window.on_retry_task(move |gid| send_cmd(&tx, Command::Retry(gid.into())));
    let tx = cmd_tx.clone();
    window.on_retry_all_failed(move || send_cmd(&tx, Command::RetryAllFailed));
    let tx = cmd_tx.clone();
    window.on_clear_failed(move || send_cmd(&tx, Command::ClearFailed));
    let tx = cmd_tx.clone();
    window.on_prioritize_task(move |gid| send_cmd(&tx, Command::PrioritizeTask(gid.into())));
    let tx = cmd_tx.clone();
    window.on_redownload_task(move |uri, dir| {
        let trimmed = uri.as_str().trim();
        if !trimmed.is_empty() {
            send_cmd(
                &tx,
                Command::AddUris {
                    uris: vec![trimmed.to_string()],
                    dir: non_empty_trimmed(dir.as_str()),
                    options: TaskOptions::default(),
                },
            );
        }
    });
    let tx = cmd_tx.clone();
    window.on_remove_task(move |gid, delete_files| {
        send_cmd(
            &tx,
            Command::Remove {
                gid: gid.into(),
                delete_files,
            },
        );
    });
    let tx = cmd_tx.clone();
    window.on_clear_completed(move || send_cmd(&tx, Command::ClearCompleted));
    let tx = cmd_tx.clone();
    window.on_pause_all(move || send_cmd(&tx, Command::PauseAll));
    let tx = cmd_tx.clone();
    window.on_resume_all(move || send_cmd(&tx, Command::ResumeAll));
}

fn wire_task_detail_actions(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    {
        let tx = cmd_tx.clone();
        let weak = window.as_weak();
        window.on_fetch_task_detail(move |gid| {
            if let Some(win) = weak.upgrade()
                && !win.get_task_detail_selection_dirty()
                && win.get_task_detail_data().gid.as_str() != gid.as_str()
                && let Some(vec_model) = win
                    .get_task_detail_files()
                    .as_any()
                    .downcast_ref::<VecModel<TaskFileRowData>>()
            {
                vec_model.set_vec(Vec::new());
            }
            send_cmd(&tx, Command::FetchTaskDetail(gid.into()));
        });
    }
    wire_file_selection_callbacks(window, cmd_tx);
}

fn wire_file_selection_callbacks(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    {
        let weak = window.as_weak();
        window.on_toggle_file_selection(move |idx| {
            let Ok(i) = usize::try_from(idx) else {
                return;
            };
            let Some(win) = weak.upgrade() else {
                return;
            };
            let model = win.get_task_detail_files();
            let Some(vec_model) = model.as_any().downcast_ref::<VecModel<TaskFileRowData>>() else {
                return;
            };
            if let Some(mut row) = vec_model.row_data(i) {
                row.selected = !row.selected;
                vec_model.set_row_data(i, row);
                win.set_task_detail_selection_dirty(true);
            }
        });
    }
    {
        let weak = window.as_weak();
        window.on_select_all_files(move || {
            mutate_all_detail_files(&weak, |_| true);
        });
    }
    {
        let weak = window.as_weak();
        window.on_deselect_all_files(move || {
            mutate_all_detail_files(&weak, |_| false);
        });
    }
    {
        let weak = window.as_weak();
        window.on_invert_file_selection(move || {
            mutate_all_detail_files(&weak, |prev| !prev);
        });
    }
    wire_apply_file_selection(window, cmd_tx);
}

fn wire_apply_file_selection(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    let weak = window.as_weak();
    let tx = cmd_tx.clone();
    window.on_apply_file_selection(move |gid| {
        let Some(win) = weak.upgrade() else {
            return;
        };
        let model = win.get_task_detail_files();
        let selected: Vec<u64> = (0..model.row_count())
            .filter_map(|i| model.row_data(i))
            .filter(|row| row.selected)
            .filter_map(|row| u64::try_from(row.index).ok().filter(|&n| n > 0))
            .collect();
        if selected.is_empty() {
            win.invoke_show_toast(NoticeKind::FileSelectionEmpty, SharedString::new(), 0);
            return;
        }
        win.set_task_detail_selection_dirty(false);
        send_cmd(
            &tx,
            Command::SelectTaskFiles {
                gid: gid.into(),
                selected_indices: selected,
            },
        );
    });
}

fn mutate_all_detail_files(weak: &slint::Weak<MainWindow>, next_selected: impl Fn(bool) -> bool) {
    let Some(win) = weak.upgrade() else {
        return;
    };
    let model = win.get_task_detail_files();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<TaskFileRowData>>() else {
        return;
    };
    let mut changed = false;
    for i in 0..vec_model.row_count() {
        if let Some(mut row) = vec_model.row_data(i) {
            let next = next_selected(row.selected);
            if row.selected != next {
                row.selected = next;
                vec_model.set_row_data(i, row);
                changed = true;
            }
        }
    }
    if changed {
        win.set_task_detail_selection_dirty(true);
    }
}

pub(super) fn wire_clipboard_and_os_actions(
    window: &MainWindow,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    wire_copy_text(window, shared);
    wire_open_and_reveal(window);
}

fn wire_copy_text(window: &MainWindow, shared: &Arc<Mutex<SharedUiState>>) {
    let weak = window.as_weak();
    let state = Arc::clone(shared);
    window.on_copy_text(move |text| {
        let s = text.as_str().trim();
        if s.is_empty() {
            return;
        }
        if platform::copy_to_clipboard(s) {
            lock_unpoisoned(&state).last_seen_clipboard = Some(s.to_string());
            if let Some(win) = weak.upgrade() {
                win.invoke_show_toast(NoticeKind::Copied, SharedString::new(), 0);
            }
        } else {
            show_action_error(&weak, "failed to copy to clipboard");
        }
    });
}

fn wire_open_and_reveal(window: &MainWindow) {
    {
        let weak = window.as_weak();
        window.on_open_file(move |path| {
            let p = path.as_str().trim();
            if p.is_empty() {
                return;
            }
            let target = Path::new(p);
            if !target.exists() {
                if let Some(win) = weak.upgrade() {
                    win.invoke_show_toast(NoticeKind::FileNotFound, SharedString::new(), 0);
                }
                return;
            }
            if let Err(err) = platform::open_path(target) {
                if err.kind() == std::io::ErrorKind::NotFound {
                    if let Some(win) = weak.upgrade() {
                        win.invoke_show_toast(NoticeKind::FileNotFound, SharedString::new(), 0);
                    }
                } else {
                    show_action_error(&weak, &err.to_string());
                }
            }
        });
    }
    {
        let weak = window.as_weak();
        window.on_reveal_folder(move |path, dir| {
            let p = path.as_str().trim();
            let d = dir.as_str().trim();
            let primary = if p.is_empty() {
                Path::new(d)
            } else {
                Path::new(p)
            };
            let fallback = (!d.is_empty()).then(|| Path::new(d));
            if !primary.as_os_str().is_empty()
                && let Err(err) = platform::reveal_in_folder_with_fallback(primary, fallback)
            {
                show_action_error(&weak, &err.to_string());
            }
        });
    }
}
