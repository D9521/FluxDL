//! Polling snapshot projection, completion tracking, and `DownloadStatus` -> `TaskView` mapping.

use std::collections::HashSet;
use std::path::Path;
use std::sync::PoisonError;
use std::time::Duration;

use crate::platform::normalize_native_path;
use crate::rpc_client::types::{DownloadStatus, Snapshot, TaskStatus};
use crate::view::format::{format_bytes, format_speed, format_speed_or_zero};

use super::super::detail::{
    classify_task_kind, collapse_error_message, format_progress_percent, format_task_eta,
    map_task_state, resolve_primary_path, resolve_primary_uri,
};
use super::super::event::{GlobalView, TaskState, TaskView, UiEvent, UiSink};
use super::super::temp_fetch::InternalGidSet;
use super::{RunningBackend, next_poll_interval_for_visibility};

#[derive(Default)]
pub(super) struct CompletionTracker {
    initialized: bool,
    in_flight: HashSet<String>,
}

impl CompletionTracker {
    pub(super) fn observe(
        &mut self,
        snapshot: &Snapshot,
        internal_gids: &HashSet<String>,
        sink: &impl UiSink,
    ) {
        let next_in_flight: HashSet<String> = snapshot
            .active
            .iter()
            .chain(snapshot.waiting.iter())
            .filter(|t| {
                !internal_gids.contains(&t.gid)
                    && matches!(
                        t.status,
                        TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Paused
                    )
            })
            .map(|t| t.gid.clone())
            .collect();

        if !self.initialized {
            self.initialized = true;
            self.in_flight = next_in_flight;
            return;
        }

        let mut completed_any = false;
        for t in &snapshot.stopped {
            if internal_gids.contains(&t.gid) || !self.in_flight.contains(&t.gid) {
                continue;
            }
            match t.status {
                TaskStatus::Complete => {
                    completed_any = true;
                    sink.emit(UiEvent::TaskFinished {
                        name: t.display_name(),
                        succeeded: true,
                    });
                }
                TaskStatus::Error => sink.emit(UiEvent::TaskFinished {
                    name: t.display_name(),
                    succeeded: false,
                }),
                TaskStatus::Active
                | TaskStatus::Waiting
                | TaskStatus::Paused
                | TaskStatus::Removed => {}
            }
        }
        if completed_any && next_in_flight.is_empty() {
            sink.emit(UiEvent::AllTasksCompleted);
        }

        self.in_flight = next_in_flight;
    }
}

#[derive(Default)]
pub(super) struct SnapshotCache {
    last_visible: Option<(GlobalView, Vec<TaskView>, Vec<TaskView>)>,
}

impl SnapshotCache {
    pub(super) fn clear(&mut self) {
        self.last_visible = None;
    }

    fn emit_if_changed(
        &mut self,
        stat: GlobalView,
        downloading: Vec<TaskView>,
        completed: Vec<TaskView>,
        sink: &impl UiSink,
    ) {
        if let Some((prev_stat, prev_dl, prev_comp)) = &self.last_visible
            && prev_stat == &stat
            && prev_dl == &downloading
            && prev_comp == &completed
        {
            return;
        }
        self.last_visible = Some((stat.clone(), downloading.clone(), completed.clone()));
        sink.emit(UiEvent::Snapshot {
            stat,
            downloading,
            completed,
        });
    }
}

