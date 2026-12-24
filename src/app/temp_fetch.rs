//! Shared temporary download helper routed through managed `aria2c` with strict TLS verification.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;

use crate::rpc_client::Aria2Rpc;
use crate::rpc_client::types::TaskStatus;

/// Tracks internal temporary GIDs (updates, tracker lists) so UI snapshots ignore them.
pub(crate) type InternalGidSet = Arc<Mutex<HashSet<String>>>;

struct InternalGidGuard {
    set: Option<InternalGidSet>,
    gid: String,
}

impl InternalGidGuard {
    fn register(set: Option<&InternalGidSet>, gid: &str) -> Self {
        if let Some(s) = set {
            let mut guard = s.lock().unwrap_or_else(PoisonError::into_inner);
            guard.insert(gid.to_string());
        }
        Self {
            set: set.map(Arc::clone),
            gid: gid.to_string(),
        }
    }
}

impl Drop for InternalGidGuard {
    fn drop(&mut self) {
        if let Some(s) = &self.set {
            let mut guard = s.lock().unwrap_or_else(PoisonError::into_inner);
            guard.remove(&self.gid);
        }
    }
}

/// Request specification for [`download_temp_via_aria2`].
pub(crate) struct TempDownloadRequest<'a> {
    pub url: &'a str,
    pub dest_dir: &'a Path,
    pub out_name: &'a str,
    pub headers: &'a [String],
    pub connections: u8,
    pub timeout_secs: u64,
    pub internal_gids: Option<&'a InternalGidSet>,
}

/// Downloads a temporary file via managed `aria2c` with forced TLS verification (`check-certificate=true`),
/// hides its GID from user snapshots when `internal_gids` is provided, and cleans up its aria2 result entry.
pub(crate) async fn download_temp_via_aria2(
    rpc: &mut Aria2Rpc,
    req: &TempDownloadRequest<'_>,
) -> Result<(), String> {
    let target = req.dest_dir.join(req.out_name);
    remove_file_best_effort(&target);

    let opts =
        build_temp_download_options(req.dest_dir, req.out_name, req.headers, req.connections);
    let gid = rpc
        .add_uri_with_values(vec![req.url.to_string()], Some(opts))
        .await
        .map_err(|e| e.to_string())?;

    let _gid_guard = InternalGidGuard::register(req.internal_gids, &gid);

    let outcome = poll_temp_download(rpc, &gid, Duration::from_secs(req.timeout_secs)).await;
    if outcome.is_err() {
        // Best-effort abort of timed-out or failed temporary aria2 download.
        let _removed = rpc.force_remove(&gid).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    // Best-effort cleanup of internal temporary GID so it never pollutes user history.
    let _cleaned = rpc.remove_download_result(&gid).await;

    outcome?;
    if target.is_file() {
        Ok(())
    } else {
        Err("downloaded temporary file is missing".to_string())
    }
}

fn build_temp_download_options(
    dest_dir: &Path,
    out_name: &str,
    headers: &[String],
    connections: u8,
) -> BTreeMap<String, Value> {
    let mut opts = BTreeMap::new();
    opts.insert(
        "dir".to_string(),
        Value::String(dest_dir.to_string_lossy().into_owned()),
    );
    opts.insert("out".to_string(), Value::String(out_name.to_string()));
    opts.insert(
        "allow-overwrite".to_string(),
        Value::String("true".to_string()),
    );
    opts.insert(
        "auto-file-renaming".to_string(),
        Value::String("false".to_string()),
    );
    // Always enforce TLS certificate verification even if the user disabled it in `aria2.conf`.
    opts.insert(
        "check-certificate".to_string(),
        Value::String("true".to_string()),
    );
    opts.insert("max-tries".to_string(), Value::String("2".to_string()));
    opts.insert("timeout".to_string(), Value::String("15".to_string()));
    opts.insert(
        "connect-timeout".to_string(),
        Value::String("10".to_string()),
    );
    opts.insert(
        "max-connection-per-server".to_string(),
        Value::String(connections.to_string()),
    );
    opts.insert("split".to_string(), Value::String(connections.to_string()));
    if !headers.is_empty() {
        opts.insert(
            "header".to_string(),
            Value::Array(headers.iter().cloned().map(Value::String).collect()),
        );
    }
    opts
}

async fn poll_temp_download(
    rpc: &mut Aria2Rpc,
    gid: &str,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let info = rpc
            .tell_status(gid, Some(&["status", "errorMessage", "errorCode"]))
            .await
            .map_err(|err| err.to_string())?;
        match info.status {
            TaskStatus::Complete => return Ok(()),
            TaskStatus::Error | TaskStatus::Removed => {
                let msg = info
                    .error_message
                    .filter(|m| !m.trim().is_empty())
                    .or_else(|| {
                        info.error_code
                            .filter(|c| !c.trim().is_empty())
                            .map(|c| format!("aria2 error code {c}"))
                    })
                    .unwrap_or_else(|| "download failed".to_string());
                return Err(msg);
            }
            TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Paused => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
    Err("download timed out".to_string())
}

pub(crate) fn remove_file_best_effort(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        crate::logging::warn(&format!("failed to remove file {}: {err}", path.display()));
    }
}

pub(crate) fn remove_dir_best_effort(path: &Path) {
    if let Err(err) = fs::remove_dir_all(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        crate::logging::warn(&format!("failed to remove dir {}: {err}", path.display()));
    }
}
