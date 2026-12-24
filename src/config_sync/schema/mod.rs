//! UI setting whitelist, value validation, and aria2 hot-reload classification.

mod hot_keys;
mod validators;

use std::fmt;

pub use hot_keys::is_hot_reloadable;
pub use validators::validate;

/// Value domain for UI-exposed settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Path,
    Int { min: u32, max: u32 },
    Speed,
    ByteSize,
    Ratio,
    Proxy,
    Secret,
    Text,
    Bool,
    Enum(&'static [&'static str]),
    PortRange,
}

/// Metadata describing a setting surfaced in the `FluxDL` settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingSpec {
    pub key: &'static str,
    pub kind: ValueKind,
    pub aria2_default: Option<&'static str>,
}

/// Validation failure returned by [`validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueError {
    EmptyPath,
    InvalidControlChar,
    InvalidInt,
    OutOfRange { min: u32, max: u32 },
    InvalidSpeed,
    InvalidByteSize,
    InvalidRatio,
    InvalidProxy,
    InvalidBool,
    InvalidEnum,
    InvalidPortRange,
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPath => f.write_str("path must not be empty"),
            Self::InvalidControlChar => f.write_str("value contains control characters"),
            Self::InvalidInt => f.write_str("expected a non-negative integer"),
            Self::OutOfRange { min, max } => {
                write!(f, "integer value must be within {min}..={max}")
            }
            Self::InvalidSpeed => f.write_str("invalid speed format"),
            Self::InvalidByteSize => f.write_str("invalid byte size format"),
            Self::InvalidRatio => f.write_str("invalid ratio value"),
            Self::InvalidProxy => f.write_str("invalid HTTP/HTTPS proxy address"),
            Self::InvalidBool => f.write_str("expected 'true' or 'false'"),
            Self::InvalidEnum => f.write_str("value is not an allowed option"),
            Self::InvalidPortRange => f.write_str("invalid port or port range"),
        }
    }
}

impl std::error::Error for ValueError {}

/// Allowed values for aria2 `file-allocation`.
pub const FILE_ALLOCATION_VALUES: &[&str] = &["none", "trunc", "prealloc", "falloc"];

/// Allowed values for aria2 `log-level`.
pub const LOG_LEVEL_VALUES: &[&str] = &["debug", "info", "notice", "warn", "error"];