pub(super) async fn poll_once(
    backend: &mut RunningBackend,
    completions: &mut CompletionTracker,
    internal_gids: &InternalGidSet,
    ui_visible: bool,
    last_tray_stat: &mut Option<GlobalView>,
    snapshot_cache: &mut SnapshotCache,
    sink: &impl UiSink,
) -> Duration {
    let snapshot = match backend.rpc.poll_snapshot().await {
        Ok(snap) => snap,
        Err(err) => {
            backend.consecutive_failures = backend.consecutive_failures.saturating_add(1);
            crate::logging::warn(&format!(
                "aria2 poll_snapshot failed (count={}): {err}",
                backend.consecutive_failures
            ));
            return next_poll_interval_for_visibility(0, ui_visible);
        }
    };

    backend.consecutive_failures = 0;
    let hidden_gids: HashSet<String> = internal_gids
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    completions.observe(&snapshot, &hidden_gids, sink);
    let interval = next_poll_interval_for_visibility(snapshot.global_stat.num_active, ui_visible);
    let stat = GlobalView {
        down_speed: format_speed_or_zero(snapshot.global_stat.download_speed),
        up_speed: format_speed_or_zero(snapshot.global_stat.upload_speed),
        num_active: snapshot.global_stat.num_active,
        num_waiting: snapshot.global_stat.num_waiting,
    };
    if ui_visible {
        *last_tray_stat = Some(stat.clone());
        let (downloading, completed) = build_snapshot_rows(snapshot, &hidden_gids);
        snapshot_cache.emit_if_changed(stat, downloading, completed, sink);
    } else if last_tray_stat.as_ref() != Some(&stat) {
        *last_tray_stat = Some(stat.clone());
        sink.emit(UiEvent::TrayStat(stat));
    }
    interval
}

fn build_snapshot_rows(
    snapshot: Snapshot,
    internal_gids: &HashSet<String>,
) -> (Vec<TaskView>, Vec<TaskView>) {
    let mut active_rows = Vec::new();
    let mut waiting_rows = Vec::new();
    let mut paused_rows = Vec::new();
    let mut error_rows = Vec::new();
    let mut completed = Vec::new();

    let all = snapshot
        .active
        .into_iter()
        .chain(snapshot.waiting)
        .chain(snapshot.stopped);

    for task in all {
        if internal_gids.contains(&task.gid) {
            continue;
        }
        match task.status {
            TaskStatus::Active => active_rows.push(to_task_view(task)),
            TaskStatus::Waiting => waiting_rows.push(to_task_view(task)),
            TaskStatus::Paused => paused_rows.push(to_task_view(task)),
            TaskStatus::Error => error_rows.push(to_task_view(task)),
            TaskStatus::Complete => completed.push(to_task_view(task)),
            TaskStatus::Removed => {}
        }
    }

    // Show the most recently completed downloads first.
    completed.reverse();

    let mut downloading = Vec::with_capacity(
        active_rows.len() + waiting_rows.len() + paused_rows.len() + error_rows.len(),
    );
    downloading.extend(active_rows);
    downloading.extend(waiting_rows);
    downloading.extend(paused_rows);
    downloading.extend(error_rows);

    (downloading, completed)
}

