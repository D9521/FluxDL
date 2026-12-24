//! Value validators for UI-exposed aria2 settings.

use super::{ValueError, ValueKind};

/// Validates a setting value against its [`ValueKind`].
///
/// # Errors
///
/// Returns [`ValueError`] if `v` contains control characters or violates `kind`.
pub fn validate(kind: &ValueKind, v: &str) -> Result<(), ValueError> {
    if v.chars().any(char::is_control) {
        return Err(ValueError::InvalidControlChar);
    }

    match kind {
        ValueKind::Path => ensure(!v.trim().is_empty(), ValueError::EmptyPath),
        ValueKind::Int { min, max } => validate_int(v, *min, *max),
        ValueKind::Speed => ensure(is_valid_speed(v), ValueError::InvalidSpeed),
        ValueKind::ByteSize => ensure(is_valid_byte_size(v), ValueError::InvalidByteSize),
        ValueKind::Ratio => ensure(is_valid_ratio(v), ValueError::InvalidRatio),
        ValueKind::Proxy => ensure(is_valid_proxy(v), ValueError::InvalidProxy),
        ValueKind::Secret | ValueKind::Text => Ok(()),
        ValueKind::Bool => ensure(matches!(v, "true" | "false"), ValueError::InvalidBool),
        ValueKind::Enum(allowed) => ensure(allowed.contains(&v), ValueError::InvalidEnum),
        ValueKind::PortRange => ensure(is_valid_port_range(v), ValueError::InvalidPortRange),
    }
}

fn ensure(valid: bool, err: ValueError) -> Result<(), ValueError> {
    if valid { Ok(()) } else { Err(err) }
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

fn split_unit_multiplier(v: &str) -> (&str, u64) {
    if let Some(core) = v.strip_suffix(['K', 'k']) {
        (core, 1024)
    } else if let Some(core) = v.strip_suffix(['M', 'm']) {
        (core, 1024 * 1024)
    } else {
        (v, 1)
    }
}

fn is_valid_speed(v: &str) -> bool {
    let (core, mult) = split_unit_multiplier(v);
    if !is_unsigned_decimal(core) {
        return false;
    }
    if let Some((int_part, _)) = core.split_once('.') {
        int_part
            .parse::<u64>()
            .ok()
            .and_then(|n| n.checked_mul(mult))
            .is_some()
    } else {
        core.parse::<u64>()
            .ok()
            .and_then(|n| n.checked_mul(mult))
            .is_some()
    }
}

fn is_valid_byte_size(v: &str) -> bool {
    let (core, mult) = split_unit_multiplier(v);
    if core.is_empty() || !core.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    core.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .is_some()
}

fn parse_nonzero_port(s: &str) -> Option<u16> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u16>().ok().filter(|&port| port >= 1)
}

