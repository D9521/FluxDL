//! Native Windows path normalization and reveal target resolution.

use std::path::{Path, PathBuf};

/// Resolved filesystem target for revealing a download in the OS file manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealTarget {
    /// Existing file to highlight inside its containing folder.
    SelectFile(PathBuf),
    /// Existing directory to open directly.
    OpenDir(PathBuf),
}

/// Normalizes path separators and strips Windows extended-length (`\\?\`) prefixes
/// so Win32 Shell APIs and `explorer.exe` always receive a native path.
#[must_use]
pub fn normalize_native_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        normalize_windows_path_str(&path.to_string_lossy())
    }

    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

pub(super) fn canonical_or_normalized(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(canon) => normalize_native_path(&canon),
        Err(_) => normalize_native_path(path),
    }
}

/// Resolves the best existing file or ancestor directory to reveal for `path`,
/// falling back to `fallback_dir` when `path` or its ancestors do not exist yet.
#[must_use]
pub fn resolve_reveal_target(path: &Path, fallback_dir: Option<&Path>) -> Option<RevealTarget> {
    let norm_fallback = fallback_dir
        .filter(|d| !d.as_os_str().is_empty())
        .map(normalize_native_path);

    let norm_path = normalize_native_path(path);
    let candidate = if norm_path.as_os_str().is_empty() {
        norm_fallback.clone()?
    } else if !norm_path.is_absolute() {
        norm_fallback.as_ref().map_or(norm_path.clone(), |dir| {
            normalize_native_path(&dir.join(&norm_path))
        })
    } else {
        norm_path
    };

    if candidate.is_file() {
        return Some(RevealTarget::SelectFile(canonical_or_normalized(
            &candidate,
        )));
    }
    if let Some(dir) = find_existing_dir_or_ancestor(&candidate) {
        return Some(RevealTarget::OpenDir(dir));
    }

    norm_fallback
        .as_deref()
        .and_then(find_existing_dir_or_ancestor)
        .map(RevealTarget::OpenDir)
}

fn find_existing_dir_or_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|ancestor| !ancestor.as_os_str().is_empty() && ancestor.is_dir())
        .map(canonical_or_normalized)
}

#[cfg(any(windows, test))]
fn normalize_windows_path_str(raw: &str) -> PathBuf {
    if raw.trim().is_empty() {
        return PathBuf::new();
    }

    let replaced = raw.replace('/', "\\");
    let stripped = strip_verbatim_prefix(&replaced);

    let is_unc = stripped.starts_with(r"\\");
    let body = if is_unc {
        stripped.trim_start_matches('\\')
    } else {
        stripped.as_str()
    };

    // Collapse repeated backslashes without losing the leading `\\` of UNC paths.
    let mut cleaned = String::with_capacity(stripped.len());
    if is_unc {
        cleaned.push_str(r"\\");
    }
    let mut prev_sep = false;
    for ch in body.chars() {
        if ch == '\\' {
            if !prev_sep {
                cleaned.push('\\');
                prev_sep = true;
            }
        } else {
            cleaned.push(ch);
            prev_sep = false;
        }
    }

    // Remove trailing backslash unless it is a drive root (e.g. `C:\`) or root `\`.
    while cleaned.ends_with('\\') && cleaned.len() > 1 {
        if matches!(cleaned.as_bytes(), [drive, b':', b'\\'] if drive.is_ascii_alphabetic()) {
            break;
        }
        if is_unc && cleaned == r"\\" {
            break;
        }
        cleaned.pop();
    }

    PathBuf::from(cleaned)
}

#[cfg(any(windows, test))]
fn strip_verbatim_prefix(path: &str) -> String {
    const UNC_PREFIX: &str = r"\\?\UNC\";
    if let Some(prefix) = path.get(..UNC_PREFIX.len())
        && prefix.eq_ignore_ascii_case(UNC_PREFIX)
        && let Some(rest) = path.get(UNC_PREFIX.len()..)
    {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return rest.to_string();
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_windows_path_fixes_mixed_slashes_and_verbatim_prefix() {
        assert_eq!(
            normalize_windows_path_str("D:/Downloads/sub/my file.zip"),
            PathBuf::from(r"D:\Downloads\sub\my file.zip")
        );
        assert_eq!(
            normalize_windows_path_str(r"C:\Users\demo\Downloads/archive.iso"),
            PathBuf::from(r"C:\Users\demo\Downloads\archive.iso")
        );
        assert_eq!(
            normalize_windows_path_str(r"\\?\D:\Downloads\\file.bin"),
            PathBuf::from(r"D:\Downloads\file.bin")
        );
        assert_eq!(
            normalize_windows_path_str(r"\\?\UNC\server\share\dir/file.bin"),
            PathBuf::from(r"\\server\share\dir\file.bin")
        );
        assert_eq!(
            normalize_windows_path_str(r"\\?\unc\server\share\dir/file.bin"),
            PathBuf::from(r"\\server\share\dir\file.bin")
        );
        assert_eq!(normalize_windows_path_str("C:/"), PathBuf::from(r"C:\"));
    }

    #[test]
    fn resolve_reveal_target_selects_existing_file_and_falls_back_to_existing_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let dl_dir = tmp.path().join("My Downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();
        let file = dl_dir.join("hello world.bin");
        std::fs::write(&file, b"ok").unwrap();

        // Simulate aria2 returning mixed forward/backward slashes.
        let mixed = format!("{}/hello world.bin", dl_dir.display());
        let target = resolve_reveal_target(Path::new(&mixed), Some(&dl_dir)).unwrap();
        assert!(matches!(target, RevealTarget::SelectFile(ref p) if p.is_file()));
        #[cfg(windows)]
        if let RevealTarget::SelectFile(p) = target {
            assert!(!p.to_string_lossy().contains('/'));
            assert!(!p.to_string_lossy().starts_with(r"\\?\"));
        }

        // Missing file inside missing nested subdir falls back to the nearest existing ancestor dir.
        let missing = dl_dir.join("Album").join("Disc1").join("track.flac");
        let fallback_target = resolve_reveal_target(&missing, Some(&dl_dir)).unwrap();
        assert_eq!(
            fallback_target,
            RevealTarget::OpenDir(canonical_or_normalized(&dl_dir))
        );

        // Relative filename resolves against fallback_dir.
        let rel_target =
            resolve_reveal_target(Path::new("hello world.bin"), Some(&dl_dir)).unwrap();
        assert!(matches!(rel_target, RevealTarget::SelectFile(ref p) if p.is_file()));
    }
}
