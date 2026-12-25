//! Per-task aria2 download options supplied from the New Task dialog's Advanced panel.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::config_sync::schema::{ValueKind, validate};

const MIN_SPLIT_BYTES: u64 = 1024 * 1024;
const MAX_SPLIT_BYTES: u64 = 1024 * 1024 * 1024;

/// Optional per-task overrides supplied from the New Task dialog's Advanced section.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskOptions {
    /// Custom output filename (`out`), applied only when submitting a single URL.
    pub out: Option<String>,
    /// Custom HTTP `User-Agent` (`user-agent`).
    pub user_agent: Option<String>,
    /// HTTP Referer header (`referer`).
    pub referer: Option<String>,
    /// Cookie header string (transmitted via `header: ["Cookie: ..."]`).
    pub cookie: Option<String>,
    /// Newline-separated extra HTTP headers (`Name: Value`, merged into `header: [...]`).
    pub custom_headers: Option<String>,
    /// HTTP Basic Auth username (`http-user`).
    pub http_user: Option<String>,
    /// HTTP Basic Auth password (`http-passwd`).
    pub http_passwd: Option<String>,
    /// Per-task proxy address (`all-proxy`).
    pub all_proxy: Option<String>,
    /// Per-task max connections per server (`max-connection-per-server`, 1–16).
    pub max_connection_per_server: Option<String>,
    /// Per-task segment count (`split`, 1–64).
    pub split: Option<String>,
    /// Per-task minimum split size (`min-split-size`, 1M–1024M).
    pub min_split_size: Option<String>,
    /// Per-task download speed limit (`max-download-limit`, e.g. `5M`, `500K`, `0`).
    pub max_download_limit: Option<String>,
    /// Per-task hash verification (`checksum`, e.g. `sha-256=<hex>` or `md5=<hex>`).
    pub checksum: Option<String>,
    /// Adds the task in paused state (`pause=true`).
    pub start_paused: bool,
    /// Overwrites an existing file instead of renaming (`allow-overwrite=true`, `auto-file-renaming=false`).
    pub allow_overwrite: bool,
}

impl TaskOptions {
    /// Validates and builds the aria2 JSON-RPC options map for `addUri` / `addTorrent`.
    ///
    /// # Errors
    ///
    /// Returns a human-readable validation error if any provided option contains invalid
    /// characters, path traversal sequences, malformed headers/checksums, or out-of-range values.
    pub fn build_aria2_options(
        &self,
        dir: Option<&str>,
        allow_out: bool,
    ) -> Result<Option<BTreeMap<String, Value>>, String> {
        let mut map = BTreeMap::new();

        self.insert_path_and_transfer_options(&mut map, dir, allow_out)?;
        self.insert_http_and_proxy_options(&mut map)?;
        self.insert_behavior_flags(&mut map);

        Ok((!map.is_empty()).then_some(map))
    }

    fn insert_path_and_transfer_options(
        &self,
        map: &mut BTreeMap<String, Value>,
        dir: Option<&str>,
        allow_out: bool,
    ) -> Result<(), String> {
        if let Some(d) = trimmed_non_empty(dir) {
            reject_control_chars(d, "dir")?;
            map.insert("dir".to_string(), Value::String(d.to_string()));
        }

        if allow_out && let Some(out) = trimmed_non_empty(self.out.as_deref()) {
            if !is_valid_custom_filename(out) {
                return Err("invalid custom filename".to_string());
            }
            map.insert("out".to_string(), Value::String(out.to_string()));
        }

        if let Some(limit) = trimmed_non_empty(self.max_download_limit.as_deref()) {
            validate(&ValueKind::Speed, limit).map_err(|e| format!("max-download-limit: {e}"))?;
            map.insert(
                "max-download-limit".to_string(),
                Value::String(limit.to_string()),
            );
        }

        if let Some(max_conn) = trimmed_non_empty(self.max_connection_per_server.as_deref()) {
            validate(&ValueKind::Int { min: 1, max: 16 }, max_conn)
                .map_err(|e| format!("max-connection-per-server: {e}"))?;
            map.insert(
                "max-connection-per-server".to_string(),
                Value::String(max_conn.to_string()),
            );
        }

        if let Some(split) = trimmed_non_empty(self.split.as_deref()) {
            validate(&ValueKind::Int { min: 1, max: 64 }, split)
                .map_err(|e| format!("split: {e}"))?;
            map.insert("split".to_string(), Value::String(split.to_string()));
        }

        if let Some(min_split) = trimmed_non_empty(self.min_split_size.as_deref()) {
            validate_min_split_size(min_split)?;
            map.insert(
                "min-split-size".to_string(),
                Value::String(min_split.to_string()),
            );
        }

        if let Some(checksum) = trimmed_non_empty(self.checksum.as_deref()) {
            let normalized = normalize_checksum(checksum)?;
            map.insert("checksum".to_string(), Value::String(normalized));
        }

        Ok(())
    }

