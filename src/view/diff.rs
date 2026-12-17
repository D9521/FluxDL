//! Minimal diff planner for keyed task list updates (`VecModel::set_row_data` vs rebuild).

use crate::app::event::TaskView;

/// Strategy for synchronizing a task list model from `old` to `new`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffPlan {
    /// Length or GID ordering changed; replace the full vector.
    Rebuild,
    /// Same GID sequence; only update the listed row indices in place.
    Patch(Vec<usize>),
}

/// Computes whether the list can be patched in place or must be rebuilt.
pub fn plan(old: &[TaskView], new: &[TaskView]) -> DiffPlan {
    if old.len() != new.len() {
        return DiffPlan::Rebuild;
    }

    let mut changed = Vec::new();
    for (idx, (prev, next)) in old.iter().zip(new.iter()).enumerate() {
        if prev.gid != next.gid {
            return DiffPlan::Rebuild;
        }
        if prev != next {
            changed.push(idx);
        }
    }

    DiffPlan::Patch(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::event::{TaskKind, TaskState};

    fn sample(gid: &str, progress: f32) -> TaskView {
        TaskView {
            gid: gid.to_string(),
            name: format!("file-{gid}.bin"),
            state: TaskState::Active,
            progress,
            percent: format!("{:.1}%", progress * 100.0),
            completed: "1 MB".to_string(),
            total: "10 MB".to_string(),
            speed: "1 MB/s".to_string(),
            eta: "0:09".to_string(),
            kind: TaskKind::Http,
            path: "D:\\dl\\file.bin".to_string(),
            dir: "D:\\dl".to_string(),
            error_code: String::new(),
            error_message: String::new(),
            primary_uri: "https://example.com/file.bin".to_string(),
            completed_bytes: (10_000_000.0 * progress) as u64,
            total_bytes: 10_000_000,
            speed_bytes: 1_000_000,
        }
    }

    #[test]
    fn unchanged_list_produces_empty_patch() {
        let a = vec![sample("1", 0.1), sample("2", 0.5)];
        let b = a.clone();
        assert_eq!(plan(&a, &b), DiffPlan::Patch(vec![]));
    }

    #[test]
    fn modified_rows_only_patch_dirty_indices() {
        let a = vec![sample("1", 0.1), sample("2", 0.5), sample("3", 0.9)];
        let mut b = a.clone();
        b[1].progress = 0.6;
        assert_eq!(plan(&a, &b), DiffPlan::Patch(vec![1]));
    }

    #[test]
    fn length_or_order_change_triggers_rebuild() {
        let a = vec![sample("1", 0.1), sample("2", 0.5)];
        let swapped = vec![sample("2", 0.5), sample("1", 0.1)];
        let shorter = vec![sample("1", 0.1)];
        assert_eq!(plan(&a, &swapped), DiffPlan::Rebuild);
        assert_eq!(plan(&a, &shorter), DiffPlan::Rebuild);
    }
}
