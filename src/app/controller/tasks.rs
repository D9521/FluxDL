//! Download task command handlers (add, retry, prioritize, detail, file selection, remove, clear).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::time::Instant;

use crate::rpc_client::Aria2Rpc;
use crate::rpc_client::types::TaskStatus;

use super::super::command::TaskOptions;
use super::super::delete::delete_task_files_with_bt;
use super::super::detail::{build_task_detail_view, format_select_file_option};
use super::super::event::{Notice, UiEvent, UiSink};
use super::emit_action_failed;

pub(super) async fn handle_add_uris(
    rpc: Option<&mut Aria2Rpc>,
    uris: Vec<String>,
    dir: Option<&str>,
    options: &TaskOptions,
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: "aria2c offline".to_string(),
        }));
        return;
    };

    let valid_uris: Vec<String> = uris
        .into_iter()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .collect();
    if valid_uris.is_empty() {
        return;
    }

    let opts = match options.build_aria2_options(dir, valid_uris.len() == 1) {
        Ok(o) => o,
        Err(detail) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
            return;
        }
    };

    let mut added = 0usize;
    let mut last_err = None;
    for uri in valid_uris {
        match rpc.add_uri_with_values(vec![uri], opts.clone()).await {
            Ok(_) => added += 1,
            Err(err) => last_err = Some(err.to_string()),
        }
    }

    if let Some(detail) = last_err {
        sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
    } else if added > 0 {
        sink.emit(UiEvent::Notice(Notice::TaskAdded));
    }
}

pub(super) async fn handle_add_torrent(
    rpc: Option<&mut Aria2Rpc>,
    path: &Path,
    dir: Option<&str>,
    options: &TaskOptions,
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: "aria2c offline".to_string(),
        }));
        return;
    };

    let path_owned = path.to_path_buf();
    let read_res = tokio::task::spawn_blocking(move || fs::read(&path_owned)).await;
    let bytes = match read_res {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed {
                detail: err.to_string(),
            }));
            return;
        }
        Err(err) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed {
                detail: err.to_string(),
            }));
            return;
        }
    };

    let opts = match options.build_aria2_options(dir, false) {
        Ok(o) => o,
        Err(detail) => {
            sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
            return;
        }
    };

    match rpc.add_torrent_with_values(&bytes, opts).await {
        Ok(_) => sink.emit(UiEvent::Notice(Notice::TaskAdded)),
        Err(err) => sink.emit(UiEvent::Notice(Notice::AddFailed {
            detail: err.to_string(),
        })),
    }
}

async fn retry_single_gid(rpc: &mut Aria2Rpc, gid: &str) -> Result<(), String> {
    let info = rpc
        .tell_status(gid, Some(&["dir", "files", "infoHash"]))
        .await
        .map_err(|e| e.to_string())?;

    let mut uris: Vec<String> = Vec::new();
    for file in &info.files {
        for u in &file.uris {
            if !u.uri.is_empty() && !uris.contains(&u.uri) {
                uris.push(u.uri.clone());
            }
        }
    }
    if uris.is_empty()
        && let Some(hash) = info.info_hash.as_deref().filter(|h| !h.is_empty())
    {
        uris.push(format!("magnet:?xt=urn:btih:{hash}"));
    }

    if uris.is_empty() {
        return Err("no source URI available to retry".to_string());
    }

    let opts = (!info.dir.trim().is_empty()).then(|| {
        let mut map = BTreeMap::new();
        map.insert("dir".to_string(), info.dir);
        map
    });

    // Submit the replacement task BEFORE removing the failed record so a transient RPC failure
    // never permanently deletes the failed task and its URIs.
    rpc.add_uri(uris, opts).await.map_err(|e| e.to_string())?;
    if let Err(err) = rpc.remove_download_result(gid).await {
        crate::logging::warn(&format!(
            "failed to remove old result {gid} after retry: {err}"
        ));
    }
    Ok(())
}

pub(super) async fn handle_retry(rpc: Option<&mut Aria2Rpc>, gid: &str, sink: &impl UiSink) {
    let Some(rpc) = rpc else {
        return;
    };

    match retry_single_gid(rpc, gid).await {
        Ok(()) => sink.emit(UiEvent::Notice(Notice::TaskRetried)),
        Err(detail) => sink.emit(UiEvent::Notice(Notice::AddFailed { detail })),
    }
}

