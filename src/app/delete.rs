//! Safe local file deletion for removed tasks, preventing path traversal outside `dir`.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

/// Summary of a local file deletion pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeleteReport {
    pub deleted: usize,
    pub failed: usize,
}

/// Safely deletes downloaded files, their `.aria2` control files, and any emptied subdirectories
/// strictly inside `dir`. Never deletes `dir` itself or any path resolving outside `dir`.
#[must_use]
pub fn delete_task_files(dir: &Path, files: &[PathBuf]) -> DeleteReport {
    delete_task_files_with_bt(dir, files, None)
}

/// Same as [`delete_task_files`], additionally cleaning up `<dir>/<bt_name>.aria2` for multi-file BT tasks.
#[must_use]
pub fn delete_task_files_with_bt(
    dir: &Path,
    files: &[PathBuf],
    bt_name: Option<&str>,
) -> DeleteReport {
    let Ok(canon_dir) = fs::canonicalize(dir) else {
        return DeleteReport::default();
    };

    let mut report = DeleteReport::default();
    let mut candidate_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut top_subdirs: BTreeSet<OsString> = BTreeSet::new();

    for file in files {
        let resolved = if file.is_absolute() {
            file.clone()
        } else {
            dir.join(file)
        };

        delete_if_contained(
            &canon_dir,
            &resolved,
            &mut report,
            &mut candidate_dirs,
            Some(&mut top_subdirs),
        );

        let control = append_aria2_ext(&resolved);
        delete_if_contained(
            &canon_dir,
            &control,
            &mut report,
            &mut candidate_dirs,
            Some(&mut top_subdirs),
        );
    }

    // For multi-file BitTorrent tasks, aria2 places `<torrent_name>.aria2` directly inside `dir`.
    let bt_ctrl_name = bt_name
        .filter(|name| is_safe_single_name(name))
        .map(OsStr::new);
    if let Some(name) = bt_ctrl_name {
        let bt_ctrl = dir.join(append_aria2_os(name));
        delete_if_contained(&canon_dir, &bt_ctrl, &mut report, &mut candidate_dirs, None);
    }

    for subdir in top_subdirs {
        if bt_ctrl_name.is_some_and(|name| name == subdir.as_os_str()) {
            continue;
        }
        let inferred_ctrl = dir.join(append_aria2_os(&subdir));
        delete_if_contained(
            &canon_dir,
            &inferred_ctrl,
            &mut report,
            &mut candidate_dirs,
            None,
        );
    }

    prune_empty_dirs(&canon_dir, candidate_dirs);
    report
}

fn is_safe_single_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && name != "." && name != ".."
}

fn delete_if_contained(
    canon_dir: &Path,
    path: &Path,
    report: &mut DeleteReport,
    candidate_dirs: &mut BTreeSet<PathBuf>,
    top_subdirs: Option<&mut BTreeSet<OsString>>,
) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };

    // Unlink symlinks directly (after verifying their parent is inside `canon_dir`) so we
    // never follow a symlink to delete its target file or fail on a dangling symlink.
    if meta.file_type().is_symlink() {
        let Some(parent_canon) = path.parent().and_then(|p| fs::canonicalize(p).ok()) else {
            report.failed += 1;
            return;
        };
        if !parent_canon.starts_with(canon_dir) {
            report.failed += 1;
            return;
        }
        match fs::remove_file(path) {
            Ok(()) => {
                report.deleted += 1;
                if parent_canon != canon_dir {
                    candidate_dirs.insert(parent_canon);
                }
            }
            Err(_) => report.failed += 1,
        }
        return;
    }

    let Ok(canon_path) = fs::canonicalize(path) else {
        report.failed += 1;
        return;
    };

    if !canon_path.starts_with(canon_dir) || canon_path == canon_dir {
        // Refuse paths escaping `dir` (including `..` traversal).
        report.failed += 1;
        return;
    }

    if canon_path.is_dir() {
        return;
    }

    if let Some(subdirs) = top_subdirs
        && let Ok(rel) = canon_path.strip_prefix(canon_dir)
    {
        let mut comps = rel.components();
        if let Some(first) = comps.next()
            && comps.next().is_some()
        {
            subdirs.insert(first.as_os_str().to_os_string());
        }
    }

    let parent = canon_path.parent().map(Path::to_path_buf);
    match fs::remove_file(&canon_path) {
        Ok(()) => {
            report.deleted += 1;
            if let Some(p) = parent
                && p.starts_with(canon_dir)
                && p != canon_dir
            {
                candidate_dirs.insert(p);
            }
        }
        Err(_) => report.failed += 1,
    }
}

fn prune_empty_dirs(canon_dir: &Path, candidate_dirs: BTreeSet<PathBuf>) {
    // Remove emptied subdirectories deepest-first, stopping strictly below `canon_dir`.
    let mut dirs_to_prune: Vec<PathBuf> = candidate_dirs.into_iter().collect();
    dirs_to_prune.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

    for start_dir in dirs_to_prune {
        let mut current = start_dir.as_path();
        while current.starts_with(canon_dir) && current != canon_dir {
            if fs::remove_dir(current).is_err() {
                break;
            }
            let Some(parent) = current.parent() else {
                break;
            };
            current = parent;
        }
    }
}

