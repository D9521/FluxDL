//! On-demand `TaskDetailView` builder from `aria2.tellStatus` and `aria2.getFiles`.

use std::path::Path;

use crate::platform::normalize_native_path;
use crate::rpc_client::types::{DownloadStatus, FileEntry, TaskStatus};
use crate::view::format::{format_bytes, format_eta, format_speed_or_zero};

use super::event::{TaskDetailView, TaskFileView, TaskKind, TaskState};

/// Builds a presentation-ready [`TaskDetailView`] from an on-demand `tellStatus` and `getFiles` pair.
pub fn build_task_detail_view(task: DownloadStatus, files: Vec<FileEntry>) -> TaskDetailView {
    let name = task.display_name();
    let progress = task.progress();
    let state = match task.status {
        TaskStatus::Active => TaskState::Active,
        TaskStatus::Waiting => TaskState::Waiting,
        TaskStatus::Paused => TaskState::Paused,
        TaskStatus::Error => TaskState::Error,
        TaskStatus::Complete | TaskStatus::Removed => TaskState::Complete,
    };

    let kind = if task.is_bt_metadata() {
        TaskKind::Magnet
    } else if task.bittorrent.is_some() || task.info_hash.is_some() {
        TaskKind::Bt
    } else {
        TaskKind::Http
    };

    let percent = if task.total_length > 0 {
        format!("{:.1}%", (progress * 100.0).clamp(0.0, 100.0))
    } else {
        String::new()
    };

    let completed = format_bytes(task.completed_length);
    let total = if task.total_length > 0 {
        format_bytes(task.total_length)
    } else {
        String::new()
    };
    let uploaded = format_bytes(task.upload_length);
    let down_speed = format_speed_or_zero(task.download_speed);
    let up_speed = format_speed_or_zero(task.upload_speed);
    let eta =
        if task.status == TaskStatus::Active && task.total_length > 0 && task.download_speed > 0 {
            format_eta(
                task.total_length.saturating_sub(task.completed_length),
                task.download_speed,
            )
        } else {
            String::new()
        };

    let dir = normalize_native_path(Path::new(&task.dir))
        .to_string_lossy()
        .into_owned();

    let source_files = if files.is_empty() {
        &task.files
    } else {
        &files
    };

    let raw_file = source_files
        .iter()
        .find(|f| f.selected && !f.path.is_empty() && !f.path.starts_with("[METADATA]"))
        .or_else(|| {
            source_files
                .iter()
                .find(|f| !f.path.is_empty() && !f.path.starts_with("[METADATA]"))
        })
        .map(|f| f.path.as_str());

    let path = match raw_file {
        Some(file_path) => resolve_path(&dir, file_path),
        None => dir.clone(),
    };

    let primary_uri = source_files
        .first()
        .and_then(|f| f.uris.first())
        .map(|u| u.uri.clone())
        .filter(|u| !u.is_empty())
        .or_else(|| {
            task.info_hash
                .as_deref()
                .filter(|h| !h.is_empty())
                .map(|h| format!("magnet:?xt=urn:btih:{h}"))
        })
        .unwrap_or_default();

    let error_message = task
        .error_message
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");

    let file_views = source_files
        .iter()
        .filter(|f| !f.path.starts_with("[METADATA]"))
        .map(|f| to_file_view(&dir, f))
        .collect();

    TaskDetailView {
        gid: task.gid,
        name,
        state,
        kind,
        progress,
        percent,
        completed,
        total,
        uploaded,
        down_speed,
        up_speed,
        eta,
        connections: task.connections,
        num_seeders: task.num_seeders,
        dir,
        path,
        primary_uri,
        info_hash: task.info_hash.unwrap_or_default(),
        error_code: task.error_code.unwrap_or_default(),
        error_message,
        files: file_views,
    }
}

fn to_file_view(dir: &str, entry: &FileEntry) -> TaskFileView {
    let progress = if entry.length == 0 {
        0.0
    } else {
        (entry.completed_length as f64 / entry.length as f64).clamp(0.0, 1.0) as f32
    };
    let percent = if entry.length > 0 {
        format!("{:.1}%", progress * 100.0)
    } else {
        String::new()
    };
    let display_name = relative_display_name(dir, &entry.path);
    TaskFileView {
        index: entry.index,
        name: display_name,
        size: format_bytes(entry.length),
        completed: format_bytes(entry.completed_length),
        progress,
        percent,
        selected: entry.selected,
    }
}