pub(super) async fn handle_retry_all_failed(rpc: Option<&mut Aria2Rpc>, sink: &impl UiSink) {
    let Some(rpc) = rpc else {
        return;
    };
    let Ok(snapshot) = rpc.poll_snapshot().await else {
        return;
    };

    let failed_gids: Vec<String> = snapshot
        .stopped
        .into_iter()
        .filter(|t| t.status == TaskStatus::Error)
        .map(|t| t.gid)
        .collect();

    let mut retried = 0usize;
    let mut last_err = None;
    for gid in failed_gids {
        match retry_single_gid(rpc, &gid).await {
            Ok(()) => retried += 1,
            Err(err) => last_err = Some(err),
        }
    }

    if retried > 0 {
        sink.emit(UiEvent::Notice(Notice::FailedRetried { count: retried }));
    } else if let Some(detail) = last_err {
        sink.emit(UiEvent::Notice(Notice::AddFailed { detail }));
    }
}

pub(super) async fn handle_clear_failed(rpc: Option<&mut Aria2Rpc>, sink: &impl UiSink) {
    let Some(rpc) = rpc else {
        return;
    };
    let Ok(snapshot) = rpc.poll_snapshot().await else {
        return;
    };

    let calls: Vec<(&str, Vec<serde_json::Value>)> = snapshot
        .stopped
        .iter()
        .filter(|t| t.status == TaskStatus::Error)
        .map(|t| ("aria2.removeDownloadResult", vec![serde_json::json!(t.gid)]))
        .collect();
    if calls.is_empty() {
        return;
    }

    let cleared = match rpc.multicall(calls).await {
        Ok(results) => results.into_iter().flatten().count(),
        Err(err) => {
            emit_action_failed(err.to_string(), sink);
            return;
        }
    };
    if cleared > 0 {
        sink.emit(UiEvent::Notice(Notice::FailedCleared { count: cleared }));
    }
}

pub(super) async fn handle_batch_pause(
    rpc: Option<&mut Aria2Rpc>,
    gids: &[String],
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        return;
    };
    let calls: Vec<(&str, Vec<serde_json::Value>)> = gids
        .iter()
        .map(|gid| ("aria2.pause", vec![serde_json::json!(gid)]))
        .collect();
    if !calls.is_empty()
        && let Err(err) = rpc.multicall(calls).await
    {
        emit_action_failed(err.to_string(), sink);
    }
}

pub(super) async fn handle_batch_resume(
    rpc: Option<&mut Aria2Rpc>,
    gids: &[String],
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        return;
    };
    let calls: Vec<(&str, Vec<serde_json::Value>)> = gids
        .iter()
        .map(|gid| ("aria2.unpause", vec![serde_json::json!(gid)]))
        .collect();
    if !calls.is_empty()
        && let Err(err) = rpc.multicall(calls).await
    {
        emit_action_failed(err.to_string(), sink);
    }
}

pub(super) async fn handle_batch_remove(
    rpc: Option<&mut Aria2Rpc>,
    gids: &[String],
    delete_files: bool,
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        return;
    };
    for gid in gids {
        handle_remove(Some(rpc), gid, delete_files, sink).await;
    }
}

pub(super) async fn handle_prioritize_task(
    rpc: Option<&mut Aria2Rpc>,
    gid: &str,
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        return;
    };
    match rpc.change_position(gid, 0, "POS_SET").await {
        Ok(_) => sink.emit(UiEvent::Notice(Notice::TaskPrioritized)),
        Err(err) => emit_action_failed(err.to_string(), sink),
    }
}

pub(super) async fn handle_fetch_task_detail(
    rpc: Option<&mut Aria2Rpc>,
    gid: &str,
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        sink.emit(UiEvent::TaskDetailFailed {
            gid: gid.to_string(),
        });
        return;
    };

    let Ok(status) = rpc.tell_status(gid, None).await else {
        sink.emit(UiEvent::TaskDetailFailed {
            gid: gid.to_string(),
        });
        return;
    };
    if status.status == TaskStatus::Removed {
        sink.emit(UiEvent::TaskDetailFailed {
            gid: gid.to_string(),
        });
        return;
    }

    let files = rpc.get_files(gid).await.unwrap_or_default();
    sink.emit(UiEvent::TaskDetail(Box::new(build_task_detail_view(
        status, &files,
    ))));
}

