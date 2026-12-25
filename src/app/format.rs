//! Locale-independent byte, speed, and ETA formatting helpers.

/// Formats a byte count using 1024-based binary units with ~3 significant digits.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "display formatting keeps at most 3 significant digits"
    )]
    let mut value = bytes as f64;
    let mut unit_idx = 0usize;
    // Promote at 1023.5 so `{val:.0}` never rounds up to "1024 <unit>".
    while value >= 1023.5 && unit_idx + 1 < UNITS.len() {
        value /= 1024.0;
        unit_idx += 1;
    }

    let unit = UNITS.get(unit_idx).copied().unwrap_or("TB");
    format!("{} {unit}", format_sig3(value))
}

/// Formats a transfer speed in bytes/sec, returning an empty string when `bytes_per_sec == 0`.
#[must_use]
pub fn format_speed(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        return String::new();
    }
    format!("{}/s", format_bytes(bytes_per_sec))
}

/// Formats a transfer speed in bytes/sec, displaying `"0 B/s"` when idle (for the status bar).
#[must_use]
pub fn format_speed_or_zero(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        return "0 B/s".to_string();
    }
    format!("{}/s", format_bytes(bytes_per_sec))
}

/// Formats remaining time as `m:ss`, `h:mm:ss`, `"∞"` (> 99h), or `""` when `speed == 0`.
#[must_use]
pub fn format_eta(remaining_bytes: u64, speed_bytes_per_sec: u64) -> String {
    if speed_bytes_per_sec == 0 {
        return String::new();
    }
    let total_secs = remaining_bytes / speed_bytes_per_sec;
    if total_secs > 99 * 3600 {
        return "∞".to_string();
    }
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins}:{secs:02}")
    }
}

fn format_sig3(val: f64) -> String {
    let raw = if val < 10.0 {
        format!("{val:.2}")
    } else if val < 100.0 {
        format!("{val:.1}")
    } else {
        format!("{val:.0}")
    };

    if raw.contains('.') {
        raw.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_units_and_precision() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(1_048_575), "1 MB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(12_897_485), "12.3 MB");
        assert_eq!(format_bytes(1_299_227_607), "1.21 GB");
        assert_eq!(format_bytes(512 * 1024 * 1024), "512 MB");
    }

    #[test]
    fn format_speed_variants() {
        assert_eq!(format_speed(0), "");
        assert_eq!(format_speed(1536), "1.5 KB/s");
        assert_eq!(format_speed_or_zero(0), "0 B/s");
        assert_eq!(format_speed_or_zero(2 * 1024 * 1024), "2 MB/s");
    }

    #[test]
    fn format_eta_ranges() {
        assert_eq!(format_eta(1000, 0), "");
        assert_eq!(format_eta(0, 100), "0:00");
        assert_eq!(format_eta(312 * 100, 100), "5:12");
        assert_eq!(format_eta(3665 * 100, 100), "1:01:05");
        assert_eq!(format_eta(99 * 3600, 1), "99:00:00");
        assert_eq!(format_eta(99 * 3600 + 1, 1), "∞");
    }
}
