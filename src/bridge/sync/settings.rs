//! Diff-based settings projection from `aria2.conf` key-value map onto Slint grouped structs.

use std::collections::BTreeMap;

use fluxdl::config_sync::schema::{FILE_ALLOCATION_VALUES, LOG_LEVEL_VALUES};
use slint::SharedString;

use crate::ui_gen::MainWindow;

const DEFAULT_LOG_LEVEL_INDEX: i32 = 3; // "warn"

pub fn apply_settings_to_window(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    apply_download_settings(win, values, prev);
    apply_speed_and_network_settings(win, values, prev);
    apply_bt_rpc_and_advanced_settings(win, values, prev);
    if prev.is_none() {
        win.invoke_reset_settings_validation();
    }
}

fn setting_changed(
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) -> bool {
    match prev {
        None => true,
        Some(old) => old.get(key) != values.get(key),
    }
}

fn patch_str(
    target: &mut SharedString,
    dirty: &mut bool,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) {
    if setting_changed(values, prev, key)
        && let Some(v) = values.get(key)
    {
        *target = SharedString::from(v.as_str());
        *dirty = true;
    }
}

fn patch_bool(
    target: &mut bool,
    dirty: &mut bool,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) {
    if setting_changed(values, prev, key)
        && let Some(v) = values.get(key)
    {
        *target = v == "true";
        *dirty = true;
    }
}

fn patch_i32(
    target: &mut i32,
    dirty: &mut bool,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
    key: &'static str,
) {
    if setting_changed(values, prev, key)
        && let Some(v) = parse_i32(values, key)
    {
        *target = v;
        *dirty = true;
    }
}

fn apply_download_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut dl = win.get_dl_settings();
    let mut dirty = false;
    patch_str(&mut dl.dir, &mut dirty, values, prev, "dir");
    patch_i32(
        &mut dl.max_concurrent,
        &mut dirty,
        values,
        prev,
        "max-concurrent-downloads",
    );
    patch_i32(
        &mut dl.max_conn_per_server,
        &mut dirty,
        values,
        prev,
        "max-connection-per-server",
    );
    patch_i32(&mut dl.split, &mut dirty, values, prev, "split");
    patch_bool(&mut dl.continue_dl, &mut dirty, values, prev, "continue");
    patch_bool(
        &mut dl.auto_rename,
        &mut dirty,
        values,
        prev,
        "auto-file-renaming",
    );
    patch_bool(
        &mut dl.allow_overwrite,
        &mut dirty,
        values,
        prev,
        "allow-overwrite",
    );
    if setting_changed(values, prev, "file-allocation")
        && let Some(v) = values.get("file-allocation")
    {
        dl.file_alloc_index = enum_index(FILE_ALLOCATION_VALUES, v, 0);
        dirty = true;
    }
    patch_str(&mut dl.disk_cache, &mut dirty, values, prev, "disk-cache");
    patch_bool(
        &mut dl.check_integrity,
        &mut dirty,
        values,
        prev,
        "check-integrity",
    );
    if dirty {
        win.set_dl_settings(dl);
    }
}

fn apply_speed_and_network_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    apply_speed_settings(win, values, prev);
    apply_network_settings(win, values, prev);
}

fn apply_speed_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut spd = win.get_speed_settings();
    let mut dirty = false;
    patch_str(
        &mut spd.down_limit,
        &mut dirty,
        values,
        prev,
        "max-overall-download-limit",
    );
    patch_str(
        &mut spd.up_limit,
        &mut dirty,
        values,
        prev,
        "max-overall-upload-limit",
    );
    patch_str(
        &mut spd.task_down_limit,
        &mut dirty,
        values,
        prev,
        "max-download-limit",
    );
    patch_str(
        &mut spd.task_up_limit,
        &mut dirty,
        values,
        prev,
        "max-upload-limit",
    );
    patch_str(
        &mut spd.lowest_speed,
        &mut dirty,
        values,
        prev,
        "lowest-speed-limit",
    );
    if dirty {
        win.set_speed_settings(spd);
    }
}

fn apply_network_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut net = win.get_net_settings();
    let mut dirty = false;
    if setting_changed(values, prev, "all-proxy") {
        net.proxy = SharedString::from(opt_str(values, "all-proxy"));
        dirty = true;
    }
    if setting_changed(values, prev, "no-proxy") {
        net.no_proxy = SharedString::from(opt_str(values, "no-proxy"));
        dirty = true;
    }
    if setting_changed(values, prev, "user-agent") {
        net.user_agent = SharedString::from(opt_str(values, "user-agent"));
        dirty = true;
    }
    patch_i32(&mut net.timeout, &mut dirty, values, prev, "timeout");
    patch_i32(&mut net.max_tries, &mut dirty, values, prev, "max-tries");
    patch_i32(&mut net.retry_wait, &mut dirty, values, prev, "retry-wait");
    if dirty {
        win.set_net_settings(net);
    }
}