pub(super) async fn handle_select_task_files(
    rpc: Option<&mut Aria2Rpc>,
    gid: &str,
    selected_indices: &[u64],
    sink: &impl UiSink,
) {
    let Some(select_str) = format_select_file_option(selected_indices) else {
        sink.emit(UiEvent::Notice(Notice::FileSelectionEmpty));
        return;
    };
    let Some(rpc) = rpc else {
        return;
    };

    let mut opts = BTreeMap::new();
    opts.insert("select-file".to_string(), select_str);
    match rpc.change_option(gid, &opts).await {
        Ok(_) => {
            sink.emit(UiEvent::Notice(Notice::FileSelectionApplied));
            handle_fetch_task_detail(Some(rpc), gid, sink).await;
        }
        Err(err) => emit_action_failed(err.to_string(), sink),
    }
}

pub(super) async fn handle_clear_completed(rpc: Option<&mut Aria2Rpc>, sink: &impl UiSink) {
    let Some(rpc) = rpc else {
        return;
    };

    let snapshot = match rpc.poll_snapshot().await {
        Ok(s) => s,
        Err(err) => {
            emit_action_failed(err.to_string(), sink);
            return;
        }
    };

    let clearable: Vec<&str> = snapshot
        .stopped
        .iter()
        .filter(|t| matches!(t.status, TaskStatus::Complete | TaskStatus::Removed))
        .map(|t| t.gid.as_str())
        .collect();
    if clearable.is_empty() {
        return;
    }

    let has_errors = snapshot
        .stopped
        .iter()
        .any(|t| t.status == TaskStatus::Error);

    if has_errors {
        let mut cleared = 0usize;
        let mut last_err = None;
        for gid in clearable {
            match rpc.remove_download_result(gid).await {
                Ok(_) => cleared += 1,
                Err(err) => last_err = Some(err.to_string()),
            }
        }
        if cleared > 0 {
            sink.emit(UiEvent::Notice(Notice::CompletedCleared));
        } else if let Some(detail) = last_err {
            emit_action_failed(detail, sink);
        }
    } else if let Err(err) = rpc.purge_download_result().await {
        emit_action_failed(err.to_string(), sink);
    } else {
        sink.emit(UiEvent::Notice(Notice::CompletedCleared));
    }
}

pub(super) async fn handle_remove(
    rpc: Option<&mut Aria2Rpc>,
    gid: &str,
    delete_files: bool,
    sink: &impl UiSink,
) {
    let Some(rpc) = rpc else {
        return;
    };

    let status_info = match rpc
        .tell_status(gid, Some(&["gid", "status", "dir", "files", "bittorrent"]))
        .await
    {
        Ok(info) => Some(info),
        Err(err) => {
            if delete_files {
                emit_action_failed(err.to_string(), sink);
            }
            None
        }
    };

    let needs_force_remove = status_info.as_ref().is_none_or(|info| {
        matches!(
            info.status,
            TaskStatus::Active | TaskStatus::Waiting | TaskStatus::Paused
        )
    });

    if needs_force_remove {
        // Best-effort force remove; if the GID was already stopped, proceed to removeDownloadResult.
        if rpc.force_remove(gid).await.is_ok() {
            wait_until_removed(rpc, gid).await;
        }
    }

    if let Err(err) = rpc.remove_download_result(gid).await
        && status_info.is_some()
    {
        emit_action_failed(err.to_string(), sink);
    }

    if delete_files && let Some(info) = status_info {
        let file_paths: Vec<PathBuf> = info
            .files
            .into_iter()
            .map(|f| f.path)
            .filter(|p| !p.is_empty() && !p.starts_with("[METADATA]"))
            .map(PathBuf::from)
            .collect();
        let bt_name = info.bittorrent.and_then(|bt| bt.info).and_then(|i| i.name);
        let dir = PathBuf::from(info.dir);

        let report = tokio::task::spawn_blocking(move || {
            delete_task_files_with_bt(Path::new(&dir), &file_paths, bt_name.as_deref())
        })
        .await
        .unwrap_or_default();

        if report.failed > 0 {
            sink.emit(UiEvent::Notice(Notice::DeleteFilesFailed {
                count: report.failed,
            }));
        }
    }
}

