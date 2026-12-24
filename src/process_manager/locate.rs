//! Locates `aria2c` executable and unwraps scoop `.shim` wrappers.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Finds `aria2c` by checking `exe_dir` first, then each entry in `path_env`.
///
/// If the matched executable has a sibling `<name>.shim` file (scoop shim), resolves the
/// underlying target executable path directly to avoid spawning an extra wrapper process.
#[must_use]
pub fn find_aria2c(exe_dir: &Path, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "aria2c.exe"
    } else {
        "aria2c"
    };

    let local = exe_dir.join(bin_name);
    if local.is_file() {
        return Some(resolve_scoop_shim(&local));
    }

    let path_env = path_env?;
    for dir in env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(resolve_scoop_shim(&candidate));
        }
    }

    None
}

fn resolve_scoop_shim(candidate: &Path) -> PathBuf {
    let shim_path = candidate.with_extension("shim");
    let Ok(contents) = fs::read_to_string(&shim_path) else {
        return candidate.to_path_buf();
    };

    if let Some(target) = parse_shim_target(&contents, shim_path.parent())
        && target.is_file()
    {
        return target;
    }

    candidate.to_path_buf()
}

fn parse_shim_target(contents: &str, shim_dir: Option<&Path>) -> Option<PathBuf> {
    let contents = contents.strip_prefix('\u{FEFF}').unwrap_or(contents);
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("path") {
            continue;
        }
        let trimmed = val.trim();
        let unquoted = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| {
                trimmed
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
            })
            .unwrap_or(trimmed);

        if unquoted.is_empty() {
            return None;
        }

        let target = PathBuf::from(unquoted);
        if target.is_relative()
            && let Some(parent) = shim_dir
        {
            return Some(parent.join(target));
        }
        return Some(target);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_aria2c_prefers_exe_dir_over_path_and_resolves_shim() {
        let root = tempfile::tempdir().unwrap();
        let exe_dir = root.path().join("exe");
        let path_dir = root.path().join("path_bin");
        let real_dir = root.path().join("real_app");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&path_dir).unwrap();
        fs::create_dir_all(&real_dir).unwrap();

        let bin_name = if cfg!(windows) {
            "aria2c.exe"
        } else {
            "aria2c"
        };
        let path_exe = path_dir.join(bin_name);
        let real_exe = real_dir.join(bin_name);
        fs::write(&path_exe, b"shim").unwrap();
        fs::write(&real_exe, b"real").unwrap();

        // Write scoop-style .shim pointing to `real_exe`.
        let shim_file = path_exe.with_extension("shim");
        fs::write(&shim_file, format!("path = \"{}\"\n", real_exe.display())).unwrap();

        let path_env = env::join_paths([&path_dir]).unwrap();
        assert_eq!(
            find_aria2c(&exe_dir, Some(&path_env)),
            Some(real_exe.clone())
        );

        // Placing aria2c in exe_dir overrides PATH.
        let local_exe = exe_dir.join(bin_name);
        fs::write(&local_exe, b"local").unwrap();
        assert_eq!(find_aria2c(&exe_dir, Some(&path_env)), Some(local_exe));
    }

    #[test]
    fn find_aria2c_returns_none_when_missing() {
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let path_env = env::join_paths([&empty]).unwrap();
        assert_eq!(find_aria2c(&empty, Some(&path_env)), None);
        assert_eq!(find_aria2c(&empty, None), None);
    }

    #[test]
    fn parse_shim_target_handles_utf8_bom_and_case_insensitive_key() {
        let content = "\u{FEFF}PATH = \"C:\\scoop\\apps\\aria2\\aria2c.exe\"\n";
        assert_eq!(
            parse_shim_target(content, None),
            Some(PathBuf::from(r"C:\scoop\apps\aria2\aria2c.exe"))
        );
    }
}
