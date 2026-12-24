//! Typed aria2 JSON-RPC methods and `poll_snapshot` multicall helper.

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::{Value, json};

use super::types::{DownloadStatus, FileEntry, GlobalStat, Snapshot, VersionInfo};
use super::{Aria2Rpc, RpcError};

/// Maximum waiting/stopped entries requested per `poll_snapshot` tick.
const MAX_SNAPSHOT_ITEMS: usize = 1000;

/// Task fields requested in `poll_snapshot` to keep payloads small and predictable.
pub const TASK_KEYS: &[&str] = &[
    "gid",
    "status",
    "totalLength",
    "completedLength",
    "uploadLength",
    "downloadSpeed",
    "uploadSpeed",
    "connections",
    "errorCode",
    "errorMessage",
    "dir",
    "files",
    "bittorrent",
    "infoHash",
    "numSeeders",
    "seeder",
];

impl Aria2Rpc {
    /// Calls `aria2.getVersion`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn get_version(&mut self) -> Result<VersionInfo, RpcError> {
        self.call("aria2.getVersion", vec![]).await
    }

    /// Calls `aria2.addUri` with one or more mirror URIs and optional per-download options.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn add_uri(
        &mut self,
        uris: Vec<String>,
        options: Option<BTreeMap<String, String>>,
    ) -> Result<String, RpcError> {
        self.add_uri_with_values(uris, map_string_options(options))
            .await
    }

    /// Calls `aria2.addUri` with typed JSON option values (e.g. `header: ["Cookie: ..."]`).
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn add_uri_with_values(
        &mut self,
        uris: Vec<String>,
        options: Option<BTreeMap<String, Value>>,
    ) -> Result<String, RpcError> {
        let mut params = vec![json!(uris)];
        if let Some(opts) = options
            && !opts.is_empty()
        {
            params.push(json!(opts));
        }
        self.call("aria2.addUri", params).await
    }

    /// Calls `aria2.addTorrent` with base64-encoded `.torrent` bytes and optional options.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn add_torrent(
        &mut self,
        torrent_bytes: &[u8],
        options: Option<BTreeMap<String, String>>,
    ) -> Result<String, RpcError> {
        self.add_torrent_with_values(torrent_bytes, map_string_options(options))
            .await
    }

    /// Calls `aria2.addTorrent` with typed JSON option values.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn add_torrent_with_values(
        &mut self,
        torrent_bytes: &[u8],
        options: Option<BTreeMap<String, Value>>,
    ) -> Result<String, RpcError> {
        let encoded = BASE64_STANDARD.encode(torrent_bytes);
        let mut params = vec![Value::String(encoded)];
        if let Some(opts) = options
            && !opts.is_empty()
        {
            params.push(Value::Array(Vec::new()));
            params.push(json!(opts));
        }
        self.call("aria2.addTorrent", params).await
    }

    /// Calls `aria2.pause`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn pause(&mut self, gid: &str) -> Result<String, RpcError> {
        self.call("aria2.pause", vec![json!(gid)]).await
    }

    /// Calls `aria2.unpause`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn unpause(&mut self, gid: &str) -> Result<String, RpcError> {
        self.call("aria2.unpause", vec![json!(gid)]).await
    }

    /// Calls `aria2.forcePause`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn force_pause(&mut self, gid: &str) -> Result<String, RpcError> {
        self.call("aria2.forcePause", vec![json!(gid)]).await
    }

    /// Calls `aria2.pauseAll`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn pause_all(&mut self) -> Result<String, RpcError> {
        self.call("aria2.pauseAll", vec![]).await
    }

    /// Calls `aria2.unpauseAll`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn unpause_all(&mut self) -> Result<String, RpcError> {
        self.call("aria2.unpauseAll", vec![]).await
    }

    /// Calls `aria2.remove`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn remove(&mut self, gid: &str) -> Result<String, RpcError> {
        self.call("aria2.remove", vec![json!(gid)]).await
    }

    /// Calls `aria2.forceRemove`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn force_remove(&mut self, gid: &str) -> Result<String, RpcError> {
        self.call("aria2.forceRemove", vec![json!(gid)]).await
    }

    /// Calls `aria2.removeDownloadResult`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn remove_download_result(&mut self, gid: &str) -> Result<String, RpcError> {
        self.call("aria2.removeDownloadResult", vec![json!(gid)])
            .await
    }

    /// Calls `aria2.purgeDownloadResult`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn purge_download_result(&mut self) -> Result<String, RpcError> {
        self.call("aria2.purgeDownloadResult", vec![]).await
    }

    /// Calls `aria2.tellStatus` for `gid` with optional field filter `keys`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn tell_status(
        &mut self,
        gid: &str,
        keys: Option<&[&str]>,
    ) -> Result<DownloadStatus, RpcError> {
        let mut params = vec![json!(gid)];
        if let Some(k) = keys {
            params.push(json!(k));
        }
        self.call("aria2.tellStatus", params).await
    }

    /// Calls `aria2.getFiles` for `gid`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call or response decoding fails.
    pub async fn get_files(&mut self, gid: &str) -> Result<Vec<FileEntry>, RpcError> {
        self.call("aria2.getFiles", vec![json!(gid)]).await
    }

    /// Calls `aria2.changePosition` for `gid` (e.g. `pos = 0, how = "POS_SET"` to move to queue front).
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn change_position(
        &mut self,
        gid: &str,
        pos: i64,
        how: &str,
    ) -> Result<i64, RpcError> {
        self.call(
            "aria2.changePosition",
            vec![json!(gid), json!(pos), json!(how)],
        )
        .await
    }

    /// Calls `aria2.changeOption` to update per-download options (e.g. `select-file`).
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn change_option(
        &mut self,
        gid: &str,
        options: &BTreeMap<String, String>,
    ) -> Result<String, RpcError> {
        self.call("aria2.changeOption", vec![json!(gid), json!(options)])
            .await
    }

    /// Calls `aria2.getGlobalOption`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn get_global_option(&mut self) -> Result<BTreeMap<String, String>, RpcError> {
        self.call("aria2.getGlobalOption", vec![]).await
    }

    /// Calls `aria2.changeGlobalOption`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn change_global_option(
        &mut self,
        options: &BTreeMap<String, String>,
    ) -> Result<String, RpcError> {
        self.call("aria2.changeGlobalOption", vec![json!(options)])
            .await
    }

    /// Calls `aria2.shutdown`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn shutdown(&mut self) -> Result<String, RpcError> {
        self.call("aria2.shutdown", vec![]).await
    }

    /// Calls `aria2.forceShutdown`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn force_shutdown(&mut self) -> Result<String, RpcError> {
        self.call("aria2.forceShutdown", vec![]).await
    }

    /// Calls `aria2.saveSession`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the RPC call fails.
    pub async fn save_session(&mut self) -> Result<String, RpcError> {
        self.call("aria2.saveSession", vec![]).await
    }

    /// Fetches global statistics plus active, waiting, and stopped tasks in a single `system.multicall`.
    ///
    /// # Errors
    /// Returns [`RpcError`] if the multicall or any sub-call fails.
    pub async fn poll_snapshot(&mut self) -> Result<Snapshot, RpcError> {
        let keys = json!(TASK_KEYS);
        let calls = vec![
            ("aria2.getGlobalStat", vec![]),
            ("aria2.tellActive", vec![keys.clone()]),
            (
                "aria2.tellWaiting",
                vec![json!(0), json!(MAX_SNAPSHOT_ITEMS), keys.clone()],
            ),
            (
                "aria2.tellStopped",
                vec![json!(0), json!(MAX_SNAPSHOT_ITEMS), keys],
            ),
        ];

        let mut iter = self.multicall(calls).await?.into_iter();
        let global_stat = decode_subcall::<GlobalStat>(iter.next())?;
        let active = decode_subcall::<Vec<DownloadStatus>>(iter.next())?;
        let waiting = decode_subcall::<Vec<DownloadStatus>>(iter.next())?;
        let stopped = decode_subcall::<Vec<DownloadStatus>>(iter.next())?;

        Ok(Snapshot {
            global_stat,
            active,
            waiting,
            stopped,
        })
    }
}

fn map_string_options(
    options: Option<BTreeMap<String, String>>,
) -> Option<BTreeMap<String, Value>> {
    options.map(|opts| {
        opts.into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect()
    })
}

fn decode_subcall<T: serde::de::DeserializeOwned>(
    item: Option<Result<Value, RpcError>>,
) -> Result<T, RpcError> {
    let val = item.ok_or_else(|| RpcError::Decode("missing multicall entry".into()))??;
    serde_json::from_value(val).map_err(|err| RpcError::Decode(err.to_string()))
}