fn is_valid_port_range(v: &str) -> bool {
    if v.is_empty() {
        return false;
    }
    for segment in v.split(',') {
        let seg = segment.trim();
        if let Some((start_s, end_s)) = seg.split_once('-') {
            let (Some(start), Some(end)) = (parse_nonzero_port(start_s), parse_nonzero_port(end_s))
            else {
                return false;
            };
            if start > end {
                return false;
            }
        } else if parse_nonzero_port(seg).is_none() {
            return false;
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
    let Some(rest) = strip_proxy_scheme(v) else {
        return false;
    };
    // Reject path/query/fragment anywhere after the scheme, including before `@`.
    if rest.contains(['/', '?', '#']) {
        return false;
    }
    let Some(host_port) = strip_proxy_userinfo(rest) else {
        return false;
    };
    let Some((_host, port_str)) = split_proxy_host_port(host_port) else {
        return false;
    };
    parse_nonzero_port(port_str).is_some()
}

fn strip_proxy_scheme(v: &str) -> Option<&str> {
    match v.split_once("://") {
        Some(("http" | "https", after)) => Some(after),
        Some(_) => None,
        None => Some(v),
    }
}

fn strip_proxy_userinfo(rest: &str) -> Option<&str> {
    match rest.rsplit_once('@') {
        Some((userinfo, after_at)) => {
            let (user, _pass) = userinfo.split_once(':')?;
            (!user.is_empty()).then_some(after_at)
        }
        None => Some(rest),
    }
}

fn split_proxy_host_port(host_port: &str) -> Option<(&str, &str)> {
    if host_port.is_empty() {
        return None;
    }
    if let Some(after_open) = host_port.strip_prefix('[') {
        let (ipv6_host, after_close) = after_open.split_once(']')?;
        if ipv6_host.is_empty() {
            return None;
        }
        let port = after_close.strip_prefix(':')?;
        return Some((ipv6_host, port));
    }
    let (host, port) = host_port.rsplit_once(':')?;
    if host.is_empty() || host.contains(':') {
        return None;
    }
    Some((host, port))
}

#[cfg(test)]
mod tests {
    use super::super::{FILE_ALLOCATION_VALUES, ValueError, ValueKind};
    use super::validate;

    #[test]
    fn validate_bool_secret_and_enum() {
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
        assert_eq!(
            validate(&ValueKind::Enum(FILE_ALLOCATION_VALUES), "falloc"),
            Ok(())
        );
        assert_eq!(
            validate(&ValueKind::Enum(FILE_ALLOCATION_VALUES), "invalid"),
            Err(ValueError::InvalidEnum)
        );
    }

    #[test]
    fn validate_byte_size_and_port_range() {
        for ok in ["0", "32M", "512k"] {
            assert_eq!(validate(&ValueKind::ByteSize, ok), Ok(()));
        }
        for bad in ["1.5M", "99999999999999999999M"] {
            assert_eq!(
                validate(&ValueKind::ByteSize, bad),
                Err(ValueError::InvalidByteSize)
            );
        }
        for ok in ["6881-6999", "6881,6900-6910"] {
            assert_eq!(validate(&ValueKind::PortRange, ok), Ok(()));
        }
        for bad in ["7000-6000", "0-100", "+6881", "+6881-6999"] {
            assert_eq!(
                validate(&ValueKind::PortRange, bad),
                Err(ValueError::InvalidPortRange),
                "expected {bad:?} to fail port-range validation"
            );
        }
    }

    #[test]
    fn validate_path_and_int() {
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
    }

    #[test]
    fn validate_speed_and_ratio() {
        for ok in ["0", "512K", "1.5m"] {
            assert_eq!(validate(&ValueKind::Speed, ok), Ok(()));
        }
        for bad in ["10G", ".5M", "", "99999999999999999999999M"] {
            assert_eq!(
                validate(&ValueKind::Speed, bad),
                Err(ValueError::InvalidSpeed)
            );
        }
        for ok in ["0", "1.0", "2.5"] {
            assert_eq!(validate(&ValueKind::Ratio, ok), Ok(()));
        }
        for bad in ["-1.0", "NaN"] {
            assert_eq!(
                validate(&ValueKind::Ratio, bad),
                Err(ValueError::InvalidRatio)
            );
        }
    }

    #[test]
    fn validate_proxy_accepts_valid_and_rejects_malformed() {
        for ok in [
            "",
            "127.0.0.1:7890",
            "http://127.0.0.1:7890",
            "https://user:pass@proxy.local:8443",
            "http://[::1]:7890",
        ] {
            assert_eq!(validate(&ValueKind::Proxy, ok), Ok(()));
        }
        for bad in [
            "socks5://127.0.0.1:1080",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1",
            "http://:7890",
            "http://evil.com/path?a:b@127.0.0.1:7890",
        ] {
            assert_eq!(
                validate(&ValueKind::Proxy, bad),
                Err(ValueError::InvalidProxy),
                "expected proxy {bad:?} to be rejected"
            );
        }
    }
}