    fn insert_http_and_proxy_options(
        &self,
        map: &mut BTreeMap<String, Value>,
    ) -> Result<(), String> {
        if let Some(ua) = trimmed_non_empty(self.user_agent.as_deref()) {
            reject_control_chars(ua, "user-agent")?;
            map.insert("user-agent".to_string(), Value::String(ua.to_string()));
        }

        if let Some(referer) = trimmed_non_empty(self.referer.as_deref()) {
            reject_control_chars(referer, "referer")?;
            map.insert("referer".to_string(), Value::String(referer.to_string()));
        }

        let headers = collect_headers(self.cookie.as_deref(), self.custom_headers.as_deref())?;
        if !headers.is_empty() {
            map.insert("header".to_string(), Value::Array(headers));
        }

        if let Some(user) = trimmed_non_empty(self.http_user.as_deref()) {
            reject_control_chars(user, "http-user")?;
            map.insert("http-user".to_string(), Value::String(user.to_string()));
        }

        if let Some(passwd) = trimmed_non_empty(self.http_passwd.as_deref()) {
            reject_control_chars(passwd, "http-passwd")?;
            map.insert("http-passwd".to_string(), Value::String(passwd.to_string()));
        }

        if let Some(proxy) = trimmed_non_empty(self.all_proxy.as_deref()) {
            validate(&ValueKind::Proxy, proxy).map_err(|e| format!("all-proxy: {e}"))?;
            map.insert("all-proxy".to_string(), Value::String(proxy.to_string()));
        }

        Ok(())
    }

    fn insert_behavior_flags(&self, map: &mut BTreeMap<String, Value>) {
        if self.start_paused {
            map.insert("pause".to_string(), Value::String("true".to_string()));
        }
        if self.allow_overwrite {
            map.insert(
                "allow-overwrite".to_string(),
                Value::String("true".to_string()),
            );
            map.insert(
                "auto-file-renaming".to_string(),
                Value::String("false".to_string()),
            );
        }
    }
}

fn trimmed_non_empty(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn reject_control_chars(value: &str, field: &str) -> Result<(), String> {
    if value.chars().any(char::is_control) {
        return Err(format!("invalid {field}: contains control characters"));
    }
    Ok(())
}

fn is_valid_custom_filename(out: &str) -> bool {
    !out.chars().any(char::is_control)
        && !out.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && out != "."
        && !out.contains("..")
}

fn collect_headers(cookie: Option<&str>, custom: Option<&str>) -> Result<Vec<Value>, String> {
    let mut headers = Vec::new();

    if let Some(cookie_val) = trimmed_non_empty(cookie) {
        reject_control_chars(cookie_val, "cookie")?;
        let has_prefix = cookie_val
            .as_bytes()
            .get(..7)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"cookie:"));
        let header_val = if has_prefix {
            cookie_val.to_string()
        } else {
            format!("Cookie: {cookie_val}")
        };
        headers.push(Value::String(header_val));
    }

    if let Some(raw_custom) = custom {
        for raw_line in raw_custom.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            reject_control_chars(line, "header")?;
            let Some((name, val)) = line.split_once(':') else {
                return Err("invalid custom header: expected 'Name: Value'".to_string());
            };
            let name = name.trim();
            let val = val.trim();
            if !is_valid_header_name(name) || val.is_empty() {
                return Err("invalid custom header: expected 'Name: Value'".to_string());
            }
            headers.push(Value::String(format!("{name}: {val}")));
        }
    }

    Ok(headers)
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b':' | b'(' | b')' | b'<' | b'>'))
}

fn validate_min_split_size(raw: &str) -> Result<(), String> {
    validate(&ValueKind::ByteSize, raw).map_err(|e| format!("min-split-size: {e}"))?;
    let (core, mult) = if let Some(c) = raw.strip_suffix(['K', 'k']) {
        (c, 1024u64)
    } else if let Some(c) = raw.strip_suffix(['M', 'm']) {
        (c, 1024 * 1024)
    } else {
        (raw, 1u64)
    };
    let bytes = core
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .ok_or_else(|| "min-split-size: numeric overflow".to_string())?;
    if !(MIN_SPLIT_BYTES..=MAX_SPLIT_BYTES).contains(&bytes) {
        return Err("min-split-size: must be between 1M and 1024M".to_string());
    }
    Ok(())
}

