//! Mapping and synchronization helpers between Rust app models and Slint UI properties.

mod settings;
mod status;
mod tasks;

use std::path::Path;

use slint::{Model, SharedString, VecModel};

use crate::ui_gen::{MainWindow, RecentDirItem, SettingSearchHit};
use crate::win_shell::single_instance::LaunchPayload;

pub use settings::apply_settings_to_window;
pub use status::{
    apply_backend_to_window, apply_notice_toast, apply_sync_to_window,
    apply_update_status_to_window,
};
pub use tasks::{
    ModelUpdate, apply_model_update, to_slint_detail, to_slint_file_row, to_slint_row,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerPolicy {
    Preserve,
    Reset,
}

pub fn clamp_usize_i32(val: usize) -> i32 {
    i32::try_from(val).unwrap_or(i32::MAX)
}

pub fn clamp_u64_i32(val: u64) -> i32 {
    i32::try_from(val).unwrap_or(i32::MAX)
}

pub fn path_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn set_recent_dirs_model(win: &MainWindow, dirs: &[String]) {
    let model = win.get_recent_dirs();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<RecentDirItem>>() else {
        return;
    };
    let items: Vec<RecentDirItem> = dirs
        .iter()
        .map(|p| RecentDirItem {
            label: SharedString::from(path_display_name(Path::new(p))),
            path: SharedString::from(p.as_str()),
        })
        .collect();
    vec_model.set_vec(items);
}

pub fn set_settings_search_results(
    win: &MainWindow,
    hits: Vec<fluxdl::view::settings_search::SettingsSearchResult>,
) {
    let model = win.get_settings_search_results();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<SettingSearchHit>>() else {
        return;
    };
    let mapped: Vec<SettingSearchHit> = hits
        .into_iter()
        .map(|h| SettingSearchHit {
            title: SharedString::from(h.title),
            category: SharedString::from(h.category),
            section_index: h.section_index,
        })
        .collect();
    vec_model.set_vec(mapped);
}

pub fn apply_launch_payload(win: &MainWindow, payload: &LaunchPayload) {
    if let Some(urls) = payload.urls_text() {
        win.set_new_task_uris_text(SharedString::from(urls));
    }
    if let Some(ref torrent) = payload.torrent_path {
        win.set_new_task_torrent_path(SharedString::from(torrent.to_string_lossy().as_ref()));
        win.set_new_task_torrent_name(SharedString::from(path_display_name(torrent)));
    }
    win.set_new_task_open(true);
}

pub fn first_line_summary(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(text.trim());
    let max_chars = 140;
    if line.chars().count() > max_chars {
        let mut s: String = line.chars().take(max_chars).collect();
        s.push('…');
        s
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_helpers_saturate_at_i32_max() {
        assert_eq!(clamp_usize_i32(0), 0);
        assert_eq!(clamp_usize_i32(42), 42);
        assert_eq!(clamp_usize_i32(usize::MAX), i32::MAX);

        assert_eq!(clamp_u64_i32(0), 0);
        assert_eq!(clamp_u64_i32(1024), 1024);
        assert_eq!(clamp_u64_i32(u64::MAX), i32::MAX);
    }

    #[test]
    fn first_line_summary_handles_multiline_and_multibyte_utf8_truncation() {
        assert_eq!(
            first_line_summary("\n   \n  first meaningful line  \nsecond line"),
            "first meaningful line"
        );
        assert_eq!(first_line_summary("   "), "");

        // 160 CJK + emoji characters must truncate on char boundary without panicking.
        let long_utf8 = format!("{}🚀{}", "繁體中文測試".repeat(25), "尾巴");
        let summary = first_line_summary(&long_utf8);
        assert!(summary.ends_with('…'));
        assert_eq!(summary.chars().count(), 141);
    }
}
