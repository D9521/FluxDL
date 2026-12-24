//! Commands sent from the UI thread to the background controller actor.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use crate::config_sync::schema::{ValueKind, validate};

use super::prefs::UiPrefs;

/// Optional per-task overrides supplied from the New Task dialog's Advanced section.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskOptions {
    /// Custom output filename (`out`), applied only when submitting a single URL.
    pub out: Option<String>,
    /// HTTP Referer header (`referer`).
    pub referer: Option<String>,
    /// Cookie header string (transmitted via `header: ["Cookie: ..."]`).
    pub cookie: Option<String>,
    /// Per-task proxy address (`all-proxy`).
    pub all_proxy: Option<String>,
    /// Per-task max connections per server (`max-connection-per-server`, 1–16).
    pub max_connection_per_server: Option<String>,
}

impl TaskOptions {
    /// Validates and builds the aria2 JSON-RPC options map for `addUri` / `addTorrent`.
    ///
    /// # Errors
    ///
    /// Returns a human-readable validation error if any provided option contains invalid
    /// characters, path traversal sequences, or out-of-range values.
    pub fn build_aria2_options(
        &self,
        dir: Option<&str>,
        allow_out: bool,
    ) -> Result<Option<BTreeMap<String, Value>>, String> {
        let mut map = BTreeMap::new();

        if let Some(d) = trimmed_non_empty(dir) {
            if d.chars().any(char::is_control) {
                return Err("dir contains control characters".to_string());
            }
            map.insert("dir".to_string(), Value::String(d.to_string()));
        }

        if allow_out && let Some(out) = trimmed_non_empty(self.out.as_deref()) {
            if !is_valid_custom_filename(out) {
                return Err("invalid custom filename".to_string());
            }
            map.insert("out".to_string(), Value::String(out.to_string()));
        }

        if let Some(referer) = trimmed_non_empty(self.referer.as_deref()) {
            if referer.chars().any(char::is_control) {
                return Err("invalid referer".to_string());
            }
            map.insert("referer".to_string(), Value::String(referer.to_string()));
        }

        if let Some(cookie) = trimmed_non_empty(self.cookie.as_deref()) {
            if cookie.chars().any(char::is_control) {
                return Err("invalid cookie".to_string());
            }
            let has_prefix = cookie
                .as_bytes()
                .get(..7)
                .is_some_and(|head| head.eq_ignore_ascii_case(b"cookie:"));
            let header_val = if has_prefix {
                cookie.to_string()
            } else {
                format!("Cookie: {cookie}")
            };
            map.insert(
                "header".to_string(),
                Value::Array(vec![Value::String(header_val)]),
            );
        }

        if let Some(proxy) = trimmed_non_empty(self.all_proxy.as_deref()) {
            validate(&ValueKind::Proxy, proxy).map_err(|e| format!("all-proxy: {e}"))?;
            map.insert("all-proxy".to_string(), Value::String(proxy.to_string()));
        }

        if let Some(max_conn) = trimmed_non_empty(self.max_connection_per_server.as_deref()) {
            validate(&ValueKind::Int { min: 1, max: 16 }, max_conn)
                .map_err(|e| format!("max-connection-per-server: {e}"))?;
            map.insert(
                "max-connection-per-server".to_string(),
                Value::String(max_conn.to_string()),
            );
        }

        Ok((!map.is_empty()).then_some(map))
    }
}

