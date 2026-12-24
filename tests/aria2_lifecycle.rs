use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fluxdl::config_sync::template::ensure_initialized;
use fluxdl::process_manager::{
    Aria2Process, ShutdownOutcome, SpawnConfig, StartError, find_aria2c, generate_secret, pick_port,
};
use fluxdl::rpc_client::Aria2Rpc;
use fluxdl::rpc_client::types::TaskStatus;

fn locate_test_aria2c() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| Path::new(".").to_path_buf());
    find_aria2c(&exe_dir, std::env::var_os("PATH").as_deref())
}

fn spawn_test_aria2(aria2c: PathBuf, conf: PathBuf) -> (Aria2Process, Aria2Rpc) {
    let port = pick_port(0).unwrap();
    let secret = generate_secret().unwrap();
    let proc = Aria2Process::spawn(&SpawnConfig {
        aria2c,
        conf,
        port,
        secret: secret.clone(),
        pass_secret_on_cli: true,
    })
    .unwrap();
    let rpc = Aria2Rpc::new(port, Some(secret));
    (proc, rpc)
}

#[tokio::test]
async fn aria2_real_lifecycle_smoke_test() {
    let Some(aria2c) = locate_test_aria2c() else {
        eprintln!("skipping aria2_real_lifecycle_smoke_test: aria2c not found");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let dl_dir = dir.path().join("downloads");
    std::fs::create_dir_all(&dl_dir).unwrap();
    let paths = ensure_initialized(dir.path(), &dl_dir).unwrap();

    let (mut proc, mut rpc) = spawn_test_aria2(aria2c, paths.conf);
    let version = proc
        .wait_ready(&mut rpc, Duration::from_secs(10))
        .await
        .expect("aria2c failed to become ready");
    assert_ne!(version, "");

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
    assert_eq!(
        rpc.tell_status(&gid, None).await.unwrap().status,
        TaskStatus::Paused
    );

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
    assert!(rpc.get_version().await.is_err());
}

#[tokio::test]
async fn aria2_invalid_conf_reports_exited_with_stderr() {
    let Some(aria2c) = locate_test_aria2c() else {
        eprintln!("skipping aria2_invalid_conf_reports_exited_with_stderr: aria2c not found");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let conf = dir.path().join("aria2.conf");
    // Valid option key with out-of-range value is deterministically rejected by aria2 1.37.
    std::fs::write(&conf, "max-connection-per-server=999\n").unwrap();

    let (mut proc, mut rpc) = spawn_test_aria2(aria2c, conf);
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
