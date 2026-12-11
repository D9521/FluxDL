//! UI setting whitelist, value validation, and aria2 hot-reload classification.

use std::fmt;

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

/// Metadata describing a setting surfaced in the FluxDL settings UI.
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
            ValueError::EmptyPath => f.write_str("path must not be empty"),
            ValueError::InvalidControlChar => f.write_str("value contains control characters"),
            ValueError::InvalidInt => f.write_str("expected a non-negative integer"),
            ValueError::OutOfRange { min, max } => {
                write!(f, "integer value must be within {min}..={max}")
            }
            ValueError::InvalidSpeed => f.write_str("invalid speed format"),
            ValueError::InvalidByteSize => f.write_str("invalid byte size format"),
            ValueError::InvalidRatio => f.write_str("invalid ratio value"),
            ValueError::InvalidProxy => f.write_str("invalid HTTP/HTTPS proxy address"),
            ValueError::InvalidBool => f.write_str("expected 'true' or 'false'"),
            ValueError::InvalidEnum => f.write_str("value is not an allowed option"),
            ValueError::InvalidPortRange => f.write_str("invalid port or port range"),
        }
    }
}

impl std::error::Error for ValueError {}

/// Allowed values for aria2 `file-allocation`.
pub const FILE_ALLOCATION_VALUES: &[&str] = &["none", "trunc", "prealloc", "falloc"];

/// Allowed values for aria2 `log-level`.
pub const LOG_LEVEL_VALUES: &[&str] = &["debug", "info", "notice", "warn", "error"];

/// Whitelist of aria2 settings managed directly in the FluxDL settings page.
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
pub fn find_ui_setting(key: &str) -> Option<&'static SettingSpec> {
    UI_SETTINGS.iter().find(|spec| spec.key == key)
}

/// Validates a setting value against its [`ValueKind`].
pub fn validate(kind: &ValueKind, v: &str) -> Result<(), ValueError> {
    if v.chars().any(char::is_control) {
        return Err(ValueError::InvalidControlChar);
    }

    match kind {
        ValueKind::Path => {
            if v.trim().is_empty() {
                Err(ValueError::EmptyPath)
            } else {
                Ok(())
            }
        }
        ValueKind::Int { min, max } => validate_int(v, *min, *max),
        ValueKind::Speed => {
            if is_valid_speed(v) {
                Ok(())
            } else {
                Err(ValueError::InvalidSpeed)
            }
        }
        ValueKind::ByteSize => {
            if is_valid_byte_size(v) {
                Ok(())
            } else {
                Err(ValueError::InvalidByteSize)
            }
        }
        ValueKind::Ratio => {
            if is_valid_ratio(v) {
                Ok(())
            } else {
                Err(ValueError::InvalidRatio)
            }
        }
        ValueKind::Proxy => {
            if is_valid_proxy(v) {
                Ok(())
            } else {
                Err(ValueError::InvalidProxy)
            }
        }
        ValueKind::Secret | ValueKind::Text => Ok(()),
        ValueKind::Bool => {
            if matches!(v, "true" | "false") {
                Ok(())
            } else {
                Err(ValueError::InvalidBool)
            }
        }
        ValueKind::Enum(allowed) => {
            if allowed.contains(&v) {
                Ok(())
            } else {
                Err(ValueError::InvalidEnum)
            }
        }
        ValueKind::PortRange => {
            if is_valid_port_range(v) {
                Ok(())
            } else {
                Err(ValueError::InvalidPortRange)
            }
        }
    }
}

fn validate_int(v: &str, min: u32, max: u32) -> Result<(), ValueError> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ValueError::InvalidInt);
    }
    let Ok(n) = v.parse::<u32>() else {
        return Err(ValueError::OutOfRange { min, max });
    };
    if n < min || n > max {
        return Err(ValueError::OutOfRange { min, max });
    }
    Ok(())
}

fn is_valid_speed(v: &str) -> bool {
    let core = match v.as_bytes().last() {
        Some(b'K' | b'k' | b'M' | b'm') => &v[..v.len() - 1],
        _ => v,
    };
    is_unsigned_decimal(core)
}