async fn wait_until_removed(rpc: &mut Aria2Rpc, gid: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match rpc.tell_status(gid, Some(&["status"])).await {
            Ok(info) if info.status == TaskStatus::Removed => break,
            Err(_) => break,
            Ok(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[derive(Clone, Default)]
    struct VecSink(Arc<Mutex<Vec<UiEvent>>>);

    impl UiSink for VecSink {
        fn emit(&self, ev: UiEvent) {
            self.0.lock().unwrap().push(ev);
        }
    }

    async fn spawn_mock_rpc_server(
        handler: impl Fn(&str, &Value) -> Value + Send + Sync + 'static,
    ) -> (u16, Arc<Mutex<Vec<(String, Value)>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let recorded_conn = Arc::clone(&recorded_bg);
                let handler_conn = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let raw = &buf[..n];
                    let Some(sep) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                        return;
                    };
                    let body = &raw[sep + 4..];
                    let req: Value = serde_json::from_slice(body).unwrap();
                    let id = req.get("id").cloned().unwrap_or(json!("1"));
                    let method = req["method"].as_str().unwrap().to_string();
                    let params = req.get("params").cloned().unwrap_or(json!([]));
                    recorded_conn
                        .lock()
                        .unwrap()
                        .push((method.clone(), params.clone()));

                    let result = handler_conn(&method, &params);
                    let resp_body = serde_json::to_vec(
                        &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                    )
                    .unwrap();
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_body.len()
                    );
                    if stream.write_all(header.as_bytes()).await.is_ok() {
                        drop(stream.write_all(&resp_body).await);
                    }
                });
            }
        });

        (port, recorded)
    }

    fn mock_retry_status(gid: &str) -> Value {
        if gid == "g-magnet" {
            json!({
                "gid": "g-magnet",
                "status": "error",
                "totalLength": "0",
                "completedLength": "0",
                "downloadSpeed": "0",
                "uploadSpeed": "0",
                "dir": "D:\\dl",
                "files": [],
                "infoHash": "0123456789abcdef0123456789abcdef01234567"
            })
        } else {
            json!({
                "gid": "g-http",
                "status": "error",
                "totalLength": "100",
                "completedLength": "0",
                "downloadSpeed": "0",
                "uploadSpeed": "0",
                "dir": "D:\\dl",
                "files": [{
                    "index": "1",
                    "path": "D:\\dl\\a.bin",
                    "length": "100",
                    "completedLength": "0",
                    "selected": "true",
                    "uris": [{"uri": "https://example.com/a.bin", "status": "used"}]
                }]
            })
        }
    }

    #[tokio::test]
    async fn handle_retry_submits_uri_before_removing_old_result_and_supports_magnet() {
        let (port, recorded) = spawn_mock_rpc_server(|method, params| match method {
            "aria2.tellStatus" => mock_retry_status(params[1].as_str().unwrap_or("")),
            "aria2.addUri" => json!("g-new"),
            "aria2.removeDownloadResult" => json!("OK"),
            other => panic!("unexpected method: {other}"),
        })
        .await;

        let mut rpc = Aria2Rpc::new(port, Some("sec".into()));
        let sink = VecSink::default();

        handle_retry(Some(&mut rpc), "g-http", &sink).await;
        handle_retry(Some(&mut rpc), "g-magnet", &sink).await;

        let calls = recorded.lock().unwrap();
        let methods: Vec<&str> = calls.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(
            methods,
            vec![
                "aria2.tellStatus",
                "aria2.addUri",
                "aria2.removeDownloadResult",
                "aria2.tellStatus",
                "aria2.addUri",
                "aria2.removeDownloadResult",
            ]
        );
        assert_eq!(
            calls[4].1[1],
            json!(["magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"])
        );
        assert_eq!(
            *sink.0.lock().unwrap(),
            vec![
                UiEvent::Notice(Notice::TaskRetried),
                UiEvent::Notice(Notice::TaskRetried),
            ]
        );
    }

    #[tokio::test]
    async fn handle_clear_completed_preserves_failed_tasks_and_purges_when_clean() {
        // Case 1: stopped contains both complete and error -> must remove per-GID, not purge all.
        let (port_mixed, log_mixed) = spawn_mock_rpc_server(|method, _| match method {
            "system.multicall" => json!([
                [{"downloadSpeed": "0", "uploadSpeed": "0", "numActive": "0", "numWaiting": "0", "numStopped": "2"}],
                [[]],
                [[]],
                [[
                    {"gid": "done1", "status": "complete", "totalLength": "10", "completedLength": "10", "downloadSpeed": "0", "uploadSpeed": "0", "dir": "D:\\dl", "files": []},
                    {"gid": "err1", "status": "error", "totalLength": "10", "completedLength": "0", "downloadSpeed": "0", "uploadSpeed": "0", "dir": "D:\\dl", "files": []}
                ]]
            ]),
            "aria2.removeDownloadResult" => json!("OK"),
            other => panic!("unexpected method in mixed case: {other}"),
        })
        .await;

        let mut rpc_mixed = Aria2Rpc::new(port_mixed, Some("sec".into()));
        let sink_mixed = VecSink::default();
        handle_clear_completed(Some(&mut rpc_mixed), &sink_mixed).await;

        {
            let calls = log_mixed.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].0, "aria2.removeDownloadResult");
            assert_eq!(calls[1].1[1], json!("done1"));
        }
        assert_eq!(
            *sink_mixed.0.lock().unwrap(),
            vec![UiEvent::Notice(Notice::CompletedCleared)]
        );

        // Case 2: stopped contains only completed -> uses fast aria2.purgeDownloadResult.
        let (port_clean, log_clean) = spawn_mock_rpc_server(|method, _| match method {
            "system.multicall" => json!([
                [{"downloadSpeed": "0", "uploadSpeed": "0", "numActive": "0", "numWaiting": "0", "numStopped": "1"}],
                [[]],
                [[]],
                [[
                    {"gid": "done1", "status": "complete", "totalLength": "10", "completedLength": "10", "downloadSpeed": "0", "uploadSpeed": "0", "dir": "D:\\dl", "files": []}
                ]]
            ]),
            "aria2.purgeDownloadResult" => json!("OK"),
            other => panic!("unexpected method in clean case: {other}"),
        })
        .await;

        let mut rpc_clean = Aria2Rpc::new(port_clean, Some("sec".into()));
        let sink_clean = VecSink::default();
        handle_clear_completed(Some(&mut rpc_clean), &sink_clean).await;

        {
            let calls = log_clean.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].0, "aria2.purgeDownloadResult");
        }
        assert_eq!(
            *sink_clean.0.lock().unwrap(),
            vec![UiEvent::Notice(Notice::CompletedCleared)]
        );
    }

    #[tokio::test]
    async fn handle_batch_pause_and_resume_send_multicall() {
        let (port, recorded) = spawn_mock_rpc_server(|method, params| {
            assert_eq!(method, "system.multicall");
            let count = params[0].as_array().map_or(0, Vec::len);
            Value::Array(vec![json!(["OK"]); count])
        })
        .await;

        let mut rpc = Aria2Rpc::new(port, Some("sec".into()));
        let sink = VecSink::default();
        let gids = vec!["g1".to_string(), "g2".to_string()];

        handle_batch_pause(Some(&mut rpc), &gids, &sink).await;
        handle_batch_resume(Some(&mut rpc), &gids, &sink).await;

        let calls = recorded.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].1[0][0]["methodName"], json!("aria2.pause"));
        assert_eq!(calls[0].1[0][1]["params"][1], json!("g2"));
        assert_eq!(calls[1].1[0][0]["methodName"], json!("aria2.unpause"));
        assert_eq!(calls[1].1[0][1]["params"][1], json!("g2"));
        assert!(sink.0.lock().unwrap().is_empty());
    }
}
