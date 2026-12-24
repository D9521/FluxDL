//! `UiSink` implementation forwarding background controller `UiEvent`s onto the Slint UI thread.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fluxdl::app::command::Command;
use fluxdl::app::event::{
    BackendState, GlobalView, Notice, SyncState, TaskDetailView, TaskView, UiEvent, UiSink,
    UpdateStatus as AppUpdateStatus,
};
use fluxdl::app::prefs::{AfterAllDone, Lang, UpdateMode};
use fluxdl::platform;
use fluxdl::view::filter::count_download_statuses;
use slint::{Model, SharedString, Timer, VecModel, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::bridge_sync::{
    BannerPolicy, apply_backend_to_window, apply_launch_payload, apply_notice_toast,
    apply_settings_to_window, apply_sync_to_window, apply_update_status_to_window,
    first_line_summary, to_slint_detail, to_slint_file_row,
};
use crate::taskbar::{self, compute_taskbar_progress};
use crate::tray::SystemTray;
use crate::ui_gen::{MainWindow, NoticeKind, TaskFileRowData};

use super::{
    ListSyncScope, SharedUiState, apply_snapshot_counters, dispatch_to_ui, lock_unpoisoned,
    send_cmd, sync_task_lists_on_ui, update_tray_tooltip,
};

/// Event sink forwarding [`UiEvent`] safely onto the Slint UI event loop via a replaceable `Weak`.
pub struct SlintUiSink {
    weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
    shared: Arc<Mutex<SharedUiState>>,
    tray: Arc<Mutex<Option<SystemTray>>>,
    cmd_tx: UnboundedSender<Command>,
    on_restart_for_update: Arc<dyn Fn() + Send + Sync>,
    shutdown_complete: Arc<AtomicBool>,
}

impl SlintUiSink {
    pub fn new(
        weak_slot: Arc<Mutex<Option<Weak<MainWindow>>>>,
        shared: Arc<Mutex<SharedUiState>>,
        tray: Arc<Mutex<Option<SystemTray>>>,
        cmd_tx: UnboundedSender<Command>,
        on_restart_for_update: Arc<dyn Fn() + Send + Sync>,
        shutdown_complete: Arc<AtomicBool>,
    ) -> Self {
        Self {
            weak_slot,
            shared,
            tray,
            cmd_tx,
            on_restart_for_update,
            shutdown_complete,
        }
    }

    fn current_weak(&self) -> Option<Weak<MainWindow>> {
        lock_unpoisoned(&self.weak_slot).clone()
    }

    fn handle_snapshot(
        &self,
        stat: GlobalView,
        downloading: Vec<TaskView>,
        completed: Vec<TaskView>,
    ) {
        let counts = count_download_statuses(&downloading);
        let total_comp = completed.len();
        let taskbar_state = compute_taskbar_progress(&downloading);

        let lang = {
            let mut guard = lock_unpoisoned(&self.shared);
            guard.last_stat = stat.clone();
            guard.raw_downloading = downloading;
            guard.raw_completed = completed;
            guard.prefs.language
        };

        update_tray_tooltip(&self.tray, lang, &stat);

        let Some(weak) = self.current_weak() else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        dispatch_to_ui(move || {
            let Some(win) = weak.upgrade() else {
                return;
            };
            apply_snapshot_counters(&win, &stat, counts, total_comp);
            sync_task_lists_on_ui(&win, &shared, ListSyncScope::All);
            taskbar::update_ui_thread(taskbar_state);
        });
    }

    fn handle_task_detail(&self, detail: TaskDetailView) {
        let Some(weak) = self.current_weak() else {
            return;
        };
        dispatch_to_ui(move || {
            let Some(win) = weak.upgrade() else {
                return;
            };
            if !win.get_task_detail_open() || win.get_task_detail_data().gid.as_str() != detail.gid
            {
                return;
            }
            win.set_task_detail_data(to_slint_detail(&detail));
            if !win.get_task_detail_selection_dirty()
                && let Some(vec_model) = win
                    .get_task_detail_files()
                    .as_any()
                    .downcast_ref::<VecModel<TaskFileRowData>>()
            {
                let rows: Vec<TaskFileRowData> =
                    detail.files.iter().map(to_slint_file_row).collect();
                patch_detail_file_model(vec_model, rows);
            }
        });
    }

    fn handle_backend_state(&self, state: BackendState) {
        let is_connected = matches!(state, BackendState::Connected { .. });
        let weak = self.current_weak();

        let startup_update_cmd = {
            let mut guard = lock_unpoisoned(&self.shared);
            guard.last_backend = state.clone();
            if is_connected && !guard.startup_update_checked {
                guard.startup_update_checked = true;
                startup_update_command(guard.prefs.update_mode)
            } else {
                None
            }
        };

        if let Some(cmd) = startup_update_cmd {
            send_cmd(&self.cmd_tx, cmd);
        }

        let Some(weak) = weak else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        dispatch_to_ui(move || {
            let Some(win) = weak.upgrade() else {
                return;
            };
            apply_backend_to_window(&win, &state, BannerPolicy::Reset);
            // Consume `pending_launch_payload` ONLY after `weak.upgrade()` succeeds on the UI thread
            // so startup/tray launches can never drop a queued CLI URL or `.torrent` payload.
            if is_connected {
                let pending = lock_unpoisoned(&shared).pending_launch_payload.take();
                if let Some(payload) = pending {
                    apply_launch_payload(&win, &payload);
                }
            }
        });
    }

    fn handle_settings(&self, values: BTreeMap<&'static str, String>) {
        let weak = self.current_weak();
        let prev = std::mem::replace(
            &mut lock_unpoisoned(&self.shared).last_settings,
            values.clone(),
        );
        let prev_opt = (!prev.is_empty()).then_some(prev);
        if let Some(weak) = weak {
            dispatch_to_ui(move || {
                if let Some(win) = weak.upgrade() {
                    apply_settings_to_window(&win, &values, prev_opt.as_ref());
                }
            });
        }
    }

    fn handle_conf_path_changed(&self, path: PathBuf, is_custom: bool) {
        let weak = self.current_weak();
        if let Some(weak) = weak {
            {
                let mut guard = lock_unpoisoned(&self.shared);
                guard.active_conf_path.clone_from(&path);
                guard.conf_is_custom = is_custom;
            }
            dispatch_to_ui(move || {
                if let Some(win) = weak.upgrade() {
                    win.set_conf_path(SharedString::from(path.to_string_lossy().as_ref()));
                    win.set_conf_is_custom(is_custom);
                }
            });
        } else {
            let mut guard = lock_unpoisoned(&self.shared);
            guard.active_conf_path = path;
            guard.conf_is_custom = is_custom;
        }
    }

    fn handle_task_finished(&self, name: &str, succeeded: bool) {
        let (notify_enabled, lang) = {
            let guard = lock_unpoisoned(&self.shared);
            (guard.prefs.notify_on_complete, guard.prefs.language)
        };
        if notify_enabled
            && let Ok(tray_guard) = self.tray.lock()
            && let Some(tray) = tray_guard.as_ref()
        {
            let title = match (lang, succeeded) {
                (Lang::ZhTw, true) => "下載完成",
                (Lang::ZhTw, false) => "下載失敗",
                (Lang::En, true) => "Download Complete",
                (Lang::En, false) => "Download Failed",
            };
            tray.notify(title, name, !succeeded);
        }
    }

    fn handle_all_tasks_completed(&self) {
        let (action, lang) = {
            let guard = lock_unpoisoned(&self.shared);
            (guard.prefs.after_all_done, guard.prefs.language)
        };
        match action {
            AfterAllDone::None => {}
            AfterAllDone::Sleep => self.trigger_sleep(),
            AfterAllDone::Shutdown => self.trigger_scheduled_shutdown(lang),
        }
    }

    fn trigger_sleep(&self) {
        let weak = self.current_weak();
        dispatch_to_ui(move || {
            if let Some(win) = weak.as_ref().and_then(Weak::upgrade) {
                win.invoke_show_toast(NoticeKind::SleepTriggered, SharedString::new(), 0);
            }
            // Delay briefly so the toast paints before entering OS sleep.
            Timer::single_shot(Duration::from_millis(250), move || {
                if let Err(err) = platform::suspend_system()
                    && let Some(win) = weak.and_then(|w| w.upgrade())
                {
                    win.invoke_show_toast(
                        NoticeKind::ActionFailed,
                        SharedString::from(first_line_summary(&err.to_string())),
                        0,
                    );
                }
            });
        });
    }

    fn trigger_scheduled_shutdown(&self, lang: Lang) {
        if let Err(err) = platform::schedule_shutdown(60) {
            let detail = first_line_summary(&err.to_string());
            if let Some(weak) = self.current_weak() {
                dispatch_to_ui(move || {
                    if let Some(win) = weak.upgrade() {
                        win.invoke_show_toast(
                            NoticeKind::ActionFailed,
                            SharedString::from(detail),
                            0,
                        );
                    }
                });
            }
            return;
        }

        lock_unpoisoned(&self.shared).shutdown_pending = true;
        if let Ok(tray_guard) = self.tray.lock()
            && let Some(tray) = tray_guard.as_ref()
        {
            let (title, body) = match lang {
                Lang::ZhTw => ("所有下載已完成", "系統將於 60 秒後關機，可於設定中取消"),
                Lang::En => (
                    "All Downloads Finished",
                    "System will shut down in 60s (cancel in Settings)",
                ),
            };
            tray.notify(title, body, false);
        }
        if let Some(weak) = self.current_weak() {
            dispatch_to_ui(move || {
                if let Some(win) = weak.upgrade() {
                    win.set_shutdown_pending(true);
                    win.invoke_show_toast(NoticeKind::ShutdownScheduled, SharedString::new(), 0);
                }
            });
        }
    }

    fn handle_sync(&self, state: SyncState) {
        let weak = self.current_weak();
        if let Some(weak) = weak {
            lock_unpoisoned(&self.shared).last_sync = state.clone();
            dispatch_to_ui(move || {
                if let Some(win) = weak.upgrade() {
                    apply_sync_to_window(&win, &state, BannerPolicy::Reset);
                }
            });
        } else {
            lock_unpoisoned(&self.shared).last_sync = state;
        }
    }

    fn handle_update_state(&self, status: AppUpdateStatus) {
        let weak = self.current_weak();
        if let Some(weak) = weak {
            lock_unpoisoned(&self.shared).last_update = status.clone();
            dispatch_to_ui(move || {
                if let Some(win) = weak.upgrade() {
                    apply_update_status_to_window(&win, &status, BannerPolicy::Reset);
                }
            });
        } else {
            lock_unpoisoned(&self.shared).last_update = status;
        }
    }

    fn handle_notice(&self, notice: Notice) {
        let Some(weak) = self.current_weak() else {
            return;
        };
        dispatch_to_ui(move || {
            if let Some(win) = weak.upgrade() {
                apply_notice_toast(&win, notice);
            }
        });
    }
}

fn startup_update_command(mode: UpdateMode) -> Option<Command> {
    match mode {
        UpdateMode::Off => None,
        UpdateMode::Notify => Some(Command::CheckForUpdates {
            manual: false,
            auto_install: false,
        }),
        UpdateMode::Auto => Some(Command::CheckForUpdates {
            manual: false,
            auto_install: true,
        }),
    }
}

impl UiSink for SlintUiSink {
    fn emit(&self, ev: UiEvent) {
        match ev {
            UiEvent::Snapshot {
                stat,
                downloading,
                completed,
            } => self.handle_snapshot(stat, downloading, completed),
            UiEvent::TrayStat(stat) => {
                let lang = {
                    let mut guard = lock_unpoisoned(&self.shared);
                    guard.last_stat = stat.clone();
                    guard.prefs.language
                };
                update_tray_tooltip(&self.tray, lang, &stat);
            }
            UiEvent::TaskDetail(detail) => self.handle_task_detail(*detail),
            UiEvent::TaskDetailFailed { gid } => {
                if let Some(weak) = self.current_weak() {
                    dispatch_to_ui(move || {
                        if let Some(win) = weak.upgrade()
                            && win.get_task_detail_open()
                            && win.get_task_detail_data().gid.as_str() == gid
                        {
                            win.set_task_detail_open(false);
                        }
                    });
                }
            }
            UiEvent::TrackersUpdating(active) => {
                lock_unpoisoned(&self.shared).updating_trackers = active;
                if let Some(weak) = self.current_weak() {
                    dispatch_to_ui(move || {
                        if let Some(win) = weak.upgrade() {
                            win.set_updating_trackers(active);
                        }
                    });
                }
            }
            UiEvent::UpdateState(status) => self.handle_update_state(status),
            UiEvent::RestartForUpdate => (self.on_restart_for_update)(),
            UiEvent::Backend(state) => self.handle_backend_state(state),
            UiEvent::Settings(values) => self.handle_settings(values),
            UiEvent::ConfPathChanged { path, is_custom } => {
                self.handle_conf_path_changed(path, is_custom);
            }
            UiEvent::TaskFinished { name, succeeded } => {
                self.handle_task_finished(&name, succeeded);
            }
            UiEvent::AllTasksCompleted => self.handle_all_tasks_completed(),
            UiEvent::Sync(state) => self.handle_sync(state),
            UiEvent::Notice(notice) => self.handle_notice(notice),
            UiEvent::ShutdownComplete => {
                self.shutdown_complete.store(true, Ordering::Release);
                dispatch_to_ui(|| {
                    if let Err(err) = slint::quit_event_loop() {
                        fluxdl::logging::warn(&format!("slint::quit_event_loop failed: {err}"));
                    }
                });
            }
        }
    }
}

fn patch_detail_file_model(model: &VecModel<TaskFileRowData>, rows: Vec<TaskFileRowData>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (idx, next) in rows.into_iter().enumerate() {
        if model.row_data(idx).as_ref() != Some(&next) {
            model.set_row_data(idx, next);
        }
    }
}
