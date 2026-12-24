//! Lightweight rotating file logger with automatic secret redaction for GUI release builds.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;
const LOG_FILE_NAME: &str = "fluxdl.log";
const BACKUP_FILE_NAME: &str = "fluxdl.log.1";

struct RotatingLogger {
    path: PathBuf,
    backup_path: PathBuf,
    file: Option<File>,
    written: u64,
    max_bytes: u64,
}

impl RotatingLogger {
    fn open(dir: &Path, max_bytes: u64) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(LOG_FILE_NAME);
        let backup_path = dir.join(BACKUP_FILE_NAME);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata().map_or(0, |meta| meta.len());
        Ok(Self {
            path,
            backup_path,
            file: Some(file),
            written,
            max_bytes: max_bytes.max(1024),
        })
    }

    fn write_entry(&mut self, level: &str, message: &str) {
        let sanitized = redact_secrets(message);
        let timestamp = unix_timestamp_string();
        let line = format!("[{timestamp}] [{level}] {sanitized}\n");
        let line_len = line.len() as u64;

        if self.written.saturating_add(line_len) > self.max_bytes {
            self.rotate();
        }

        if self.file.is_none() {
            self.file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .ok();
            self.written = self
                .file
                .as_ref()
                .and_then(|f| f.metadata().ok())
                .map_or(0, |meta| meta.len());
        }

        if let Some(file) = self.file.as_mut()
            && file.write_all(line.as_bytes()).is_ok()
        {
            let _flush = file.flush();
            self.written = self.written.saturating_add(line_len);
        }
    }

    fn rotate(&mut self) {
        if let Some(mut file) = self.file.take() {
            let _flush = file.flush();
        }
        let _remove = fs::remove_file(&self.backup_path);
        let _rename = fs::rename(&self.path, &self.backup_path);
        self.written = 0;
        self.file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&self.path)
            .ok();
    }
}

static LOGGER: OnceLock<Mutex<RotatingLogger>> = OnceLock::new();

/// Initializes the global rotating file logger in `log_dir` (`<data_dir>/logs`).
///
/// Subsequent calls are ignored once initialized and return the expected log path.
///
/// # Errors
///
/// Returns an `io::Error` if creating `log_dir` or opening `fluxdl.log` fails.
pub fn init_file_logger(log_dir: &Path) -> io::Result<PathBuf> {
    let path = log_dir.join(LOG_FILE_NAME);
    if LOGGER.get().is_some() {
        return Ok(path);
    }
    let logger = RotatingLogger::open(log_dir, MAX_LOG_BYTES)?;
    let _set = LOGGER.set(Mutex::new(logger));
    Ok(path)
}

/// Installs a process panic hook that flushes redacted panic details to `fluxdl.log`.
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("non-string panic payload");
        let loc = info.location().map_or_else(
            || "unknown location".to_string(),
            |l| format!("{}:{}:{}", l.file(), l.line(), l.column()),
        );
        write_log("FATAL", &format!("panic at {loc}: {payload}"));
        prev(info);
    }));
}

/// Logs an informational message to `fluxdl.log`.
pub fn info(message: &str) {
    write_log("INFO", message);
}

/// Logs a warning message to `fluxdl.log` (and stderr in debug builds).
pub fn warn(message: &str) {
    write_log("WARN", message);
}

/// Logs an error message to `fluxdl.log` (and stderr in debug builds).
pub fn error(message: &str) {
    write_log("ERROR", message);
}

fn write_log(level: &str, message: &str) {
    if let Some(lock) = LOGGER.get() {
        let mut guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.write_entry(level, message);
    }

    #[cfg(debug_assertions)]
    if level != "INFO" {
        let sanitized = redact_secrets(message);
        eprintln!("[{level}] {sanitized}");
    }
}

/// Redacts `rpc-secret=<val>` and `token:<val>` credentials from log messages.
#[must_use]
pub fn redact_secrets(raw: &str) -> String {
    let pass1 = redact_marker(raw, "rpc-secret=");
    redact_marker(&pass1, "token:")
}

fn redact_marker(input: &str, marker: &str) -> String {
    let lower = input.to_ascii_lowercase();
    if !lower.contains(marker) {
        return input.to_string();
    }

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = lower[cursor..].find(marker) {
        let start = cursor + rel;
        let val_start = start + marker.len();
        out.push_str(&input[cursor..val_start]);

        let rest = &input[val_start..];
        let val_len = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '&' | ']' | '}' | ';' | ')')
            })
            .unwrap_or(rest.len());

        if val_len > 0 {
            out.push_str("[REDACTED]");
        }
        cursor = val_start + val_len;
    }
    out.push_str(&input[cursor..]);
    out
}

fn unix_timestamp_string() -> String {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(dur) => format!("{}.{:03}", dur.as_secs(), dur.subsec_millis()),
        Err(_) => "0.000".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_secrets_masks_rpc_secret_and_token_values() {
        let sample = "spawn --rpc-secret=my_super_secret_123 failed with [\"token:abcDEF999\"]";
        let redacted = redact_secrets(sample);
        assert!(!redacted.contains("my_super_secret_123"));
        assert!(!redacted.contains("abcDEF999"));
        assert!(redacted.contains("--rpc-secret=[REDACTED]"));
        assert!(redacted.contains("\"token:[REDACTED]\""));
    }

    #[test]
    fn rotating_logger_rotates_when_exceeding_max_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let mut logger = RotatingLogger::open(dir.path(), 1024).unwrap();
        let payload = "x".repeat(400);
        for _ in 0..5 {
            logger.write_entry("INFO", &payload);
        }

        let current = dir.path().join(LOG_FILE_NAME);
        let backup = dir.path().join(BACKUP_FILE_NAME);
        assert!(current.is_file());
        assert!(backup.is_file());
        assert!(fs::metadata(&current).unwrap().len() <= 1024);
    }
}