fn normalize_checksum(raw: &str) -> Result<String, String> {
    reject_control_chars(raw, "checksum")?;
    let Some((algo, digest)) = raw.split_once('=') else {
        return Err("checksum: expected format 'sha-256=<hex>' or 'md5=<hex>'".to_string());
    };
    let algo_lower = algo.trim().to_ascii_lowercase();
    let digest = digest.trim();
    let expected_len = match algo_lower.as_str() {
        "adler32" => 8,
        "md5" => 32,
        "sha-1" => 40,
        "sha-224" => 56,
        "sha-256" => 64,
        "sha-384" => 96,
        "sha-512" => 128,
        _ => {
            return Err(format!(
                "checksum: unsupported algorithm '{algo_lower}' (use sha-256, sha-512, sha-1, or md5)"
            ));
        }
    };
    if digest.len() != expected_len || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "checksum: {algo_lower} requires {expected_len} hex characters"
        ));
    }
    Ok(format!("{algo_lower}={digest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_options_maps_file_transfer_and_behavior_flags() {
        let opts = TaskOptions {
            out: Some("custom.zip".into()),
            max_connection_per_server: Some("8".into()),
            split: Some("16".into()),
            min_split_size: Some("4M".into()),
            max_download_limit: Some("2.5M".into()),
            checksum: Some("MD5=d41d8cd98f00b204e9800998ecf8427e".into()),
            start_paused: true,
            allow_overwrite: true,
            ..TaskOptions::default()
        };

        let map = opts
            .build_aria2_options(Some(r"D:\Downloads"), true)
            .unwrap()
            .unwrap();
        let expected = [
            ("dir", r"D:\Downloads"),
            ("out", "custom.zip"),
            ("max-connection-per-server", "8"),
            ("split", "16"),
            ("min-split-size", "4M"),
            ("max-download-limit", "2.5M"),
            ("checksum", "md5=d41d8cd98f00b204e9800998ecf8427e"),
            ("pause", "true"),
            ("allow-overwrite", "true"),
            ("auto-file-renaming", "false"),
        ];
        for (key, val) in expected {
            assert_eq!(map.get(key), Some(&Value::String(val.into())), "key={key}");
        }

        // Multi-URL suppresses `out`.
        let multi = opts.build_aria2_options(None, false).unwrap().unwrap();
        assert!(!multi.contains_key("out"));
    }

    #[test]
    fn task_options_maps_http_headers_auth_and_proxy() {
        let opts = TaskOptions {
            user_agent: Some("Mozilla/5.0 Chrome/134".into()),
            referer: Some("https://example.com/page".into()),
            cookie: Some("session=abc; theme=dark".into()),
            custom_headers: Some("Authorization: Bearer tok123\n\nX-Custom-Id: 42".into()),
            http_user: Some("alice".into()),
            http_passwd: Some("s3cr3t".into()),
            all_proxy: Some("http://127.0.0.1:7890".into()),
            ..TaskOptions::default()
        };

        let map = opts.build_aria2_options(None, true).unwrap().unwrap();
        let expected = [
            ("user-agent", "Mozilla/5.0 Chrome/134"),
            ("referer", "https://example.com/page"),
            ("http-user", "alice"),
            ("http-passwd", "s3cr3t"),
            ("all-proxy", "http://127.0.0.1:7890"),
        ];
        for (key, val) in expected {
            assert_eq!(map.get(key), Some(&Value::String(val.into())), "key={key}");
        }
        assert_eq!(
            map.get("header"),
            Some(&Value::Array(vec![
                Value::String("Cookie: session=abc; theme=dark".into()),
                Value::String("Authorization: Bearer tok123".into()),
                Value::String("X-Custom-Id: 42".into()),
            ]))
        );
    }

    #[test]
    fn task_options_rejects_invalid_values_across_boundaries() {
        let invalid_cases = [
            TaskOptions {
                out: Some("../evil.exe".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                out: Some("D:evil.exe".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                user_agent: Some("Bad\r\nInjected: yes".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                custom_headers: Some("NoColonHeader".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                custom_headers: Some("EmptyVal:".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                all_proxy: Some("socks5://127.0.0.1:1080".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                max_connection_per_server: Some("32".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                split: Some("0".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                min_split_size: Some("512K".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                max_download_limit: Some("fast".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                checksum: Some("sha-256=deadbeef".into()),
                ..TaskOptions::default()
            },
            TaskOptions {
                checksum: Some("crc32=01234567".into()),
                ..TaskOptions::default()
            },
        ];

        for opts in invalid_cases {
            assert!(
                opts.build_aria2_options(None, true).is_err(),
                "expected invalid options to be rejected: {opts:?}"
            );
        }
    }

    #[test]
    fn task_options_handles_multibyte_utf8_cookie_and_empty_defaults() {
        assert_eq!(
            TaskOptions::default()
                .build_aria2_options(None, true)
                .unwrap(),
            None
        );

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
    }
}
