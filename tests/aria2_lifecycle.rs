use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

use fluxdl::config_sync::template::ensure_initialized;
use fluxdl::process_manager::{
    Aria2Process, ShutdownOutcome, SpawnConfig, StartError, find_aria2c, generate_secret, pick_port,
};
use fluxdl::rpc_client::Aria2Rpc;
use fluxdl::rpc_client::types::TaskStatus;

#[tokio::test]
async fn aria2_real_lifecycle_smoke_test() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| Path::new(".").to_path_buf());
    let Some(aria2c) = find_aria2c(&exe_dir, std::env::var_os("PATH").as_deref()) else {
        eprintln!("skipping aria2_real_lifecycle_smoke_test: aria2c not found");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let dl_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).unwrap();
    let paths = ensure_initialized(dir.path(), &dl_dir).unwrap();

    let port = pick_port(16800).unwrap();
    let secret = generate_secret().unwrap();

    let mut proc = Aria2Process::spawn(&SpawnConfig {
        aria2c,
        conf: paths.conf,
        port,
        secret: secret.clone(),
    })
    .unwrap();

    let mut rpc = Aria2Rpc::new(port, Some(secret));
    let version = proc
        .wait_ready(&mut rpc, Duration::from_secs(10))
        .await
        .expect("aria2c failed to become ready");
    assert!(!version.is_empty());

    let initial_snap = rpc.poll_snapshot().await.unwrap();
    assert_eq!(initial_snap.global_stat.num_active, 0);

    // Reserve and immediately drop a port so the target URL points to a closed local port.
    let closed_port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut add_opts = BTreeMap::new();
    add_opts.insert("pause".to_string(), "true".to_string());

    let gid = rpc
        .add_uri(
            vec![format!("http://127.0.0.1:{closed_port}/x")],
            Some(add_opts),
        )
        .await
        .unwrap();

    let status = rpc.tell_status(&gid, None).await.unwrap();
    assert_eq!(status.status, TaskStatus::Paused);

    let mut global_update = BTreeMap::new();
    global_update.insert("split".to_string(), "4".to_string());
    assert_eq!(
        rpc.change_global_option(&global_update).await.unwrap(),
        "OK"
    );

    let opts = rpc.get_global_option().await.unwrap();
    assert_eq!(opts.get("split").map(String::as_str), Some("4"));

    let report = proc.shutdown(&mut rpc).await;
    assert!(
        matches!(
            report.outcome,
            ShutdownOutcome::Graceful | ShutdownOutcome::ForcedRpc
        ),
        "unexpected shutdown outcome: {report:?}"
    );

    // Confirm RPC socket is no longer accepting connections.
    assert!(rpc.get_version().await.is_err());
}

#[tokio::test]
async fn aria2_invalid_conf_reports_exited_with_stderr() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| Path::new(".").to_path_buf());
    let Some(aria2c) = find_aria2c(&exe_dir, std::env::var_os("PATH").as_deref()) else {
        eprintln!("skipping aria2_invalid_conf_reports_exited_with_stderr: aria2c not found");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("aria2.conf");
    // Valid option key with out-of-range value is deterministically rejected by aria2 1.37.
    std::fs::write(&conf, "max-connection-per-server=999\n").unwrap();

    let port = pick_port(16801).unwrap();
    let secret = generate_secret().unwrap();

    let mut proc = Aria2Process::spawn(&SpawnConfig {
        aria2c,
        conf,
        port,
        secret: secret.clone(),
    })
    .unwrap();

    let mut rpc = Aria2Rpc::new(port, Some(secret));
    let err = proc
        .wait_ready(&mut rpc, Duration::from_secs(10))
        .await
        .unwrap_err();

    match err {
        StartError::Exited { code, stderr_tail } => {
            assert_ne!(code, Some(0));
            assert!(
                !stderr_tail.trim().is_empty(),
                "expected non-empty stderr_tail on aria2c startup error"
            );
        }
        other => panic!("expected StartError::Exited, got {other:?}"),
    }
}
