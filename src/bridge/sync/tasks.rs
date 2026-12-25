//! Task row, detail, and file-list conversions for Slint models.

use std::collections::HashSet;

use fluxdl::app::event::{
    TaskDetailView, TaskFileView, TaskKind as AppTaskKind, TaskState as AppTaskState, TaskView,
};
use slint::{Model, ModelRc, SharedString, VecModel};

use crate::ui_gen::{TaskDetailData, TaskFileRowData, TaskKind, TaskRowData, TaskState};

use super::clamp_u64_i32;

pub enum ModelUpdate<'a> {
    Rebuild(&'a [TaskView]),
    Patch(Vec<(usize, &'a TaskView)>),
}

pub fn apply_model_update(
    model: &ModelRc<TaskRowData>,
    update: ModelUpdate<'_>,
    selected_gids: &HashSet<String>,
) {
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<TaskRowData>>() else {
        return;
    };
    match update {
        ModelUpdate::Rebuild(rows) => {
            let mapped: Vec<TaskRowData> = rows
                .iter()
                .map(|r| to_slint_row(r, selected_gids.contains(&r.gid)))
                .collect();
            vec_model.set_vec(mapped);
        }
        ModelUpdate::Patch(patches) => {
            let count = vec_model.row_count();
            for (idx, row) in patches {
                if idx < count {
                    let selected = selected_gids.contains(&row.gid);
                    vec_model.set_row_data(idx, to_slint_row(row, selected));
                }
            }
        }
    }
}

pub fn to_slint_row(v: &TaskView, selected: bool) -> TaskRowData {
    TaskRowData {
        gid: SharedString::from(v.gid.as_str()),
        name: SharedString::from(v.name.as_str()),
        state: map_task_state(v.state),
        progress: v.progress,
        percent: SharedString::from(v.percent.as_str()),
        completed: SharedString::from(v.completed.as_str()),
        total: SharedString::from(v.total.as_str()),
        speed: SharedString::from(v.speed.as_str()),
        eta: SharedString::from(v.eta.as_str()),
        kind: map_task_kind(v.kind),
        path: SharedString::from(v.path.as_str()),
        dir: SharedString::from(v.dir.as_str()),
        error_code: SharedString::from(v.error_code.as_str()),
        error_message: SharedString::from(v.error_message.as_str()),
        primary_uri: SharedString::from(v.primary_uri.as_str()),
        selected,
    }
}

pub fn to_slint_detail(d: &TaskDetailView) -> TaskDetailData {
    TaskDetailData {
        loaded: true,
        gid: SharedString::from(d.gid.as_str()),
        name: SharedString::from(d.name.as_str()),
        state: map_task_state(d.state),
        kind: map_task_kind(d.kind),
        progress: d.progress,
        percent: SharedString::from(d.percent.as_str()),
        completed: SharedString::from(d.completed.as_str()),
        total: SharedString::from(d.total.as_str()),
        uploaded: SharedString::from(d.uploaded.as_str()),
        down_speed: SharedString::from(d.down_speed.as_str()),
        up_speed: SharedString::from(d.up_speed.as_str()),
        eta: SharedString::from(d.eta.as_str()),
        connections: clamp_u64_i32(d.connections),
        num_seeders: clamp_u64_i32(d.num_seeders.unwrap_or(0)),
        has_seeders: d.num_seeders.is_some(),
        dir: SharedString::from(d.dir.as_str()),
        path: SharedString::from(d.path.as_str()),
        primary_uri: SharedString::from(d.primary_uri.as_str()),
        info_hash: SharedString::from(d.info_hash.as_str()),
        error_code: SharedString::from(d.error_code.as_str()),
        error_message: SharedString::from(d.error_message.as_str()),
    }
}

pub fn to_slint_file_row(f: &TaskFileView) -> TaskFileRowData {
    TaskFileRowData {
        index: clamp_u64_i32(f.index),
        name: SharedString::from(f.name.as_str()),
        size: SharedString::from(f.size.as_str()),
        completed: SharedString::from(f.completed.as_str()),
        progress: f.progress,
        percent: SharedString::from(f.percent.as_str()),
        selected: f.selected,
    }
}

fn map_task_state(s: AppTaskState) -> TaskState {
    match s {
        AppTaskState::Active => TaskState::Active,
        AppTaskState::Waiting => TaskState::Waiting,
        AppTaskState::Paused => TaskState::Paused,
        AppTaskState::Error => TaskState::Error,
        AppTaskState::Complete => TaskState::Complete,
    }
}

fn map_task_kind(k: AppTaskKind) -> TaskKind {
    match k {
        AppTaskKind::Http => TaskKind::Http,
        AppTaskKind::Bt => TaskKind::Bt,
        AppTaskKind::Magnet => TaskKind::Magnet,
    }
}
