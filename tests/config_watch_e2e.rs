use std::fs;
use std::time::Duration;

use fluxdl::config_sync::template::ensure_initialized;
use fluxdl::config_sync::watcher::{WATCHER_CHANNEL_CAPACITY, debounce, watch};
use fluxdl::config_sync::{ConfigSync, ExternalChange};
use tokio::sync::mpsc;

#[tokio::test]
async fn config_watcher_debounces_burst_suppresses_self_write_and_handles_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let dl_dir = dir.path().join("Downloads");
    let paths = ensure_initialized(dir.path(), &dl_dir).unwrap();

    let mut sync = ConfigSync::load(&paths.conf).unwrap();

    let (raw_tx, raw_rx) = mpsc::channel(WATCHER_CHANNEL_CAPACITY);
    let _watcher = watch(&paths.conf, raw_tx).unwrap();
    let mut debounced = debounce(raw_rx, Duration::from_millis(400));

    // Give the OS directory watch handle a brief moment to settle.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while debounced.try_recv().is_ok() {}

    // 1. Burst of 5 rapid external writes should coalesce into a single debounced event with final value.
    let base = fs::read_to_string(&paths.conf).unwrap();
    for val in ["2", "4", "6", "8", "12"] {
        let updated = base.replace("split=16", &format!("split={val}"));
        fs::write(&paths.conf, &updated).unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let first = tokio::time::timeout(Duration::from_secs(5), debounced.recv())
        .await
        .expect("timed out waiting for debounced burst event");
    assert_eq!(first, Some(()));

    let extra = tokio::time::timeout(Duration::from_millis(550), debounced.recv()).await;
    assert!(
        extra.is_err(),
        "burst writes should coalesce into a single debounced notification"
    );

    let applied = sync.on_file_changed().unwrap();
    assert!(matches!(applied, ExternalChange::Applied { .. }));
    assert_eq!(sync.ui_settings().values["split"], "12");

    // 2. Self-write via apply_ui_changes must be suppressed as Ignored.
    let ui_res = sync.apply_ui_changes(&[("split", Some("9"))]).unwrap();
    assert_eq!(ui_res.ui.values["split"], "9");

    let self_ev = tokio::time::timeout(Duration::from_secs(5), debounced.recv())
        .await
        .expect("timed out waiting for self-write watcher event");
    assert_eq!(self_ev, Some(()));
    assert_eq!(sync.on_file_changed().unwrap(), ExternalChange::Ignored);

    // 3. External syntax error returns Invalid and preserves previous valid UI settings.
    let valid_text = fs::read_to_string(&paths.conf).unwrap();
    fs::write(&paths.conf, format!("{valid_text}broken_line_no_equals\n")).unwrap();

    let err_ev = tokio::time::timeout(Duration::from_secs(5), debounced.recv())
        .await
        .expect("timed out waiting for invalid edit event");
    assert_eq!(err_ev, Some(()));
    assert!(matches!(
        sync.on_file_changed().unwrap(),
        ExternalChange::Invalid { .. }
    ));
    assert_eq!(sync.ui_settings().values["split"], "9");

    // 4. Fixing the syntax error returns Applied again.
    let fixed_text = valid_text.replace("split=9", "split=7");
    fs::write(&paths.conf, fixed_text).unwrap();

    let fix_ev = tokio::time::timeout(Duration::from_secs(5), debounced.recv())
        .await
        .expect("timed out waiting for fixed edit event");
    assert_eq!(fix_ev, Some(()));
    assert!(matches!(
        sync.on_file_changed().unwrap(),
        ExternalChange::Applied { .. }
    ));
    assert_eq!(sync.ui_settings().values["split"], "7");
}
