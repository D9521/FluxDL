//! Serde data models and helpers for aria2 JSON-RPC responses.

use serde::{Deserialize, Deserializer};

/// Version information returned by `aria2.getVersion`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub version: String,
    #[serde(default)]
    pub enabled_features: Vec<String>,
}

/// Global throughput and task count statistics from `aria2.getGlobalStat`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalStat {
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub download_speed: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub upload_speed: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub num_active: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub num_waiting: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub num_stopped: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub num_stopped_total: u64,
}

/// Lifecycle status of an aria2 download task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Active,
    Waiting,
    Paused,
    Error,
    Complete,
    Removed,
}

/// Detailed status of a single download task from `tellStatus` / `tellActive` / `tellWaiting` / `tellStopped`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadStatus {
    pub gid: String,
    pub status: TaskStatus,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub total_length: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub completed_length: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub upload_length: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub download_speed: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub upload_speed: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub connections: u64,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub files: Vec<FileEntry>,
    #[serde(default)]
    pub bittorrent: Option<BtInfo>,
    #[serde(default)]
    pub info_hash: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_u64_from_str")]
    pub num_seeders: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_opt_bool_from_str")]
    pub seeder: Option<bool>,
}

/// File entry inside a download task.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub index: u64,
    #[serde(default)]
    pub path: String,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub length: u64,
    #[serde(default, deserialize_with = "deserialize_u64_from_str")]
    pub completed_length: u64,
    #[serde(
        default = "default_true",
        deserialize_with = "deserialize_bool_from_str"
    )]
    pub selected: bool,
    #[serde(default)]
    pub uris: Vec<UriEntry>,
}

/// URI entry associated with a file inside aria2.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UriEntry {
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub status: String,
}

/// `BitTorrent` metadata attached to a download task.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BtInfo {
    #[serde(default)]
    pub info: Option<BtMetaInfo>,
    #[serde(default)]
    pub mode: Option<String>,
}

/// Inner `bittorrent.info` block containing the torrent name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BtMetaInfo {
    #[serde(default)]
    pub name: Option<String>,
}

/// Combined state snapshot returned by [`super::Aria2Rpc::poll_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub global_stat: GlobalStat,
    pub active: Vec<DownloadStatus>,
    pub waiting: Vec<DownloadStatus>,
    pub stopped: Vec<DownloadStatus>,
}

impl DownloadStatus {
    /// Derives a user-friendly display name using priority:
    /// BT info name -> first file basename -> last segment of first URI -> gid.
    #[must_use]
    pub fn display_name(&self) -> String {
        if let Some(name) = self
            .bittorrent
            .as_ref()
            .and_then(|bt| bt.info.as_ref())
            .and_then(|info| info.name.as_deref())
            .filter(|s| !s.is_empty())
        {
            return name.to_string();
        }

        if let Some(file_name) = self
            .files
            .first()
            .map(|f| f.path.as_str())
            .filter(|p| !p.is_empty())
            .and_then(extract_basename)
        {
            return file_name.to_string();
        }

        if let Some(uri_name) = self
            .files
            .first()
            .and_then(|f| f.uris.first())
            .map(|u| u.uri.as_str())
            .and_then(extract_uri_filename)
        {
            return uri_name.to_string();
        }

        self.gid.clone()
    }

    /// Computes normalized download progress in `[0.0, 1.0]`.
    #[must_use]
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "progress ratio is normalized to [0.0, 1.0] for UI display"
    )]
    pub fn progress(&self) -> f32 {
        if self.total_length == 0 {
            return if self.status == TaskStatus::Complete {
                1.0
            } else {
                0.0
            };
        }
        (self.completed_length as f64 / self.total_length as f64).clamp(0.0, 1.0) as f32
    }

    /// Estimates remaining download seconds, or `None` when speed or total size is unknown.
    #[must_use]
    pub fn eta_secs(&self) -> Option<u64> {
        if self.download_speed == 0 || self.total_length == 0 {
            return None;
        }
        if self.completed_length >= self.total_length {
            return Some(0);
        }
        let remaining = self.total_length - self.completed_length;
        Some(remaining / self.download_speed)
    }

    /// Returns `true` when this task is fetching magnet metadata prior to actual torrent download.
    #[must_use]
    pub fn is_bt_metadata(&self) -> bool {
        let missing_bt_info = self
            .bittorrent
            .as_ref()
            .and_then(|bt| bt.info.as_ref())
            .is_none();
        let has_bt_marker =
            self.info_hash.as_deref().is_some_and(|h| !h.is_empty()) || self.bittorrent.is_some();
        let has_metadata_path = self
            .files
            .first()
            .is_some_and(|f| f.path.starts_with("[METADATA]"));
        (has_bt_marker && missing_bt_info) || has_metadata_path
    }
}

fn extract_basename(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\']).find(|seg| !seg.is_empty())
}

fn extract_uri_filename(uri: &str) -> Option<&str> {
    let clean = uri.split(['?', '#']).next().unwrap_or(uri);
    let path_part = if let Some((_scheme, after_scheme)) = clean.split_once("://") {
        after_scheme.split_once('/')?.1
    } else {
        // Reject scheme-only URIs such as `magnet:` that have no path component.
        if clean.contains(':') {
            return None;
        }
        clean
    };
    let trimmed = path_part.trim_end_matches('/');
    trimmed.rsplit('/').find(|seg| !seg.is_empty())
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrU64 {
    Str(String),
    Num(u64),
}

fn parse_u64_val<E: serde::de::Error>(val: StringOrU64) -> Result<u64, E> {
    match val {
        StringOrU64::Str(s) => s.parse::<u64>().map_err(E::custom),
        StringOrU64::Num(n) => Ok(n),
    }
}

fn deserialize_u64_from_str<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    parse_u64_val(StringOrU64::deserialize(deserializer)?)
}