fn relative_display_name(dir: &str, raw_path: &str) -> String {
    if raw_path.is_empty() {
        return String::new();
    }
    let norm_file = normalize_native_path(Path::new(raw_path));
    if !dir.is_empty()
        && let Ok(rel) = norm_file.strip_prefix(Path::new(dir))
    {
        let rel_str = rel.to_string_lossy();
        if !rel_str.is_empty() {
            return rel_str.into_owned();
        }
    }
    norm_file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| norm_file.to_string_lossy().into_owned())
}

fn resolve_path(dir: &str, file_path: &str) -> String {
    let norm_file = normalize_native_path(Path::new(file_path));
    let resolved = if norm_file.is_absolute() || dir.is_empty() {
        norm_file
    } else {
        normalize_native_path(&Path::new(dir).join(norm_file))
    };
    resolved.to_string_lossy().into_owned()
}

/// Formats selected 1-based file indices for aria2 `select-file` (sorted and deduplicated).
pub fn format_select_file_option(indices: &[u64]) -> Option<String> {
    let mut unique: Vec<u64> = indices.iter().copied().filter(|&i| i >= 1).collect();
    unique.sort_unstable();
    unique.dedup();
    if unique.is_empty() {
        return None;
    }
    Some(
        unique
            .into_iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(","),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc_client::types::{BtInfo, BtMetaInfo, UriEntry};

    #[test]
    fn build_task_detail_view_maps_bt_files_and_seeders() {
        let files = vec![
            FileEntry {
                index: 1,
                path: r"D:\Downloads\Album\01.flac".into(),
                length: 1000,
                completed_length: 500,
                selected: true,
                uris: vec![],
            },
            FileEntry {
                index: 2,
                path: r"D:\Downloads\Album\cover.jpg".into(),
                length: 200,
                completed_length: 0,
                selected: false,
                uris: vec![],
            },
        ];
        let status = DownloadStatus {
            gid: "deadbeef12345678".into(),
            status: TaskStatus::Active,
            total_length: 1000,
            completed_length: 500,
            upload_length: 256,
            download_speed: 100,
            upload_speed: 50,
            connections: 6,
            error_code: None,
            error_message: None,
            dir: r"D:\Downloads".into(),
            files: vec![],
            bittorrent: Some(BtInfo {
                info: Some(BtMetaInfo {
                    name: Some("Album".into()),
                }),
                mode: Some("multi".into()),
            }),
            info_hash: Some("0123456789abcdef".into()),
            num_seeders: Some(14),
            seeder: Some(false),
        };

        let detail = build_task_detail_view(status, files);
        assert_eq!(detail.name, "Album");
        assert_eq!(detail.kind, TaskKind::Bt);
        assert_eq!(detail.connections, 6);
        assert_eq!(detail.num_seeders, Some(14));
        assert_eq!(detail.uploaded, "256 B");
        assert_eq!(detail.primary_uri, "magnet:?xt=urn:btih:0123456789abcdef");
        assert_eq!(detail.files.len(), 2);
        assert_eq!(detail.files[0].index, 1);
        assert!(detail.files[0].selected);
        assert!(!detail.files[1].selected);
        assert_eq!(detail.files[0].percent, "50.0%");
    }

    #[test]
    fn format_select_file_option_sorts_dedups_and_rejects_empty() {
        assert_eq!(format_select_file_option(&[]), None);
        assert_eq!(format_select_file_option(&[0]), None);
        assert_eq!(
            format_select_file_option(&[5, 1, 3, 1, 0]),
            Some("1,3,5".into())
        );
    }

    #[test]
    fn build_task_detail_view_falls_back_to_status_files_for_http() {
        let status = DownloadStatus {
            gid: "http1".into(),
            status: TaskStatus::Error,
            total_length: 0,
            completed_length: 0,
            upload_length: 0,
            download_speed: 0,
            upload_speed: 0,
            connections: 0,
            error_code: Some("22".into()),
            error_message: Some("HTTP 403".into()),
            dir: r"D:\Downloads".into(),
            files: vec![FileEntry {
                index: 1,
                path: String::new(),
                length: 0,
                completed_length: 0,
                selected: true,
                uris: vec![UriEntry {
                    uri: "https://example.com/file.zip".into(),
                    status: "used".into(),
                }],
            }],
            bittorrent: None,
            info_hash: None,
            num_seeders: None,
            seeder: None,
        };
        let detail = build_task_detail_view(status, vec![]);
        assert_eq!(detail.primary_uri, "https://example.com/file.zip");
        assert_eq!(detail.error_code, "22");
        assert_eq!(detail.error_message, "HTTP 403");
    }
}
