//! Aria2 setting mutations, quick speed limit controls, RPC helpers, and config file callbacks.

use std::path::Path;
use std::sync::{Arc, Mutex};

use fluxdl::app::command::Command;
use fluxdl::config_sync::schema::{ValueKind, find_ui_setting, validate};
use fluxdl::platform;
use fluxdl::process_manager::generate_secret;
use slint::{ComponentHandle, SharedString, Weak};
use tokio::sync::mpsc::UnboundedSender;

use crate::ui_gen::{MainWindow, NoticeKind};

use super::super::{SharedUiState, lock_unpoisoned, send_cmd};
use super::{show_action_error, spawn_ui_local, update_and_save_prefs};

/// Normalizes a user-entered `bt-tracker` string (comma/newline/semicolon separated) into CSV.
pub(crate) fn normalize_bt_tracker(raw: &str) -> String {
    raw.split([',', '\n', '\r', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn wire_settings_callbacks(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(shared);
        window.on_apply_setting(move |key, val| {
            let k = key.to_string();
            let normalized = if k == "bt-tracker" {
                normalize_bt_tracker(val.as_str())
            } else {
                val.as_str().trim().to_string()
            };
            let is_optional_text = find_ui_setting(&k).is_some_and(|spec| {
                matches!(
                    spec.kind,
                    ValueKind::Proxy | ValueKind::Secret | ValueKind::Text
                )
            });
            let value = (!(is_optional_text && normalized.is_empty())).then_some(normalized);

            // Skip redundant RPC/file writes when focus-lost fires without an actual value change.
            let unchanged = {
                let guard = lock_unpoisoned(&state);
                let current = guard.last_settings.get(k.as_str()).map(String::as_str);
                match (value.as_deref(), current) {
                    (None, None | Some("")) => true,
                    (Some(next), Some(prev)) => next == prev,
                    _ => false,
                }
            };
            if unchanged {
                return;
            }
            send_cmd(&tx, Command::ApplySetting { key: k, value });
        });
    }
    wire_quick_settings_actions(window, cmd_tx);
}

fn wire_quick_settings_actions(window: &MainWindow, cmd_tx: &UnboundedSender<Command>) {
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_quick_set_down_limit(move |limit| {
            dispatch_quick_speed_limit(
                &weak,
                &tx,
                limit.as_str(),
                "max-overall-download-limit",
                Command::QuickSetDownLimit,
            );
        });
    }
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_quick_set_up_limit(move |limit| {
            dispatch_quick_speed_limit(
                &weak,
                &tx,
                limit.as_str(),
                "max-overall-upload-limit",
                Command::QuickSetUpLimit,
            );
        });
    }
    {
        let weak = window.as_weak();
        let tx = cmd_tx.clone();
        window.on_generate_rpc_secret(move || match generate_secret() {
            Ok(full_hex) => {
                let token: String = full_hex.chars().take(24).collect();
                send_cmd(
                    &tx,
                    Command::ApplySetting {
                        key: "rpc-secret".to_string(),
                        value: Some(token),
                    },
                );
            }
            Err(err) => show_action_error(&weak, &err.to_string()),
        });
    }
    let tx = cmd_tx.clone();
    window.on_enable_browser_integration(move || send_cmd(&tx, Command::EnableBrowserIntegration));
    let tx = cmd_tx.clone();
    window.on_update_public_trackers(move || send_cmd(&tx, Command::UpdatePublicTrackers));
}

fn dispatch_quick_speed_limit(
    weak: &Weak<MainWindow>,
    tx: &UnboundedSender<Command>,
    raw: &str,
    setting_key: &str,
    make_cmd: fn(String) -> Command,
) {
    let val = raw.trim().to_string();
    if validate(&ValueKind::Speed, &val).is_err() {
        if let Some(win) = weak.upgrade() {
            win.invoke_show_toast(
                NoticeKind::InvalidSetting,
                SharedString::from(setting_key),
                0,
            );
        }
        return;
    }
    send_cmd(tx, make_cmd(val));
}

pub(super) fn wire_config_callbacks(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_open_conf(move || {
            let path = lock_unpoisoned(&state).active_conf_path.clone();
            if let Err(err) = platform::open_in_editor(&path) {
                show_action_error(&weak, &err.to_string());
            }
        });
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_open_conf_dir(move || {
            let path = lock_unpoisoned(&state).active_conf_path.clone();
            if let Err(err) = platform::reveal_in_folder(&path) {
                show_action_error(&weak, &err.to_string());
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(shared);
        window.on_pick_conf_path(move || {
            let tx = tx.clone();
            let state = Arc::clone(&state);
            spawn_ui_local(async move {
                let mut dialog =
                    rfd::AsyncFileDialog::new().add_filter("aria2 config", &["conf", "txt"]);
                let start_dir = lock_unpoisoned(&state)
                    .active_conf_path
                    .parent()
                    .map(Path::to_path_buf);
                if let Some(dir) = start_dir
                    && dir.is_dir()
                {
                    dialog = dialog.set_directory(dir);
                }
                if let Some(handle) = dialog.pick_file().await {
                    let chosen = handle.path().to_path_buf();
                    update_and_save_prefs(&state, &tx, |p| p.conf_path = Some(chosen.clone()));
                    send_cmd(&tx, Command::SwitchConfPath(Some(chosen)));
                }
            });
        });
    }
    {
        let tx = cmd_tx.clone();
        let state = Arc::clone(shared);
        window.on_reset_conf_path(move || {
            update_and_save_prefs(&state, &tx, |p| p.conf_path = None);
            send_cmd(&tx, Command::SwitchConfPath(None));
        });
    }
    let tx = cmd_tx.clone();
    window.on_reload_conf(move || send_cmd(&tx, Command::ReloadConfig));
    let tx = cmd_tx.clone();
    window.on_restart_backend(move || send_cmd(&tx, Command::RestartBackend));
}

#[cfg(test)]
mod tests {
    use super::normalize_bt_tracker;

    #[test]
    fn normalize_bt_tracker_handles_mixed_delimiters_and_whitespace() {
        let raw = "  udp://a.example:1337/announce ;\n\r\n  http://b.example/announce, , udp://c.example:80/announce  ";
        assert_eq!(
            normalize_bt_tracker(raw),
            "udp://a.example:1337/announce,http://b.example/announce,udp://c.example:80/announce"
        );
        assert_eq!(normalize_bt_tracker("  ,\n ; \r\n "), "");
    }
}
