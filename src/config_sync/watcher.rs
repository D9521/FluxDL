//! Parent-directory file watcher and async debouncer for `aria2.conf`.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use notify::event::{MetadataKind, ModifyKind};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{self, Receiver, Sender};

use super::split_parent_and_name;

/// Default quiet period before coalesced file change notifications are emitted.
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(400);

/// Bounded capacity for raw filesystem watch signals (duplicates coalesce naturally).
pub const WATCHER_CHANNEL_CAPACITY: usize = 32;

const DEBOUNCE_OUT_CAPACITY: usize = 4;

/// Active filesystem watcher handle; dropping it stops watching.
pub struct ConfWatcher {
    _inner: RecommendedWatcher,
}

/// Watches the parent directory of `conf` non-recursively and emits `()` when `conf`'s filename changes.
///
/// Watching the parent directory avoids losing track of the file when editors save via temp-file + rename.
///
/// # Errors
///
/// Returns `notify::Error` if `conf` has no file name or the OS file watcher cannot be started.
pub fn watch(conf: &Path, tx: Sender<()>) -> notify::Result<ConfWatcher> {
    let Some((parent, file_name)) = split_parent_and_name(conf) else {
        return Err(notify::Error::generic("conf path has no file name"));
    };

    let target_name = file_name.to_os_string();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let event = match res {
            Ok(event) => event,
            Err(err) => {
                // On watcher buffer overflow or transient OS error, trigger a defensive resync.
                crate::logging::warn(&format!("aria2.conf watcher error: {err}"));
                if tx.try_send(()).is_err() {
                    // Channel is either already queued with a pending signal or closed during teardown.
                }
                return;
            }
        };
        if !is_relevant_event_kind(event.kind) {
            return;
        }
        if event
            .paths
            .iter()
            .any(|p| path_matches_file_name(p, &target_name))
            && tx.try_send(()).is_err()
        {
            // Channel is either already queued with a pending signal or closed during teardown.
        }
    })?;

    watcher.watch(parent, RecursiveMode::NonRecursive)?;
    Ok(ConfWatcher { _inner: watcher })
}

/// Coalesces bursts of notifications, emitting once after `dur` of inactivity following the last event.
#[must_use]
pub fn debounce(mut rx: Receiver<()>, dur: Duration) -> Receiver<()> {
    let (out_tx, out_rx) = mpsc::channel(DEBOUNCE_OUT_CAPACITY);
    tokio::spawn(async move {
        let timer = tokio::time::sleep(dur);
        tokio::pin!(timer);
        let mut pending = false;

        loop {
            tokio::select! {
                biased;
                () = out_tx.closed() => break,
                maybe_ev = rx.recv() => {
                    let Some(()) = maybe_ev else {
                        if pending && out_tx.try_send(()).is_err() {
                            // Receiver already has a queued signal or closed during teardown.
                        }
                        break;
                    };
                    pending = true;
                    timer.as_mut().reset(tokio::time::Instant::now() + dur);
                }
                () = &mut timer, if pending => {
                    pending = false;
                    match out_tx.try_send(()) {
                        Ok(()) | Err(TrySendError::Full(())) => {}
                        Err(TrySendError::Closed(())) => break,
                    }
                }
            }
        }
    });
    out_rx
}

fn is_relevant_event_kind(kind: EventKind) -> bool {
    match kind {
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) | EventKind::Any => {
            !matches!(
                kind,
                EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime))
            )
        }
        EventKind::Access(_) | EventKind::Other => false,
    }
}

fn path_matches_file_name(path: &Path, expected: &OsStr) -> bool {
    let Some(actual) = path.file_name() else {
        return false;
    };
    #[cfg(windows)]
    {
        if let (Some(a), Some(e)) = (actual.to_str(), expected.to_str())
            && a.is_ascii()
            && e.is_ascii()
        {
            return a.eq_ignore_ascii_case(e);
        }
        actual.to_string_lossy().to_lowercase() == expected.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        actual == expected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sync::atomic::atomic_write;

    #[tokio::test]
    async fn debounce_coalesces_burst_and_separates_spaced_events() {
        tokio::time::pause();
        let (tx, rx) = mpsc::channel(WATCHER_CHANNEL_CAPACITY);
        let dur = Duration::from_millis(400);
        let mut out = debounce(rx, dur);

        for _ in 0..10 {
            tx.try_send(()).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(out.try_recv().is_err());

        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(out.try_recv(), Ok(()));
        assert!(out.try_recv().is_err());

        tx.try_send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert_eq!(out.try_recv(), Ok(()));

        tx.try_send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert_eq!(out.try_recv(), Ok(()));
        assert!(out.try_recv().is_err());
    }

    #[tokio::test]
    async fn watcher_receives_target_events_and_ignores_other_files() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        let other = dir.path().join("unrelated.txt");
        std::fs::write(&conf, "split=5\n").unwrap();

        let (tx, mut rx) = mpsc::channel(WATCHER_CHANNEL_CAPACITY);
        let _watcher = watch(&conf, tx).unwrap();

        std::fs::write(&other, "hello").unwrap();
        let unexpected = tokio::time::timeout(Duration::from_millis(250), rx.recv()).await;
        assert!(
            unexpected.is_err(),
            "unrelated file should not trigger watcher"
        );

        std::fs::write(&conf, "split=16\n").unwrap();
        let received = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("watcher timed out waiting for direct write");
        assert_eq!(received, Some(()));

        // Drain any trailing OS events from the direct write before testing atomic rename.
        while rx.try_recv().is_ok() {}
        tokio::time::sleep(Duration::from_millis(50)).await;
        while rx.try_recv().is_ok() {}

        atomic_write(&conf, b"split=8\n").unwrap();
        let received_rename = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("watcher timed out waiting for atomic rename");
        assert_eq!(received_rename, Some(()));
    }
}
