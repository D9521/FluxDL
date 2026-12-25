//! Configuration synchronization, browser RPC setup, and public tracker update handlers.

use std::collections::BTreeMap;

use crate::config_sync::document::{IssueKind, ParseIssue};
use crate::config_sync::{ConfigError, ConfigSync, ExternalChange};
use crate::process_manager::generate_secret;
use crate::rpc_client::Aria2Rpc;

use super::super::event::{ConfErrorKind, Notice, SyncState, UiEvent, UiSink};
use super::super::trackers::{format_trackers_csv, parse_tracker_list};
use super::{SyncTracker, emit_action_failed};

const MIN_EXPOSED_RPC_SECRET_LEN: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ReloadMode {
    External,
    Force,
}

pub(super) async fn handle_apply_setting(
    config_sync: &mut ConfigSync,
    rpc: Option<&mut Aria2Rpc>,
    tracker: &mut SyncTracker,
    key: &str,
    value: Option<&str>,
    sink: &impl UiSink,
) -> Result<(), String> {
    let auto_secret = maybe_generate_exposure_secret(config_sync, key, value, sink)?;
    let mut changes: Vec<(&str, Option<&str>)> = vec![(key, value)];
    if let Some(ref secret) = auto_secret {
        changes.push(("rpc-secret", Some(secret.as_str())));
    }
    if key == "rpc-listen-all" && value == Some("true") {
        crate::logging::warn(
            "rpc-listen-all=true enabled without TLS; ensure LAN exposure is intended",
        );
    }

    sink.emit(UiEvent::Sync(SyncState::Saving));
    match config_sync.apply_ui_changes(&changes) {
        Ok(res) => {
            for r in res.restart_required {
                tracker.restart_required.insert(r);
            }
            push_hot_options(rpc, res.hot, tracker).await;
            sink.emit(UiEvent::Settings(res.ui.values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            Ok(())
        }
        Err(
            ConfigError::Validation { key: bad_key, .. }
            | ConfigError::Patch { key: bad_key, .. }
            | ConfigError::UnknownSetting(bad_key),
        ) => {
            sink.emit(UiEvent::Notice(Notice::InvalidSetting {
                key: bad_key.clone(),
            }));
            sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            Err(format!("invalid setting: {bad_key}"))
        }
        Err(ConfigError::Io(err)) => {
            let detail = err.to_string();
            emit_action_failed(detail.clone(), sink);
            sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            Err(detail)
        }
    }
}

fn maybe_generate_exposure_secret(
    config_sync: &ConfigSync,
    key: &str,
    value: Option<&str>,
    sink: &impl UiSink,
) -> Result<Option<String>, String> {
    let exposes_rpc = matches!(key, "rpc-listen-all" | "rpc-allow-origin-all")
        && value.is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    if !exposes_rpc {
        return Ok(None);
    }
    let has_strong_secret = config_sync
        .get("rpc-secret")
        .is_some_and(|s| s.trim().len() >= MIN_EXPOSED_RPC_SECRET_LEN);
    if has_strong_secret {
        return Ok(None);
    }

    let full_hex = match generate_secret() {
        Ok(hex) => hex,
        Err(err) => {
            let detail = format!("failed to generate rpc-secret before enabling {key}: {err}");
            emit_action_failed(detail.clone(), sink);
            return Err(detail);
        }
    };
    crate::logging::info(&format!(
        "auto-generated strong rpc-secret before enabling {key}=true"
    ));
    Ok(Some(full_hex.chars().take(24).collect()))
}

pub(super) async fn handle_generate_rpc_secret(
    config_sync: &mut ConfigSync,
    rpc: Option<&mut Aria2Rpc>,
    tracker: &mut SyncTracker,
    sink: &impl UiSink,
) {
    let full_hex = match generate_secret() {
        Ok(hex) => hex,
        Err(err) => {
            emit_action_failed(err.to_string(), sink);
            return;
        }
    };
    let token: String = full_hex.chars().take(24).collect();
    let _res = handle_apply_setting(
        config_sync,
        rpc,
        tracker,
        "rpc-secret",
        Some(token.as_str()),
        sink,
    )
    .await;
}

pub(super) async fn handle_enable_browser_integration(
    config_sync: &mut ConfigSync,
    rpc: Option<&mut Aria2Rpc>,
    tracker: &mut SyncTracker,
    sink: &impl UiSink,
) {
    let Ok(generated_token) =
        maybe_generate_exposure_secret(config_sync, "rpc-allow-origin-all", Some("true"), sink)
    else {
        return;
    };

    let res = {
        sink.emit(UiEvent::Sync(SyncState::Saving));
        match generated_token.as_deref() {
            Some(token) => config_sync.apply_ui_changes(&[
                ("rpc-allow-origin-all", Some("true")),
                ("rpc-secret", Some(token)),
            ]),
            None => config_sync.apply_ui_changes(&[("rpc-allow-origin-all", Some("true"))]),
        }
    };

    match res {
        Ok(applied) => {
            for r in applied.restart_required {
                tracker.restart_required.insert(r);
            }
            push_hot_options(rpc, applied.hot, tracker).await;
            sink.emit(UiEvent::Settings(applied.ui.values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            sink.emit(UiEvent::Notice(Notice::BrowserRpcConfigured));
        }
        Err(err) => {
            emit_action_failed(err.to_string(), sink);
            sink.emit(UiEvent::Settings(config_sync.ui_settings().values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
        }
    }
}

pub(super) async fn finish_public_trackers_update(
    config_sync: &mut ConfigSync,
    rpc: Option<&mut Aria2Rpc>,
    tracker: &mut SyncTracker,
    fetch_res: Result<String, String>,
    sink: &impl UiSink,
) {
    let raw = match fetch_res {
        Ok(raw) => raw,
        Err(detail) => {
            sink.emit(UiEvent::TrackersUpdating(false));
            sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed { detail }));
            return;
        }
    };

    let trackers = parse_tracker_list(&raw);
    if trackers.is_empty() {
        sink.emit(UiEvent::TrackersUpdating(false));
        sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed {
            detail: "no valid tracker URLs parsed".to_string(),
        }));
        return;
    }

    let csv = format_trackers_csv(&trackers);
    let count = trackers.len();
    let apply_res =
        handle_apply_setting(config_sync, rpc, tracker, "bt-tracker", Some(&csv), sink).await;
    sink.emit(UiEvent::TrackersUpdating(false));

    match apply_res {
        Ok(()) => sink.emit(UiEvent::Notice(Notice::TrackersUpdated { count })),
        Err(detail) => sink.emit(UiEvent::Notice(Notice::TrackersUpdateFailed { detail })),
    }
}

pub(super) async fn handle_reload_config(
    config_sync: &mut ConfigSync,
    rpc: Option<&mut Aria2Rpc>,
    tracker: &mut SyncTracker,
    mode: ReloadMode,
    sink: &impl UiSink,
) {
    let result = match mode {
        ReloadMode::Force => config_sync.reload_force(),
        ReloadMode::External => config_sync.on_file_changed(),
    };

    match result {
        Ok(ExternalChange::Ignored) => {}
        Ok(ExternalChange::Applied {
            hot,
            restart_required,
            ui,
        }) => {
            for r in restart_required {
                tracker.restart_required.insert(r);
            }
            push_hot_options(rpc, hot, tracker).await;
            sink.emit(UiEvent::Settings(ui.values));
            sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
            if mode == ReloadMode::Force {
                sink.emit(UiEvent::Notice(Notice::ConfigReloaded));
            }
        }
        Ok(ExternalChange::Invalid { issues, bad_values }) => {
            if let Some(err) = first_conf_error(&issues, &bad_values) {
                sink.emit(UiEvent::Sync(err));
            }
        }
        Err(err) => {
            if mode == ReloadMode::Force {
                emit_action_failed(err.to_string(), sink);
            } else {
                crate::logging::warn(&format!("external aria2.conf reload failed: {err}"));
            }
        }
    }
}

pub(super) async fn push_hot_options(
    rpc: Option<&mut Aria2Rpc>,
    hot: Vec<(String, String)>,
    tracker: &mut SyncTracker,
) {
    for (k, v) in hot {
        tracker.pending_hot.insert(k, v);
    }
    if tracker.pending_hot.is_empty() {
        tracker.backend_pending = false;
        return;
    }
    let Some(rpc) = rpc else {
        tracker.backend_pending = true;
        return;
    };
    let batch = tracker.pending_hot.clone();
    match rpc.change_global_option(&batch).await {
        Ok(_) => {
            tracker.pending_hot.clear();
            tracker.backend_pending = false;
        }
        Err(err) => {
            crate::logging::warn(&format!("aria2.changeGlobalOption failed: {err}"));
            tracker.backend_pending = true;
        }
    }
}

/// Retries any previously failed hot-reload options once RPC connectivity is healthy.
pub(super) async fn reconcile_pending_hot_options(
    rpc: &mut Aria2Rpc,
    tracker: &mut SyncTracker,
    config_sync: &ConfigSync,
    sink: &impl UiSink,
) {
    if !tracker.backend_pending || tracker.pending_hot.is_empty() {
        return;
    }
    let batch: BTreeMap<String, String> = tracker.pending_hot.clone();
    if rpc.change_global_option(&batch).await.is_ok() {
        tracker.pending_hot.clear();
        tracker.backend_pending = false;
        sink.emit(UiEvent::Sync(tracker.current_state(config_sync)));
    }
}

pub(super) fn first_conf_error(
    issues: &[ParseIssue],
    bad_values: &[(String, usize)],
) -> Option<SyncState> {
    if let Some(issue) = issues.first() {
        let kind = match issue.kind {
            IssueKind::MissingEquals => ConfErrorKind::MissingEquals,
            IssueKind::EmptyKey => ConfErrorKind::EmptyKey,
            IssueKind::IndentedComment => ConfErrorKind::IndentedComment,
        };
        return Some(SyncState::ConfError {
            line: issue.line,
            kind,
            key: String::new(),
        });
    }
    if let Some((key, line)) = bad_values.first() {
        return Some(SyncState::ConfError {
            line: *line,
            kind: ConfErrorKind::BadValue,
            key: key.clone(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct VecSink(Arc<Mutex<Vec<UiEvent>>>);

    impl UiSink for VecSink {
        fn emit(&self, ev: UiEvent) {
            self.0.lock().unwrap().push(ev);
        }
    }

    #[tokio::test]
    async fn enabling_lan_or_cors_auto_generates_strong_rpc_secret_when_missing_or_weak() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(
            &conf,
            "dir=D:\\dl\n#rpc-secret=\nrpc-listen-all=false\nrpc-allow-origin-all=false\n",
        )
        .unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();
        let mut tracker = SyncTracker::new();
        let sink = VecSink::default();

        handle_apply_setting(
            &mut sync,
            None,
            &mut tracker,
            "rpc-listen-all",
            Some("true"),
            &sink,
        )
        .await
        .unwrap();

        let generated = sync.get("rpc-secret").unwrap().to_string();
        assert_eq!(generated.len(), 24);
        assert_eq!(sync.get("rpc-listen-all"), Some("true"));
        assert!(tracker.restart_required.contains("rpc-listen-all"));
        assert!(tracker.restart_required.contains("rpc-secret"));

        // Enabling CORS when a strong secret already exists must keep the existing secret.
        handle_apply_setting(
            &mut sync,
            None,
            &mut tracker,
            "rpc-allow-origin-all",
            Some("true"),
            &sink,
        )
        .await
        .unwrap();
        assert_eq!(sync.get("rpc-secret"), Some(generated.as_str()));

        // A weak (< 16 chars) secret must be replaced when enabling CORS.
        fs::write(
            &conf,
            "dir=D:\\dl\nrpc-secret=short\nrpc-allow-origin-all=false\n",
        )
        .unwrap();
        let mut weak_sync = ConfigSync::load(&conf).unwrap();
        let mut weak_tracker = SyncTracker::new();
        handle_apply_setting(
            &mut weak_sync,
            None,
            &mut weak_tracker,
            "rpc-allow-origin-all",
            Some("true"),
            &sink,
        )
        .await
        .unwrap();
        let upgraded = weak_sync.get("rpc-secret").unwrap();
        assert_eq!(upgraded.len(), 24);
        assert_ne!(upgraded, "short");
    }
}
