//! Pure task filtering, status counting, and sorting logic independent of Slint.

use std::cmp::Ordering;

use crate::app::event::{TaskState, TaskView};

/// Status filter pill selection on the Downloads page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskStatusFilter {
    #[default]
    All,
    /// Active and queued/waiting tasks.
    Active,
    Paused,
    Error,
}

impl TaskStatusFilter {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Active,
            2 => Self::Paused,
            3 => Self::Error,
            _ => Self::All,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::All => 0,
            Self::Active => 1,
            Self::Paused => 2,
            Self::Error => 3,
        }
    }
}

/// Sort order for the Downloads task list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskSortBy {
    #[default]
    Default,
    Progress,
    Speed,
    Size,
    Name,
}

impl TaskSortBy {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Progress,
            2 => Self::Speed,
            3 => Self::Size,
            4 => Self::Name,
            _ => Self::Default,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::Progress => 1,
            Self::Speed => 2,
            Self::Size => 3,
            Self::Name => 4,
        }
    }
}

/// Counts per status bucket across all non-completed tasks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadStatusCounts {
    pub all: usize,
    pub active: usize,
    pub paused: usize,
    pub error: usize,
}

/// Counts tasks in each Downloads status bucket.
pub fn count_download_statuses(tasks: &[TaskView]) -> DownloadStatusCounts {
    let mut counts = DownloadStatusCounts {
        all: tasks.len(),
        ..DownloadStatusCounts::default()
    };
    for task in tasks {
        match task.state {
            TaskState::Active | TaskState::Waiting => counts.active += 1,
            TaskState::Paused => counts.paused += 1,
            TaskState::Error => counts.error += 1,
            TaskState::Complete => {}
        }
    }
    counts
}

/// Filters tasks by case-insensitive name substring.
pub fn filter_by_query(tasks: &[TaskView], query: &str) -> Vec<TaskView> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return tasks.to_vec();
    }
    tasks
        .iter()
        .filter(|t| t.name.to_lowercase().contains(&q))
        .cloned()
        .collect()
}

/// Filters and sorts the Downloads list by search query, status pill, and sort key.
pub fn filter_and_sort_downloads(
    tasks: &[TaskView],
    query: &str,
    status_filter: TaskStatusFilter,
    sort_by: TaskSortBy,
) -> Vec<TaskView> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<TaskView> = tasks
        .iter()
        .filter(|t| matches_status(t.state, status_filter))
        .filter(|t| q.is_empty() || t.name.to_lowercase().contains(&q))
        .cloned()
        .collect();

    match sort_by {
        TaskSortBy::Default => {}
        TaskSortBy::Progress => {
            out.sort_by(|a, b| {
                b.progress
                    .total_cmp(&a.progress)
                    .then_with(|| cmp_name_asc(a, b))
            });
        }
        TaskSortBy::Speed => {
            out.sort_by(|a, b| {
                b.speed_bytes
                    .cmp(&a.speed_bytes)
                    .then_with(|| b.progress.total_cmp(&a.progress))
                    .then_with(|| cmp_name_asc(a, b))
            });
        }
        TaskSortBy::Size => {
            out.sort_by(|a, b| {
                b.total_bytes
                    .cmp(&a.total_bytes)
                    .then_with(|| cmp_name_asc(a, b))
            });
        }
        TaskSortBy::Name => {
            out.sort_by(cmp_name_asc);
        }
    }

    out
}

fn matches_status(state: TaskState, filter: TaskStatusFilter) -> bool {
    match filter {
        TaskStatusFilter::All => true,
        TaskStatusFilter::Active => matches!(state, TaskState::Active | TaskState::Waiting),
        TaskStatusFilter::Paused => state == TaskState::Paused,
        TaskStatusFilter::Error => state == TaskState::Error,
    }
}

fn cmp_name_asc(a: &TaskView, b: &TaskView) -> Ordering {
    a.name
        .to_lowercase()
        .cmp(&b.name.to_lowercase())
        .then_with(|| a.gid.cmp(&b.gid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::event::TaskKind;

    fn make_task(
        gid: &str,
        name: &str,
        state: TaskState,
        progress: f32,
        speed_bytes: u64,
        total_bytes: u64,
    ) -> TaskView {
        TaskView {
            gid: gid.into(),
            name: name.into(),
            state,
            progress,
            percent: String::new(),
            completed: String::new(),
            total: String::new(),
            speed: String::new(),
            eta: String::new(),
            kind: TaskKind::Http,
            path: String::new(),
            dir: String::new(),
            error_code: String::new(),
            error_message: String::new(),
            primary_uri: String::new(),
            completed_bytes: (total_bytes as f64 * f64::from(progress)) as u64,
            total_bytes,
            speed_bytes,
        }
    }

    #[test]
    fn status_counts_and_filtering_work_correctly() {
        let tasks = vec![
            make_task("1", "ubuntu.iso", TaskState::Active, 0.5, 10_000, 1_000),
            make_task("2", "arch.iso", TaskState::Waiting, 0.0, 0, 500),
            make_task("3", "fedora.iso", TaskState::Paused, 0.8, 0, 2_000),
            make_task("4", "broken.zip", TaskState::Error, 0.1, 0, 100),
        ];

        let counts = count_download_statuses(&tasks);
        assert_eq!(
            counts,
            DownloadStatusCounts {
                all: 4,
                active: 2,
                paused: 1,
                error: 1,
            }
        );

        let active =
            filter_and_sort_downloads(&tasks, "", TaskStatusFilter::Active, TaskSortBy::Default);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].gid, "1");
        assert_eq!(active[1].gid, "2");

        let paused_iso = filter_and_sort_downloads(
            &tasks,
            "FEDORA",
            TaskStatusFilter::Paused,
            TaskSortBy::Default,
        );
        assert_eq!(paused_iso.len(), 1);
        assert_eq!(paused_iso[0].gid, "3");

        let failed =
            filter_and_sort_downloads(&tasks, "", TaskStatusFilter::Error, TaskSortBy::Default);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].gid, "4");
    }

    #[test]
    fn sorting_orders_by_progress_speed_size_and_name() {
        let tasks = vec![
            make_task("1", "charlie.bin", TaskState::Active, 0.25, 5_000, 3_000),
            make_task("2", "Alpha.bin", TaskState::Paused, 0.90, 0, 1_000),
            make_task("3", "bravo.bin", TaskState::Active, 0.60, 20_000, 9_000),
        ];

        let by_progress =
            filter_and_sort_downloads(&tasks, "", TaskStatusFilter::All, TaskSortBy::Progress);
        assert_eq!(
            by_progress
                .iter()
                .map(|t| t.gid.as_str())
                .collect::<Vec<_>>(),
            vec!["2", "3", "1"]
        );

        let by_speed =
            filter_and_sort_downloads(&tasks, "", TaskStatusFilter::All, TaskSortBy::Speed);
        assert_eq!(
            by_speed.iter().map(|t| t.gid.as_str()).collect::<Vec<_>>(),
            vec!["3", "1", "2"]
        );

        let by_size =
            filter_and_sort_downloads(&tasks, "", TaskStatusFilter::All, TaskSortBy::Size);
        assert_eq!(
            by_size.iter().map(|t| t.gid.as_str()).collect::<Vec<_>>(),
            vec!["3", "1", "2"]
        );

        let by_name =
            filter_and_sort_downloads(&tasks, "", TaskStatusFilter::All, TaskSortBy::Name);
        assert_eq!(
            by_name.iter().map(|t| t.gid.as_str()).collect::<Vec<_>>(),
            vec!["2", "3", "1"]
        );
    }
}