/// Whitelist of aria2 settings managed directly in the `FluxDL` settings page.
pub const UI_SETTINGS: &[SettingSpec] = &[
    // Downloads
    SettingSpec {
        key: "dir",
        kind: ValueKind::Path,
        aria2_default: None,
    },
    SettingSpec {
        key: "max-concurrent-downloads",
        kind: ValueKind::Int { min: 1, max: 64 },
        aria2_default: Some("5"),
    },
    SettingSpec {
        key: "max-connection-per-server",
        kind: ValueKind::Int { min: 1, max: 16 },
        aria2_default: Some("1"),
    },
    SettingSpec {
        key: "split",
        kind: ValueKind::Int { min: 1, max: 64 },
        aria2_default: Some("5"),
    },
    SettingSpec {
        key: "continue",
        kind: ValueKind::Bool,
        aria2_default: Some("true"),
    },
    SettingSpec {
        key: "auto-file-renaming",
        kind: ValueKind::Bool,
        aria2_default: Some("true"),
    },
    SettingSpec {
        key: "allow-overwrite",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    SettingSpec {
        key: "file-allocation",
        kind: ValueKind::Enum(FILE_ALLOCATION_VALUES),
        aria2_default: Some("none"),
    },
    SettingSpec {
        key: "disk-cache",
        kind: ValueKind::ByteSize,
        aria2_default: Some("16M"),
    },
    SettingSpec {
        key: "check-integrity",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    // Speed limits
    SettingSpec {
        key: "max-overall-download-limit",
        kind: ValueKind::Speed,
        aria2_default: Some("0"),
    },
    SettingSpec {
        key: "max-overall-upload-limit",
        kind: ValueKind::Speed,
        aria2_default: Some("0"),
    },
    SettingSpec {
        key: "max-download-limit",
        kind: ValueKind::Speed,
        aria2_default: Some("0"),
    },
    SettingSpec {
        key: "max-upload-limit",
        kind: ValueKind::Speed,
        aria2_default: Some("0"),
    },
    SettingSpec {
        key: "lowest-speed-limit",
        kind: ValueKind::Speed,
        aria2_default: Some("0"),
    },
    // Network & connection
    SettingSpec {
        key: "all-proxy",
        kind: ValueKind::Proxy,
        aria2_default: Some(""),
    },
    SettingSpec {
        key: "no-proxy",
        kind: ValueKind::Text,
        aria2_default: Some(""),
    },
    SettingSpec {
        key: "user-agent",
        kind: ValueKind::Text,
        aria2_default: Some(""),
    },
    SettingSpec {
        key: "timeout",
        kind: ValueKind::Int { min: 1, max: 600 },
        aria2_default: Some("60"),
    },
    SettingSpec {
        key: "max-tries",
        kind: ValueKind::Int { min: 0, max: 99 },
        aria2_default: Some("5"),
    },
    SettingSpec {
        key: "retry-wait",
        kind: ValueKind::Int { min: 0, max: 600 },
        aria2_default: Some("5"),
    },
    // BitTorrent
    SettingSpec {
        key: "seed-ratio",
        kind: ValueKind::Ratio,
        aria2_default: Some("1.0"),
    },
    SettingSpec {
        key: "seed-time",
        kind: ValueKind::Int { min: 0, max: 10080 },
        aria2_default: Some("0"),
    },
    SettingSpec {
        key: "enable-dht",
        kind: ValueKind::Bool,
        aria2_default: Some("true"),
    },
    SettingSpec {
        key: "enable-peer-exchange",
        kind: ValueKind::Bool,
        aria2_default: Some("true"),
    },
    SettingSpec {
        key: "bt-enable-lpd",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    SettingSpec {
        key: "bt-max-peers",
        kind: ValueKind::Int { min: 0, max: 500 },
        aria2_default: Some("55"),
    },
    SettingSpec {
        key: "listen-port",
        kind: ValueKind::PortRange,
        aria2_default: Some("6881-6999"),
    },
    SettingSpec {
        key: "bt-save-metadata",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    SettingSpec {
        key: "bt-force-encryption",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    SettingSpec {
        key: "bt-tracker",
        kind: ValueKind::Text,
        aria2_default: Some(""),
    },
    // Aria2 RPC
    SettingSpec {
        key: "rpc-listen-port",
        kind: ValueKind::Int { min: 1, max: 65535 },
        aria2_default: Some("6800"),
    },
    SettingSpec {
        key: "rpc-secret",
        kind: ValueKind::Secret,
        aria2_default: Some(""),
    },
    SettingSpec {
        key: "rpc-allow-origin-all",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    SettingSpec {
        key: "rpc-listen-all",
        kind: ValueKind::Bool,
        aria2_default: Some("false"),
    },
    // Advanced
    SettingSpec {
        key: "save-session-interval",
        kind: ValueKind::Int { min: 0, max: 3600 },
        aria2_default: Some("30"),
    },
    SettingSpec {
        key: "log-level",
        kind: ValueKind::Enum(LOG_LEVEL_VALUES),
        aria2_default: Some("warn"),
    },
];

/// Looks up a UI setting specification by aria2 key.
#[must_use]
pub fn find_ui_setting(key: &str) -> Option<&'static SettingSpec> {
    UI_SETTINGS.iter().find(|spec| spec.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_settings_whitelist_has_expected_entries_and_hot_reload_flags() {
        assert_eq!(UI_SETTINGS.len(), 37);
        assert!(
            find_ui_setting("min-split-size").is_none(),
            "min-split-size is intentionally excluded"
        );
        let restart_keys = [
            "disk-cache",
            "enable-dht",
            "listen-port",
            "rpc-listen-port",
            "rpc-secret",
            "rpc-allow-origin-all",
            "rpc-listen-all",
            "save-session-interval",
        ];
        for spec in UI_SETTINGS {
            let expected_hot = !restart_keys.contains(&spec.key);
            assert_eq!(
                is_hot_reloadable(spec.key),
                expected_hot,
                "hot-reload flag mismatch for {}",
                spec.key
            );
        }
    }
}