fn is_valid_byte_size(v: &str) -> bool {
    let core = match v.as_bytes().last() {
        Some(b'K' | b'k' | b'M' | b'm') => &v[..v.len() - 1],
        _ => v,
    };
    !core.is_empty() && core.bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_port_range(v: &str) -> bool {
    if v.is_empty() {
        return false;
    }
    for segment in v.split(',') {
        let seg = segment.trim();
        if seg.is_empty() {
            return false;
        }
        if let Some((start_s, end_s)) = seg.split_once('-') {
            let Ok(start) = start_s.parse::<u16>() else {
                return false;
            };
            let Ok(end) = end_s.parse::<u16>() else {
                return false;
            };
            if start == 0 || end == 0 || start > end {
                return false;
            }
        } else {
            let Ok(port) = seg.parse::<u16>() else {
                return false;
            };
            if port == 0 {
                return false;
            }
        }
    }
    true
}

fn is_valid_ratio(v: &str) -> bool {
    if !is_unsigned_decimal(v) {
        return false;
    }
    v.parse::<f64>()
        .is_ok_and(|num| num.is_finite() && num >= 0.0)
}

fn is_unsigned_decimal(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    match s.split_once('.') {
        Some((int_part, frac_part)) => {
            !int_part.is_empty()
                && !frac_part.is_empty()
                && int_part.bytes().all(|b| b.is_ascii_digit())
                && frac_part.bytes().all(|b| b.is_ascii_digit())
        }
        None => s.bytes().all(|b| b.is_ascii_digit()),
    }
}

fn is_valid_proxy(v: &str) -> bool {
    if v.is_empty() {
        return true;
    }
    if v.chars().any(char::is_whitespace) {
        return false;
    }

    let rest = match v.split_once("://") {
        Some((scheme, after)) => {
            if scheme != "http" && scheme != "https" {
                return false;
            }
            after
        }
        None => v,
    };

    let host_port = match rest.rsplit_once('@') {
        Some((userinfo, after_at)) => {
            let Some((user, _pass)) = userinfo.split_once(':') else {
                return false;
            };
            if user.is_empty() {
                return false;
            }
            after_at
        }
        None => rest,
    };

    if host_port.is_empty()
        || host_port.contains('/')
        || host_port.contains('?')
        || host_port.contains('#')
    {
        return false;
    }

    let (host, port_str) = if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((ipv6_host, after_close)) = after_open.split_once(']') else {
            return false;
        };
        if ipv6_host.is_empty() {
            return false;
        }
        let Some(port) = after_close.strip_prefix(':') else {
            return false;
        };
        (ipv6_host, port)
    } else {
        let Some((host, port)) = host_port.rsplit_once(':') else {
            return false;
        };
        if host.is_empty() || host.contains(':') {
            return false;
        }
        (host, port)
    };

    if host.contains('@') || port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }

    port_str.parse::<u16>().is_ok_and(|port| port >= 1)
}

// Sorted list of options accepted by aria2 1.37 `aria2.changeGlobalOption`:
// the 13 global-only hot options plus all Input File options except
// `checksum`, `index-out`, `out`, `pause`, and `select-file`.
const HOT_RELOADABLE_KEYS: &[&str] = &[
    "all-proxy",
    "all-proxy-passwd",
    "all-proxy-user",
    "allow-overwrite",
    "allow-piece-length-change",
    "always-resume",
    "async-dns",
    "auto-file-renaming",
    "bt-enable-hook-after-hash-check",
    "bt-enable-lpd",
    "bt-exclude-tracker",
    "bt-external-ip",
    "bt-force-encryption",
    "bt-hash-check-seed",
    "bt-load-saved-metadata",
    "bt-max-open-files",
    "bt-max-peers",
    "bt-metadata-only",
    "bt-min-crypto-level",
    "bt-prioritize-piece",
    "bt-remove-unselected-file",
    "bt-request-peer-speed-limit",
    "bt-require-crypto",
    "bt-save-metadata",
    "bt-seed-unverified",
    "bt-stop-timeout",
    "bt-tracker",
    "bt-tracker-connect-timeout",
    "bt-tracker-interval",
    "bt-tracker-timeout",
    "check-integrity",
    "conditional-get",
    "connect-timeout",
    "content-disposition-default-utf8",
    "continue",
    "dir",
    "download-result",
    "dry-run",
    "enable-http-keep-alive",
    "enable-http-pipelining",
    "enable-mmap",
    "enable-peer-exchange",
    "file-allocation",
    "follow-metalink",
    "follow-torrent",
    "force-save",
    "ftp-passwd",
    "ftp-pasv",
    "ftp-proxy",
    "ftp-proxy-passwd",
    "ftp-proxy-user",
    "ftp-reuse-connection",
    "ftp-type",
    "ftp-user",
    "gid",
    "hash-check-only",
    "header",
    "http-accept-gzip",
    "http-auth-challenge",
    "http-no-cache",
    "http-passwd",
    "http-proxy",
    "http-proxy-passwd",
    "http-proxy-user",
    "http-user",
    "https-proxy",
    "https-proxy-passwd",
    "https-proxy-user",
    "keep-unfinished-download-result",
    "log",
    "log-level",
    "lowest-speed-limit",
    "max-concurrent-downloads",
    "max-connection-per-server",
    "max-download-limit",
    "max-download-result",
    "max-file-not-found",
    "max-mmap-limit",
    "max-overall-download-limit",
    "max-overall-upload-limit",
    "max-resume-failure-tries",
    "max-tries",
    "max-upload-limit",
    "metalink-base-uri",
    "metalink-enable-unique-protocol",
    "metalink-language",
    "metalink-location",
    "metalink-os",
    "metalink-preferred-protocol",
    "metalink-version",
    "min-split-size",
    "no-file-allocation-limit",
    "no-netrc",
    "no-proxy",
    "optimize-concurrent-downloads",
    "parameterized-uri",
    "pause-metadata",
    "piece-length",
    "proxy-method",
    "realtime-chunk-checksum",
    "referer",
    "remote-time",
    "remove-control-file",
    "retry-wait",
    "reuse-uri",
    "rpc-save-upload-metadata",
    "save-cookies",
    "save-session",
    "seed-ratio",
    "seed-time",
    "server-stat-of",
    "split",
    "ssh-host-key-md",
    "stream-piece-selector",
    "timeout",
    "uri-selector",
    "use-head",
    "user-agent",
];