fn trimmed_non_empty(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn is_valid_custom_filename(out: &str) -> bool {
    !out.chars().any(char::is_control)
        && !out.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && out != "."
        && !out.contains("..")
}

/// Asynchronous command issued by the UI layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    AddUris {
        uris: Vec<String>,
        dir: Option<String>,
        options: TaskOptions,
    },
    AddTorrent {
        path: PathBuf,
        dir: Option<String>,
        options: TaskOptions,
    },
    Pause(String),
    Resume(String),
    /// Retries a failed task by re-submitting its original URI(s) and directory.
    Retry(String),
    /// Retries all failed tasks in the stopped list.
    RetryAllFailed,
    /// Removes all failed download results without deleting local files.
    ClearFailed,
    /// Moves a waiting/paused task to the front of the download queue (`POS_SET`, 0).
    PrioritizeTask(String),
    /// On-demand detail lookup (`tellStatus` + `getFiles`) for the Task Detail dialog.
    FetchTaskDetail(String),
    /// Applies selective file download (`select-file`) for a multi-file task.
    SelectTaskFiles {
        gid: String,
        selected_indices: Vec<u64>,
    },
    Remove {
        gid: String,
        delete_files: bool,
    },
    /// Clears all completed download records from aria2 without deleting local files.
    ClearCompleted,
    /// Pauses multiple selected tasks in a single batch.
    BatchPause(Vec<String>),
    /// Resumes multiple selected tasks in a single batch.
    BatchResume(Vec<String>),
    /// Removes multiple selected tasks (optionally deleting local files).
    BatchRemove {
        gids: Vec<String>,
        delete_files: bool,
    },
    PauseAll,
    ResumeAll,
    /// Applies a single whitelisted setting change (`None` comments out / unsets the key).
    ApplySetting {
        key: String,
        value: Option<String>,
    },
    /// Applies `max-overall-download-limit` from the quick throttle popup and emits
    /// [`super::event::Notice::SpeedLimitChanged`] only after persistence succeeds.
    QuickSetDownLimit(String),
    /// Applies `max-overall-upload-limit` from the quick throttle popup and emits
    /// [`super::event::Notice::UploadSpeedLimitChanged`] only after persistence succeeds.
    QuickSetUpLimit(String),
    /// One-click browser RPC wizard: enables CORS and ensures a fixed 24-char secret.
    EnableBrowserIntegration,
    /// Downloads public `BitTorrent` trackers via managed `aria2c` and updates `bt-tracker`.
    UpdatePublicTrackers,
    /// Checks GitHub Releases (`D9521/FluxDL`) for a newer version.
    CheckForUpdates {
        manual: bool,
        auto_install: bool,
    },
    /// Downloads (if not already staged) and applies the latest GitHub Release update.
    InstallUpdate,
    /// Force-reloads `aria2.conf` from disk regardless of cached content.
    ReloadConfig,
    /// Switches to a custom `aria2.conf` path (`None` resets to the default data directory path).
    SwitchConfPath(Option<PathBuf>),
    /// Gracefully stops and restarts the managed `aria2c` backend.
    RestartBackend,
    /// Persists UI-only preferences (`ui.ini`).
    SavePrefs(UiPrefs),
    /// Informs the controller whether a GUI window is currently visible so background polling
    /// can skip UI snapshot allocations and lengthen idle intervals while in the tray.
    SetUiVisible(bool),
    /// Triggers an immediate poll refresh.
    RefreshNow,
    /// Gracefully shuts down the backend and emits [`super::event::UiEvent::ShutdownComplete`].
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_options_builds_valid_aria2_map_and_rejects_invalid_values() {
        let opts = TaskOptions {
            out: Some("custom.zip".into()),
            referer: Some("https://example.com/page".into()),
            cookie: Some("session=abc; theme=dark".into()),
            all_proxy: Some("http://127.0.0.1:7890".into()),
            max_connection_per_server: Some("8".into()),
        };

        let map = opts
            .build_aria2_options(Some(r"D:\Downloads"), true)
            .unwrap()
            .unwrap();
        assert_eq!(map.get("dir"), Some(&Value::String(r"D:\Downloads".into())));
        assert_eq!(map.get("out"), Some(&Value::String("custom.zip".into())));
        assert_eq!(
            map.get("referer"),
            Some(&Value::String("https://example.com/page".into()))
        );
        assert_eq!(
            map.get("header"),
            Some(&Value::Array(vec![Value::String(
                "Cookie: session=abc; theme=dark".into()
            )]))
        );
        assert_eq!(
            map.get("all-proxy"),
            Some(&Value::String("http://127.0.0.1:7890".into()))
        );
        assert_eq!(
            map.get("max-connection-per-server"),
            Some(&Value::String("8".into()))
        );

        // Multi-URL suppresses `out`.
        let multi = opts.build_aria2_options(None, false).unwrap().unwrap();
        assert!(!multi.contains_key("out"));

        // Path traversal in `out` is rejected.
        let bad_out = TaskOptions {
            out: Some("../evil.exe".into()),
            ..TaskOptions::default()
        };
        assert!(bad_out.build_aria2_options(None, true).is_err());

        // Invalid proxy or out-of-range connections are rejected.
        let bad_proxy = TaskOptions {
            all_proxy: Some("socks5://127.0.0.1:1080".into()),
            ..TaskOptions::default()
        };
        assert!(bad_proxy.build_aria2_options(None, true).is_err());

        let bad_conn = TaskOptions {
            max_connection_per_server: Some("32".into()),
            ..TaskOptions::default()
        };
        assert!(bad_conn.build_aria2_options(None, true).is_err());
    }

    #[test]
    fn task_options_handles_multibyte_utf8_cookie_and_rejects_windows_colon_out() {
        // Multi-byte UTF-8 where byte index 7 falls mid-codepoint must never panic.
        let utf8_cookie = TaskOptions {
            cookie: Some("名稱=中文值".into()),
            ..TaskOptions::default()
        };
        let map = utf8_cookie
            .build_aria2_options(None, true)
            .unwrap()
            .unwrap();
        assert_eq!(
            map.get("header"),
            Some(&Value::Array(vec![Value::String(
                "Cookie: 名稱=中文值".into()
            )]))
        );

        // Windows drive-relative path and NTFS alternate data stream syntax must be rejected.
        for bad in ["D:evil.exe", "file.txt:ads", "bad*name.zip"] {
            let opts = TaskOptions {
                out: Some(bad.into()),
                ..TaskOptions::default()
            };
            assert!(
                opts.build_aria2_options(None, true).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }
}
