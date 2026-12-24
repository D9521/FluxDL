//! Public `BitTorrent` tracker list fetching sources and pure parser.

/// Primary and fallback mirrors for public `BitTorrent` trackers (`ngosang/trackerslist`).
pub const PUBLIC_TRACKER_SOURCES: &[&str] = &[
    "https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_best.txt",
    "https://cdn.jsdelivr.net/gh/ngosang/trackerslist@master/trackers_best.txt",
    "https://cf.trackerslist.com/best.txt",
];

/// Parses newline- or comma-separated tracker text into a deduplicated list of valid tracker URLs.
#[must_use]
pub fn parse_tracker_list(raw: &str) -> Vec<String> {
    let mut result = Vec::new();
    for line in raw.lines() {
        let trimmed_line = line.trim();
        if trimmed_line.is_empty() || trimmed_line.starts_with('#') {
            continue;
        }
        for segment in trimmed_line.split(',') {
            let candidate = segment.trim();
            if is_valid_tracker_url(candidate)
                && !result.iter().any(|existing| existing == candidate)
            {
                result.push(candidate.to_string());
            }
        }
    }
    result
}

/// Formats a slice of tracker URLs as aria2's comma-separated `bt-tracker` value.
#[must_use]
pub fn format_trackers_csv(trackers: &[String]) -> String {
    trackers.join(",")
}

fn is_valid_tracker_url(url: &str) -> bool {
    const PREFIXES: [&str; 5] = ["udp://", "http://", "https://", "ws://", "wss://"];

    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    PREFIXES.iter().any(|prefix| {
        url.len() > prefix.len()
            && url
                .as_bytes()
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tracker_list_filters_comments_blanks_invalid_and_deduplicates() {
        let raw = "\
# ngosang trackerslist
udp://tracker.opentrackr.org:1337/announce\r\n

  https://tracker.tamersunion.org:443/announce  
not-a-tracker
udp://tracker.opentrackr.org:1337/announce
http://tracker.openbittorrent.com:80/announce, wss://tracker.btorrent.xyz
ftp://unsupported.example.com/announce
udp://bad url with spaces:80/announce
";
        let parsed = parse_tracker_list(raw);
        assert_eq!(
            parsed,
            vec![
                "udp://tracker.opentrackr.org:1337/announce",
                "https://tracker.tamersunion.org:443/announce",
                "http://tracker.openbittorrent.com:80/announce",
                "wss://tracker.btorrent.xyz",
            ]
        );
        assert_eq!(
            format_trackers_csv(&parsed),
            "udp://tracker.opentrackr.org:1337/announce,https://tracker.tamersunion.org:443/announce,http://tracker.openbittorrent.com:80/announce,wss://tracker.btorrent.xyz"
        );
    }

    #[test]
    fn parse_tracker_list_handles_empty_input() {
        assert_eq!(
            parse_tracker_list("   \n# comment only\n"),
            Vec::<String>::new()
        );
    }
}