/// Returns `true` if `key` can be updated at runtime via `aria2.changeGlobalOption`.
pub fn is_hot_reloadable(key: &str) -> bool {
    HOT_RELOADABLE_KEYS.binary_search(&key).is_ok()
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
            if restart_keys.contains(&spec.key) {
                assert!(
                    !is_hot_reloadable(spec.key),
                    "{} should require backend restart",
                    spec.key
                );
            } else {
                assert!(
                    is_hot_reloadable(spec.key),
                    "{} should be hot-reloadable",
                    spec.key
                );
            }
        }

        assert_eq!(validate(&ValueKind::Bool, "true"), Ok(()));
        assert_eq!(validate(&ValueKind::Bool, "false"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Bool, "yes"),
            Err(ValueError::InvalidBool)
        );
        assert_eq!(validate(&ValueKind::Secret, ""), Ok(()));
        assert_eq!(validate(&ValueKind::Secret, "my-token-123"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Secret, "bad\nsecret"),
            Err(ValueError::InvalidControlChar)
        );
        assert_eq!(validate(&ValueKind::ByteSize, "0"), Ok(()));
        assert_eq!(validate(&ValueKind::ByteSize, "32M"), Ok(()));
        assert_eq!(validate(&ValueKind::ByteSize, "512k"), Ok(()));
        assert_eq!(
            validate(&ValueKind::ByteSize, "1.5M"),
            Err(ValueError::InvalidByteSize)
        );
        assert_eq!(
            validate(&ValueKind::Enum(FILE_ALLOCATION_VALUES), "falloc"),
            Ok(())
        );
        assert_eq!(
            validate(&ValueKind::Enum(FILE_ALLOCATION_VALUES), "invalid"),
            Err(ValueError::InvalidEnum)
        );
        assert_eq!(validate(&ValueKind::PortRange, "6881-6999"), Ok(()));
        assert_eq!(validate(&ValueKind::PortRange, "6881,6900-6910"), Ok(()));
        assert_eq!(
            validate(&ValueKind::PortRange, "7000-6000"),
            Err(ValueError::InvalidPortRange)
        );
        assert_eq!(
            validate(&ValueKind::PortRange, "0-100"),
            Err(ValueError::InvalidPortRange)
        );
    }

    #[test]
    fn validate_path_int_speed_ratio_proxy() {
        assert_eq!(validate(&ValueKind::Path, "D:\\下載"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Path, "   "),
            Err(ValueError::EmptyPath)
        );
        assert_eq!(
            validate(&ValueKind::Path, "C:\\a\nb"),
            Err(ValueError::InvalidControlChar)
        );

        let k_int = ValueKind::Int { min: 1, max: 16 };
        assert_eq!(validate(&k_int, "1"), Ok(()));
        assert_eq!(validate(&k_int, "16"), Ok(()));
        assert_eq!(
            validate(&k_int, "0"),
            Err(ValueError::OutOfRange { min: 1, max: 16 })
        );
        assert_eq!(
            validate(&k_int, "17"),
            Err(ValueError::OutOfRange { min: 1, max: 16 })
        );
        assert_eq!(validate(&k_int, "abc"), Err(ValueError::InvalidInt));
        assert_eq!(validate(&k_int, "+5"), Err(ValueError::InvalidInt));

        assert_eq!(validate(&ValueKind::Speed, "0"), Ok(()));
        assert_eq!(validate(&ValueKind::Speed, "512K"), Ok(()));
        assert_eq!(validate(&ValueKind::Speed, "1.5m"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Speed, "10G"),
            Err(ValueError::InvalidSpeed)
        );
        assert_eq!(
            validate(&ValueKind::Speed, ".5M"),
            Err(ValueError::InvalidSpeed)
        );
        assert_eq!(
            validate(&ValueKind::Speed, ""),
            Err(ValueError::InvalidSpeed)
        );

        assert_eq!(validate(&ValueKind::Ratio, "0"), Ok(()));
        assert_eq!(validate(&ValueKind::Ratio, "1.0"), Ok(()));
        assert_eq!(validate(&ValueKind::Ratio, "2.5"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Ratio, "-1.0"),
            Err(ValueError::InvalidRatio)
        );
        assert_eq!(
            validate(&ValueKind::Ratio, "NaN"),
            Err(ValueError::InvalidRatio)
        );

        assert_eq!(validate(&ValueKind::Proxy, ""), Ok(()));
        assert_eq!(validate(&ValueKind::Proxy, "127.0.0.1:7890"), Ok(()));
        assert_eq!(validate(&ValueKind::Proxy, "http://127.0.0.1:7890"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Proxy, "https://user:pass@proxy.local:8443"),
            Ok(())
        );
        assert_eq!(validate(&ValueKind::Proxy, "http://[::1]:7890"), Ok(()));
        assert_eq!(
            validate(&ValueKind::Proxy, "socks5://127.0.0.1:1080"),
            Err(ValueError::InvalidProxy)
        );
        assert_eq!(
            validate(&ValueKind::Proxy, "http://127.0.0.1:0"),
            Err(ValueError::InvalidProxy)
        );
        assert_eq!(
            validate(&ValueKind::Proxy, "http://127.0.0.1:65536"),
            Err(ValueError::InvalidProxy)
        );
        assert_eq!(
            validate(&ValueKind::Proxy, "http://127.0.0.1"),
            Err(ValueError::InvalidProxy)
        );
        assert_eq!(
            validate(&ValueKind::Proxy, "http://:7890"),
            Err(ValueError::InvalidProxy)
        );
    }

    #[test]
    fn hot_reloadable_table_is_sorted_and_accurate() {
        for pair in HOT_RELOADABLE_KEYS.windows(2) {
            assert!(pair[0] < pair[1], "table not strictly sorted at {:?}", pair);
        }

        // Explicitly hot-reloadable options from changeGlobalOption & Input File
        for hot in [
            "bt-max-open-files",
            "download-result",
            "keep-unfinished-download-result",
            "log",
            "log-level",
            "max-concurrent-downloads",
            "max-download-result",
            "max-overall-download-limit",
            "max-overall-upload-limit",
            "optimize-concurrent-downloads",
            "save-cookies",
            "save-session",
            "server-stat-of",
            "all-proxy",
            "dir",
            "split",
            "max-connection-per-server",
            "seed-ratio",
            "seed-time",
            "bt-tracker",
            "user-agent",
            "header",
            "continue",
            "max-download-limit",
            "min-split-size",
            "timeout",
            "max-tries",
            "retry-wait",
        ] {
            assert!(is_hot_reloadable(hot), "{hot} must be hot-reloadable");
        }

        // Excluded Input File options & restart-required global options
        for restart in [
            "checksum",
            "index-out",
            "out",
            "pause",
            "select-file",
            "rpc-listen-port",
            "rpc-secret",
            "enable-rpc",
            "listen-port",
            "enable-dht",
            "disk-cache",
            "input-file",
        ] {
            assert!(
                !is_hot_reloadable(restart),
                "{restart} must require restart"
            );
        }
    }
}