fn apply_bt_rpc_and_advanced_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    apply_bt_settings(win, values, prev);
    apply_rpc_and_advanced_settings(win, values, prev);
}

fn apply_bt_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut bt = win.get_bt_settings();
    let mut dirty = false;
    patch_str(&mut bt.seed_ratio, &mut dirty, values, prev, "seed-ratio");
    patch_i32(&mut bt.seed_time, &mut dirty, values, prev, "seed-time");
    patch_bool(&mut bt.enable_dht, &mut dirty, values, prev, "enable-dht");
    patch_bool(
        &mut bt.enable_pex,
        &mut dirty,
        values,
        prev,
        "enable-peer-exchange",
    );
    patch_bool(
        &mut bt.enable_lpd,
        &mut dirty,
        values,
        prev,
        "bt-enable-lpd",
    );
    patch_i32(&mut bt.max_peers, &mut dirty, values, prev, "bt-max-peers");
    patch_str(&mut bt.listen_port, &mut dirty, values, prev, "listen-port");
    patch_bool(
        &mut bt.save_metadata,
        &mut dirty,
        values,
        prev,
        "bt-save-metadata",
    );
    patch_bool(
        &mut bt.force_encryption,
        &mut dirty,
        values,
        prev,
        "bt-force-encryption",
    );
    if setting_changed(values, prev, "bt-tracker") {
        bt.tracker = SharedString::from(opt_str(values, "bt-tracker"));
        dirty = true;
    }
    if dirty {
        win.set_bt_settings(bt);
    }
}

fn apply_rpc_and_advanced_settings(
    win: &MainWindow,
    values: &BTreeMap<&'static str, String>,
    prev: Option<&BTreeMap<&'static str, String>>,
) {
    let mut rpc = win.get_rpc_settings();
    let mut rpc_dirty = false;
    patch_str(
        &mut rpc.port,
        &mut rpc_dirty,
        values,
        prev,
        "rpc-listen-port",
    );
    if setting_changed(values, prev, "rpc-secret") {
        rpc.secret = SharedString::from(opt_str(values, "rpc-secret"));
        rpc_dirty = true;
    }
    patch_bool(
        &mut rpc.allow_origin,
        &mut rpc_dirty,
        values,
        prev,
        "rpc-allow-origin-all",
    );
    patch_bool(
        &mut rpc.listen_all,
        &mut rpc_dirty,
        values,
        prev,
        "rpc-listen-all",
    );
    if rpc_dirty {
        win.set_rpc_settings(rpc);
    }
    if setting_changed(values, prev, "save-session-interval")
        && let Some(v) = parse_i32(values, "save-session-interval")
    {
        win.set_setting_save_session_interval(v);
    }
    if setting_changed(values, prev, "log-level")
        && let Some(v) = values.get("log-level")
    {
        let idx = enum_index(LOG_LEVEL_VALUES, v, DEFAULT_LOG_LEVEL_INDEX);
        win.set_setting_log_level_index(idx);
    }
}

fn opt_str<'a>(values: &'a BTreeMap<&'static str, String>, key: &'static str) -> &'a str {
    values.get(key).map_or("", String::as_str)
}

fn parse_i32(values: &BTreeMap<&'static str, String>, key: &'static str) -> Option<i32> {
    values.get(key).and_then(|s| s.parse::<i32>().ok())
}

fn enum_index(options: &[&str], value: &str, fallback: i32) -> i32 {
    options
        .iter()
        .position(|&opt| opt == value)
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_index_maps_known_values_and_falls_back() {
        assert_eq!(enum_index(FILE_ALLOCATION_VALUES, "none", 9), 0);
        assert_eq!(enum_index(FILE_ALLOCATION_VALUES, "falloc", 9), 3);
        assert_eq!(enum_index(FILE_ALLOCATION_VALUES, "unknown", 9), 9);

        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "debug", DEFAULT_LOG_LEVEL_INDEX),
            0
        );
        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "warn", DEFAULT_LOG_LEVEL_INDEX),
            3
        );
        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "error", DEFAULT_LOG_LEVEL_INDEX),
            4
        );
        assert_eq!(
            enum_index(LOG_LEVEL_VALUES, "verbose", DEFAULT_LOG_LEVEL_INDEX),
            3
        );
    }
}
