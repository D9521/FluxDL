//! Atomic file writes via same-directory temporary files, fsync, and retryable rename.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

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

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Atomically writes `bytes` to `path` by syncing a sibling temp file and renaming it into place.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with(path, bytes, |_| Ok(()))
}

fn atomic_write_with(
    path: &Path,
    bytes: &[u8],
    before_rename: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let Some(file_name) = path.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no file name",
        ));
    };

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };

    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{}.{}.{}.tmp", file_name.to_string_lossy(), pid, seq);
    let tmp_path = parent.join(tmp_name);

    let mut guard = TempFileGuard::new(tmp_path.clone());

    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // Close handle before invoking hook or renaming (required on Windows).
    }

    before_rename(&tmp_path)?;
    retry_rename(&tmp_path, path)?;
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
    err.kind() == io::ErrorKind::PermissionDenied || matches!(err.raw_os_error(), Some(5 | 32))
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