fn deserialize_opt_u64_from_str<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<StringOrU64>::deserialize(deserializer)?
        .map(parse_u64_val)
        .transpose()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StringOrBool {
    Str(String),
    Bool(bool),
}

fn parse_bool_str<E: serde::de::Error>(val: StringOrBool) -> Result<bool, E> {
    match val {
        StringOrBool::Bool(b) => Ok(b),
        StringOrBool::Str(s) => match s.as_str() {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(E::custom(format!("invalid boolean string: {s}"))),
        },
    }
}

fn deserialize_bool_from_str<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let val = StringOrBool::deserialize(deserializer)?;
    parse_bool_str(val)
}

fn deserialize_opt_bool_from_str<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<StringOrBool>::deserialize(deserializer)?;
    match opt {
        None => Ok(None),
        Some(val) => parse_bool_str(val).map(Some),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_string_encoded_numbers_in_global_stat() {
        let stat_json = r#"{
            "downloadSpeed": "1048576",
            "uploadSpeed": "2048",
            "numActive": "2",
            "numWaiting": "1",
            "numStopped": "3",
            "numStoppedTotal": "10"
        }"#;
        let stat: GlobalStat = serde_json::from_str(stat_json).unwrap();
        assert_eq!(stat.download_speed, 1_048_576);
        assert_eq!(stat.upload_speed, 2048);
        assert_eq!(stat.num_active, 2);
        assert_eq!(stat.num_waiting, 1);
        assert_eq!(stat.num_stopped, 3);
        assert_eq!(stat.num_stopped_total, 10);
    }

    #[test]
    fn parse_string_encoded_numbers_in_download_status() {
        let status_json = r#"{
            "gid": "2089b05ecca3d829",
            "status": "active",
            "totalLength": "1000",
            "completedLength": "250",
            "uploadLength": "0",
            "downloadSpeed": "50",
            "uploadSpeed": "0",
            "connections": "8",
            "dir": "D:\\Downloads",
            "files": [{
                "index": "1",
                "path": "D:\\Downloads\\archive.zip",
                "length": "1000",
                "completedLength": "250",
                "selected": "true",
                "uris": [{"uri": "https://example.com/archive.zip?dl=1", "status": "used"}]
            }],
            "numSeeders": "12",
            "seeder": "false"
        }"#;
        let status: DownloadStatus = serde_json::from_str(status_json).unwrap();
        assert_eq!(status.status, TaskStatus::Active);
        assert_eq!(status.total_length, 1000);
        assert_eq!(status.completed_length, 250);
        assert_eq!(status.connections, 8);
        assert_eq!(status.num_seeders, Some(12));
        assert_eq!(status.seeder, Some(false));
        assert!((status.progress() - 0.25).abs() < 1e-6);
        assert_eq!(status.eta_secs(), Some(15));
        assert!(!status.is_bt_metadata());
    }

    #[test]
    fn magnet_uri_does_not_display_scheme_only_and_empty_info_hash_is_not_bt() {
        let mut status = DownloadStatus {
            gid: "mag123".into(),
            status: TaskStatus::Active,
            total_length: 0,
            completed_length: 0,
            upload_length: 0,
            download_speed: 0,
            upload_speed: 0,
            connections: 0,
            error_code: None,
            error_message: None,
            dir: String::new(),
            files: vec![FileEntry {
                index: 1,
                path: String::new(),
                length: 0,
                completed_length: 0,
                selected: true,
                uris: vec![UriEntry {
                    uri: "magnet:?xt=urn:btih:0123456789abcdef&dn=Demo".into(),
                    status: "used".into(),
                }],
            }],
            bittorrent: None,
            info_hash: Some(String::new()),
            num_seeders: None,
            seeder: None,
        };
        assert_eq!(status.display_name(), "mag123");
        assert!(!status.is_bt_metadata());

        status.info_hash = Some("0123456789abcdef".into());
        assert!(status.is_bt_metadata());
    }

    #[test]
    fn display_name_priority_and_bt_metadata() {
        let base = DownloadStatus {
            gid: "gid123".into(),
            status: TaskStatus::Active,
            total_length: 0,
            completed_length: 0,
            upload_length: 0,
            download_speed: 0,
            upload_speed: 0,
            connections: 0,
            error_code: None,
            error_message: None,
            dir: String::new(),
            files: vec![FileEntry {
                index: 1,
                path: "D:\\Downloads\\file.iso".into(),
                length: 0,
                completed_length: 0,
                selected: true,
                uris: vec![UriEntry {
                    uri: "https://example.com/other.bin?token=1".into(),
                    status: "waiting".into(),
                }],
            }],
            bittorrent: Some(BtInfo {
                info: Some(BtMetaInfo {
                    name: Some("TorrentName".into()),
                }),
                mode: Some("multi".into()),
            }),
            info_hash: Some("deadbeef".into()),
            num_seeders: None,
            seeder: None,
        };
        assert_eq!(base.display_name(), "TorrentName");
        assert!(!base.is_bt_metadata());

        let mut no_bt = base.clone();
        no_bt.bittorrent = None;
        no_bt.info_hash = None;
        assert_eq!(no_bt.display_name(), "file.iso");

        let mut uri_only = no_bt.clone();
        uri_only.files[0].path.clear();
        assert_eq!(uri_only.display_name(), "other.bin");

        let mut gid_only = uri_only;
        gid_only.files[0].uris.clear();
        assert_eq!(gid_only.display_name(), "gid123");

        let mut metadata = base;
        metadata.bittorrent = Some(BtInfo {
            info: None,
            mode: None,
        });
        assert!(metadata.is_bt_metadata());
    }
}