pub(super) fn to_task_view(task: DownloadStatus) -> TaskView {
    let name = task.display_name();
    let progress = task.progress();
    let state = map_task_state(task.status).unwrap_or(TaskState::Complete);
    let kind = classify_task_kind(&task);
    let percent = format_progress_percent(task.total_length, progress);
    let total = if task.total_length > 0 {
        format_bytes(task.total_length)
    } else {
        String::new()
    };
    let eta = format_task_eta(&task);

    let dir = normalize_native_path(Path::new(&task.dir))
        .to_string_lossy()
        .into_owned();
    let path = resolve_primary_path(&dir, &task.files);
    let primary_uri = resolve_primary_uri(&task.files, task.info_hash.as_deref());
    let error_message = collapse_error_message(task.error_message.as_deref());

    TaskView {
        gid: task.gid,
        name,
        state,
        progress,
        percent,
        completed: format_bytes(task.completed_length),
        total,
        speed: format_speed(task.download_speed),
        eta,
        kind,
        path,
        dir,
        error_code: task.error_code.unwrap_or_default(),
        error_message,
        primary_uri,
        completed_bytes: task.completed_length,
        total_bytes: task.total_length,
        speed_bytes: task.download_speed,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::rpc_client::types::{FileEntry, GlobalStat, UriEntry};

    #[derive(Clone, Default)]
    struct VecSink(Arc<Mutex<Vec<UiEvent>>>);

    impl UiSink for VecSink {
        fn emit(&self, ev: UiEvent) {
            self.0.lock().unwrap().push(ev);
        }
    }

    fn stub_task(gid: &str, name: &str, status: TaskStatus) -> DownloadStatus {
        DownloadStatus {
            gid: gid.into(),
            status,
            total_length: 1024,
            completed_length: if status == TaskStatus::Complete {
                1024
            } else {
                0
            },
            upload_length: 0,
            download_speed: 0,
            upload_speed: 0,
            connections: 0,
            error_code: None,
            error_message: None,
            dir: "D:/Downloads".into(),
            files: vec![FileEntry {
                index: 1,
                path: format!("D:/Downloads/{name}"),
                length: 1024,
                completed_length: 0,
                selected: true,
                uris: vec![UriEntry {
                    uri: format!("https://example.com/{name}"),
                    status: "used".into(),
                }],
            }],
            bittorrent: None,
            info_hash: None,
            num_seeders: None,
            seeder: None,
        }
    }

    #[test]
    fn to_task_view_preserves_error_message_and_normalizes_paths() {
        let mut status = stub_task("abc123", "folder/archive.zip", TaskStatus::Error);
        status.error_code = Some("22".into());
        status.error_message =
            Some("  The response status is not successful. status=403 \n".into());
        status.dir = "D:/Downloads/".into();
        status.files[0].path = "D:\\Downloads/folder/archive.zip".into();

        let view = to_task_view(status);
        assert_eq!(view.state, TaskState::Error);
        assert_eq!(view.error_code, "22");
        assert_eq!(
            view.error_message,
            "The response status is not successful. status=403"
        );
        #[cfg(windows)]
        {
            assert_eq!(view.dir, r"D:\Downloads");
            assert_eq!(view.path, r"D:\Downloads\folder\archive.zip");
        }
    }

    #[test]
    fn completion_tracker_emits_finished_all_done_and_ignores_internal_gids() {
        let sink = VecSink::default();
        let mut tracker = CompletionTracker::default();
        let internal: HashSet<String> = ["int1".to_string()].into_iter().collect();

        // First observation seeds in_flight without emitting events for already-stopped tasks.
        let initial = Snapshot {
            global_stat: GlobalStat::default(),
            active: vec![
                stub_task("u1", "alpha.zip", TaskStatus::Active),
                stub_task("int1", "trackers.txt", TaskStatus::Active),
            ],
            waiting: vec![stub_task("u2", "beta.zip", TaskStatus::Waiting)],
            stopped: vec![stub_task("old", "old.zip", TaskStatus::Complete)],
        };
        tracker.observe(&initial, &internal, &sink);
        assert!(sink.0.lock().unwrap().is_empty());

        // Internal GID finishes + u2 errors out; u1 still active -> no AllTasksCompleted yet.
        let step2 = Snapshot {
            global_stat: GlobalStat::default(),
            active: vec![stub_task("u1", "alpha.zip", TaskStatus::Active)],
            waiting: vec![],
            stopped: vec![
                stub_task("int1", "trackers.txt", TaskStatus::Complete),
                stub_task("u2", "beta.zip", TaskStatus::Error),
            ],
        };
        tracker.observe(&step2, &internal, &sink);
        {
            let events = sink.0.lock().unwrap();
            assert_eq!(
                *events,
                vec![UiEvent::TaskFinished {
                    name: "beta.zip".into(),
                    succeeded: false,
                }]
            );
        }
        sink.0.lock().unwrap().clear();

        // u1 completes -> queue is now empty -> TaskFinished(true) + AllTasksCompleted.
        let step3 = Snapshot {
            global_stat: GlobalStat::default(),
            active: vec![],
            waiting: vec![],
            stopped: vec![
                stub_task("u1", "alpha.zip", TaskStatus::Complete),
                stub_task("u2", "beta.zip", TaskStatus::Error),
            ],
        };
        tracker.observe(&step3, &internal, &sink);
        assert_eq!(
            *sink.0.lock().unwrap(),
            vec![
                UiEvent::TaskFinished {
                    name: "alpha.zip".into(),
                    succeeded: true,
                },
                UiEvent::AllTasksCompleted,
            ]
        );
    }
}