fn append_aria2_ext(path: &Path) -> PathBuf {
    PathBuf::from(append_aria2_os(path.as_os_str()))
}

fn append_aria2_os(name: &OsStr) -> OsString {
    let mut os = name.to_os_string();
    os.push(".aria2");
    os
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_files_control_files_and_empty_subdirs_but_keeps_root_dir() {
        let root = tempfile::tempdir().unwrap();
        let dl_dir = root.path().join("downloads");
        let nested = dl_dir.join("Album").join("Disc1");
        fs::create_dir_all(&nested).unwrap();

        let track = nested.join("track01.flac");
        let track_ctrl = nested.join("track01.flac.aria2");
        let bt_ctrl = dl_dir.join("Album.aria2");
        fs::write(&track, b"audio").unwrap();
        fs::write(&track_ctrl, b"ctrl").unwrap();
        fs::write(&bt_ctrl, b"btctrl").unwrap();

        let report =
            delete_task_files_with_bt(&dl_dir, std::slice::from_ref(&track), Some("Album"));
        assert_eq!(
            report,
            DeleteReport {
                deleted: 3,
                failed: 0
            }
        );
        assert!(!track.exists());
        assert!(!track_ctrl.exists());
        assert!(!bt_ctrl.exists());
        assert!(!nested.exists());
        assert!(!dl_dir.join("Album").exists());
        assert!(dl_dir.exists(), "download root dir must never be deleted");
    }

    #[test]
    fn refuses_outside_paths_and_dotdot_traversal() {
        let root = tempfile::tempdir().unwrap();
        let dl_dir = root.path().join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();

        let secret = root.path().join("outside.txt");
        fs::write(&secret, b"do not delete").unwrap();

        let traversal = dl_dir.join("..").join("outside.txt");
        let report = delete_task_files(&dl_dir, &[secret.clone(), traversal]);
        assert_eq!(report.deleted, 0);
        assert_eq!(report.failed, 2);
        assert!(secret.exists());
    }

    #[test]
    fn missing_files_are_skipped_without_error() {
        let root = tempfile::tempdir().unwrap();
        let dl_dir = root.path().join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();

        let missing = dl_dir.join("ghost.iso");
        let report = delete_task_files(&dl_dir, &[missing]);
        assert_eq!(
            report,
            DeleteReport {
                deleted: 0,
                failed: 0
            }
        );
    }

    #[test]
    fn refuses_bt_name_path_traversal() {
        let root = tempfile::tempdir().unwrap();
        let dl_dir = root.path().join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();

        let outside_ctrl = root.path().join("escape.aria2");
        fs::write(&outside_ctrl, b"do not delete").unwrap();

        for bad_bt in ["../escape", "..\\escape", "a/b", "..", "."] {
            let report = delete_task_files_with_bt(&dl_dir, &[], Some(bad_bt));
            assert_eq!(report, DeleteReport::default());
        }
        assert!(outside_ctrl.exists());
    }

    #[test]
    fn unlinks_outside_and_dangling_symlinks_without_touching_external_target() {
        let root = tempfile::tempdir().unwrap();
        let dl_dir = root.path().join("downloads");
        fs::create_dir_all(&dl_dir).unwrap();

        let outside_target = root.path().join("sensitive.txt");
        fs::write(&outside_target, b"keep me").unwrap();

        let link_to_outside = dl_dir.join("sneaky.link");
        let dangling_link = dl_dir.join("dangling.link");
        let missing_target = root.path().join("does-not-exist.txt");

        #[cfg(windows)]
        let create_links = || -> std::io::Result<()> {
            std::os::windows::fs::symlink_file(&outside_target, &link_to_outside)?;
            std::os::windows::fs::symlink_file(&missing_target, &dangling_link)?;
            Ok(())
        };
        #[cfg(unix)]
        let create_links = || -> std::io::Result<()> {
            std::os::unix::fs::symlink(&outside_target, &link_to_outside)?;
            std::os::unix::fs::symlink(&missing_target, &dangling_link)?;
            Ok(())
        };

        if let Err(err) = create_links() {
            // Standard non-admin Windows accounts without Developer Mode return ERROR_PRIVILEGE_NOT_HELD (1314).
            if err.raw_os_error() == Some(1314)
                || err.kind() == std::io::ErrorKind::PermissionDenied
            {
                eprintln!("skipping symlink test (insufficient Windows symlink privilege): {err}");
                return;
            }
            panic!("failed to create test symlinks: {err}");
        }

        let report = delete_task_files(&dl_dir, &[link_to_outside.clone(), dangling_link.clone()]);
        assert_eq!(
            report,
            DeleteReport {
                deleted: 2,
                failed: 0
            }
        );
        assert!(fs::symlink_metadata(&link_to_outside).is_err());
        assert!(fs::symlink_metadata(&dangling_link).is_err());
        assert!(
            outside_target.exists(),
            "target outside download dir must never be deleted through symlink"
        );
    }
}
