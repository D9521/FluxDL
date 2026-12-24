//! Atomic file writes via same-directory temporary files, fsync, and retryable rename.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use super::split_parent_and_name;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const RETRY_DELAYS_MS: [u64; 5] = [20, 40, 80, 160, 320];

struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active
            && let Err(err) = fs::remove_file(&self.path)
            && err.kind() != io::ErrorKind::NotFound
        {
            crate::logging::warn(&format!(
                "failed to remove temp file {}: {err}",
                self.path.display()
            ));
        }
    }
}

/// Atomically writes `bytes` to `path` by syncing a sibling temp file and renaming it into place.
///
/// # Errors
///
/// Returns an `io::Error` if `path` has no file name or any file creation, sync, or rename fails.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with(path, bytes, |_| Ok(()))
}

fn atomic_write_with(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let Some((parent, file_name)) = split_parent_and_name(path) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no file name",
        ));
    };

    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{}.{pid}.{seq}.tmp", file_name.to_string_lossy());
    let tmp_path = parent.join(tmp_name);

    // Open with `create_new` first so `TempFileGuard` only owns a file we actually created.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)?;
    let mut guard = TempFileGuard::new(tmp_path);

    file.write_all(bytes)?;
    file.sync_all()?;
    // Close handle before invoking hook or renaming (required on Windows).
    drop(file);

    before_rename(guard.path())?;
    retry_rename(guard.path(), path)?;
    guard.disarm();
    Ok(())
}

fn retry_rename(from: &Path, to: &Path) -> io::Result<()> {
    for delay_ms in RETRY_DELAYS_MS {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if is_retryable_rename_error(&err) => {
                // Editors on Windows briefly hold sharing locks while saving; back off and retry.
                thread::sleep(Duration::from_millis(delay_ms));
            }
            Err(err) => return Err(err),
        }
    }
    fs::rename(from, to)
}

fn is_retryable_rename_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED (5) and ERROR_SHARING_VIOLATION (32)
        matches!(err.raw_os_error(), Some(5 | 32))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_tmp_files(dir: &Path) -> bool {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
    }

    #[test]
    fn atomic_write_creates_new_and_overwrites_existing() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("aria2.conf");

        atomic_write(&target, b"first=1\n").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first=1\n");
        assert!(!has_tmp_files(dir.path()));

        atomic_write(&target, b"second=2\n").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second=2\n");
        assert!(!has_tmp_files(dir.path()));
    }

    #[test]
    fn hook_failure_keeps_original_intact_and_cleans_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("aria2.conf");
        fs::write(&target, b"original=keep\n").unwrap();

        let err = atomic_write_with(&target, b"corrupted=bad\n", |tmp| {
            assert!(tmp.exists());
            assert_eq!(tmp.parent(), Some(dir.path()));
            Err(io::Error::other("simulated crash before rename"))
        })
        .unwrap_err();

        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert_eq!(fs::read(&target).unwrap(), b"original=keep\n");
        assert!(!has_tmp_files(dir.path()));
    }
}
