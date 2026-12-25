//! UI preference, autostart, software update, power-action, and language callbacks.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fluxdl::app::command::Command;
use fluxdl::app::prefs::{AfterAllDone, Lang, ThemeMode, UpdateMode};
use fluxdl::platform;
use fluxdl::view::settings_search::search_settings;
use slint::{ComponentHandle, SharedString};
use tokio::sync::mpsc::UnboundedSender;

use crate::bridge_sync::set_settings_search_results;
use crate::tray::{SystemTray, format_tray_tooltip};
use crate::ui_gen::{MainWindow, NoticeKind};

use super::super::{SharedUiState, apply_bundled_language, lock_unpoisoned, send_cmd};
use super::{show_action_error, update_and_save_prefs};

pub(super) fn wire_preference_callbacks(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    exe_path: PathBuf,
    shared: &Arc<Mutex<SharedUiState>>,
    tray: &Arc<Mutex<Option<SystemTray>>>,
) {
    wire_bool_and_enum_prefs(window, cmd_tx, shared);
    wire_autostart_update_and_shutdown(window, cmd_tx, exe_path, shared);
    wire_language_callback(window, cmd_tx, shared, tray);
}

fn wire_bool_and_enum_prefs(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_close_to_tray(move |v| {
        update_and_save_prefs(&state, &tx, |p| p.close_to_tray = v);
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_notify_complete(move |v| {
        update_and_save_prefs(&state, &tx, |p| p.notify_on_complete = v);
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_clipboard_prefill(move |v| {
        update_and_save_prefs(&state, &tx, |p| p.clipboard_prefill = v);
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_watch_clipboard(move |enabled| {
        let current_clip = if enabled {
            platform::read_clipboard_text()
        } else {
            None
        };
        let maybe_updated = {
            let mut g = lock_unpoisoned(&state);
            let changed = g.prefs.watch_clipboard != enabled;
            g.prefs.watch_clipboard = enabled;
            // Snapshot current clipboard when enabling so stale links do not pop up immediately.
            g.last_seen_clipboard = current_clip;
            changed.then(|| g.prefs.clone())
        };
        crate::sync_clipboard_monitor(enabled);
        if let Some(updated) = maybe_updated {
            send_cmd(&tx, Command::SavePrefs(updated));
        }
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_default_delete_files(move |v| {
        update_and_save_prefs(&state, &tx, |p| p.default_delete_files = v);
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_after_all_done(move |idx| {
        update_and_save_prefs(&state, &tx, |p| {
            p.after_all_done = AfterAllDone::from_index(idx);
        });
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_update_mode(move |idx| {
        update_and_save_prefs(&state, &tx, |p| {
            p.update_mode = UpdateMode::from_index(idx);
        });
    });
    let (tx, state) = (cmd_tx.clone(), Arc::clone(shared));
    window.on_set_theme_mode(move |idx| {
        update_and_save_prefs(&state, &tx, |p| p.theme = ThemeMode::from_index(idx));
    });
}

fn wire_autostart_update_and_shutdown(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    exe_path: PathBuf,
    shared: &Arc<Mutex<SharedUiState>>,
) {
    {
        let weak = window.as_weak();
        window.on_set_autostart(move |enabled| {
            if let Err(err) = platform::set_autostart(enabled, &exe_path) {
                if let Some(win) = weak.upgrade() {
                    let mut p = win.get_prefs();
                    p.autostart = platform::is_autostart_enabled();
                    win.set_prefs(p);
                }
                show_action_error(&weak, &err.to_string());
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_check_for_updates(move || {
            send_cmd(
                &tx,
                Command::CheckForUpdates {
                    manual: true,
                    auto_install: false,
                },
            );
        });
    }
    {
        let tx = cmd_tx.clone();
        window.on_install_update(move || send_cmd(&tx, Command::InstallUpdate));
    }
    {
        let weak = window.as_weak();
        let state = Arc::clone(shared);
        window.on_cancel_shutdown(move || match platform::cancel_scheduled_shutdown() {
            Ok(()) => {
                lock_unpoisoned(&state).shutdown_pending = false;
                if let Some(win) = weak.upgrade() {
                    win.set_shutdown_pending(false);
                    win.invoke_show_toast(NoticeKind::ShutdownCancelled, SharedString::new(), 0);
                }
            }
            Err(err) => show_action_error(&weak, &err.to_string()),
        });
    }
}

fn wire_language_callback(
    window: &MainWindow,
    cmd_tx: &UnboundedSender<Command>,
    shared: &Arc<Mutex<SharedUiState>>,
    tray: &Arc<Mutex<Option<SystemTray>>>,
) {
    let weak = window.as_weak();
    let tx = cmd_tx.clone();
    let state = Arc::clone(shared);
    let tray_ref = Arc::clone(tray);
    window.on_set_language(move |idx| {
        let lang = Lang::from_index(idx);
        apply_bundled_language(lang);
        let (maybe_updated, stat, settings_q) = {
            let mut g = lock_unpoisoned(&state);
            let changed = g.prefs.language != lang;
            g.prefs.language = lang;
            (
                changed.then(|| g.prefs.clone()),
                g.last_stat.clone(),
                g.settings_search_query.clone(),
            )
        };
        if let Ok(t) = tray_ref.lock()
            && let Some(tr) = t.as_ref()
        {
            tr.set_language(lang);
            let tip = format_tray_tooltip(lang, &stat.down_speed, stat.num_active);
            tr.set_tooltip(&tip);
        }
        if !settings_q.is_empty()
            && let Some(win) = weak.upgrade()
        {
            set_settings_search_results(&win, search_settings(&settings_q, lang, 8));
        }
        if let Some(updated) = maybe_updated {
            send_cmd(&tx, Command::SavePrefs(updated));
        }
    });
}
