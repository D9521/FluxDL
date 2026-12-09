use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fluxdl::app::command::Command;
use fluxdl::app::controller::{ControllerConfig, run};
use fluxdl::app::event::{BackendState, SyncState, UiEvent, UiSink};
use fluxdl::process_manager::find_aria2c;
use tokio::sync::mpsc;

#[derive(Clone, Default)]
struct CollectingSink {
    events: Arc<Mutex<Vec<UiEvent>>>,
}

impl CollectingSink {
    fn snapshot(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl UiSink for CollectingSink {
    fn emit(&self, ev: UiEvent) {
        self.events.lock().unwrap().push(ev);
    }
}

#[tokio::test]
async fn controller_lifecycle_apply_setting_and_clean_shutdown() {
    let path_env = std::env::var_os("PATH");
    let exe_dir = std::env::current_dir().unwrap();
    if find_aria2c(&exe_dir, path_env.as_deref()).is_none() {
        eprintln!("skipping controller_e2e: aria2c not found");
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let download_dir = tmp.path().join("downloads");
    fs::create_dir_all(&download_dir).unwrap();

    let sink = CollectingSink::default();
    let (tx, rx) = mpsc::unbounded_channel();

    let handle = tokio::spawn(run(
        ControllerConfig {
            data_dir: data_dir.clone(),
            exe_dir,
            download_dir,
            conf_override: None,
        },
        rx,
        sink.clone(),
    ));

    // Wait for Connected.
    wait_until(Duration::from_secs(12), || {
        sink.snapshot()
            .iter()
            .any(|e| matches!(e, UiEvent::Backend(BackendState::Connected { .. })))
    })
    .await;

    // Apply a whitelisted UI setting and verify aria2.conf + Synced event.
    tx.send(Command::ApplySetting {
        key: "max-concurrent-downloads".to_string(),
        value: Some("3".to_string()),
    })
    .unwrap();

    wait_until(Duration::from_secs(5), || {
        sink.snapshot().iter().any(|e| {
            matches!(
                e,
                UiEvent::Settings(map) if map.get("max-concurrent-downloads").map(String::as_str) == Some("3")
            )
        })
    })
    .await;

    let conf_text = fs::read_to_string(data_dir.join("aria2.conf")).unwrap();
    assert!(
        conf_text.contains("max-concurrent-downloads=3"),
        "aria2.conf was not patched"
    );

    assert!(
        sink.snapshot()
            .iter()
            .any(|e| matches!(e, UiEvent::Sync(SyncState::Synced)))
    );

    // Graceful shutdown.
    tx.send(Command::Shutdown).unwrap();
    tokio::time::timeout(Duration::from_secs(8), handle)
        .await
        .expect("controller did not finish shutdown in time")
        .expect("controller task panicked");

    assert!(
        sink.snapshot()
            .iter()
            .any(|e| matches!(e, UiEvent::ShutdownComplete))
    );
}

async fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("condition not met within {timeout:?}");
}
