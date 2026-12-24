//! Line-level lossless parser and patcher for `aria2.conf`.

use std::collections::BTreeMap;
use std::fmt;

const MANAGED_MARKER: &str = "# ==== FluxDL managed settings ====";

/// Line ending style detected from or applied to a configuration file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    CrLf,
}

impl Eol {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }

    fn platform_default() -> Self {
        if cfg!(windows) { Self::CrLf } else { Self::Lf }
    }
}

/// Syntax issue discovered while parsing a line in `aria2.conf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseIssue {
    /// 1-based line number in the document.
    pub line: usize,
    pub kind: IssueKind,
}

/// Classification of line-level syntax issues matching aria2 `OptionParser` semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    MissingEquals,
    EmptyKey,
    IndentedComment,
}

/// Outcome of calling [`ConfDocument::set`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchOutcome {
    Unchanged,
    Updated,
    Uncommented,
    Appended,
}

/// Validation error returned when setting an invalid key or value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchError {
    InvalidKey,
    InvalidValue,
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKey => f.write_str("invalid aria2 option key"),
            Self::InvalidValue => f.write_str("invalid aria2 option value"),
        }
    }
}

impl std::error::Error for PatchError {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    Blank(String),
    Comment(String),
    Entry {
        raw: String,
        key: String,
        value: String,
        value_start: usize,
    },
    Invalid {
        raw: String,
        kind: IssueKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredLine {
    line: Line,
    // Store per-line terminator so unmodified mixed-EOL files round-trip byte-identically.
    eol: Option<Eol>,
}

/// Lossless line-oriented representation of an `aria2.conf` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfDocument {
    lines: Vec<StoredLine>,
    eol: Eol,
    bom: bool,
}

impl ConfDocument {
    /// Parses `aria2.conf` text without failing.
    ///
    /// Unmodified documents always round-trip byte-identically via [`ConfDocument::render`].
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let (bom, body) = match text.strip_prefix('\u{FEFF}') {
            Some(stripped) => (true, stripped),
            None => (false, text),
        };

        let mut lines = Vec::new();
        let mut first_eol = None;

        if !body.is_empty() {
            let mut start = 0usize;
            for (idx, ch) in body.char_indices() {
                if ch == '\n' {
                    let segment = &body[start..idx];
                    let (raw, line_eol) = match segment.strip_suffix('\r') {
                        Some(no_cr) => (no_cr, Eol::CrLf),
                        None => (segment, Eol::Lf),
                    };
                    if first_eol.is_none() {
                        first_eol = Some(line_eol);
                    }
                    lines.push(StoredLine {
                        line: parse_line(raw),
                        eol: Some(line_eol),
                    });
                    start = idx + 1;
                }
            }

            if start < body.len() {
                let raw = &body[start..];
                lines.push(StoredLine {
                    line: parse_line(raw),
                    eol: None,
                });
            }
        }

        Self {
            lines,
            eol: first_eol.unwrap_or_else(Eol::platform_default),
            bom,
        }
    }

    /// Renders the document back to text, preserving untouched lines, BOM, EOLs, and trailing newline state.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        if self.bom {
            out.push('\u{FEFF}');
        }
        for stored in &self.lines {
            out.push_str(stored.line.as_raw());
            if let Some(eol) = stored.eol {
                out.push_str(eol.as_str());
            }
        }
        out
    }

    /// Returns the effective (last) value for `key`, if present.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.get_with_line(key).map(|(value, _)| value)
    }

    /// Returns the effective (last) value and 1-based line number for `key`, if present.
    #[must_use]
    pub fn get_with_line(&self, key: &str) -> Option<(&str, usize)> {
        self.lines
            .iter()
            .enumerate()
            .rev()
            .find_map(|(idx, stored)| match &stored.line {
                Line::Entry { key: k, value, .. } if k == key => Some((value.as_str(), idx + 1)),
                _ => None,
            })
    }

    /// Returns the 1-based line number of the effective (last) entry for `key`, if present.
    #[must_use]
    pub fn line_of(&self, key: &str) -> Option<usize> {
        self.get_with_line(key).map(|(_, line)| line)
    }

    /// Returns a map of all effective key/value pairs (later duplicates override earlier ones).
    #[must_use]
    pub fn effective(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for stored in &self.lines {
            if let Line::Entry { key, value, .. } = &stored.line {
                map.insert(key.clone(), value.clone());
            }
        }
        map
    }

    /// Returns all line-level syntax issues in line order.
    #[must_use]
    pub fn issues(&self) -> Vec<ParseIssue> {
        self.lines
            .iter()
            .enumerate()
            .filter_map(|(idx, stored)| match stored.line {
                Line::Invalid { kind, .. } => Some(ParseIssue {
                    line: idx + 1,
                    kind,
                }),
                _ => None,
            })
            .collect()
    }

    /// Updates, uncomments, or appends `key=value` losslessly.
    ///
    /// Leading and trailing whitespace on `value` is trimmed to match aria2 `OptionParser`
    /// round-trip semantics.
    ///
    /// # Errors
    ///
    /// Returns [`PatchError::InvalidKey`] or [`PatchError::InvalidValue`] if `key` or `value`
    /// is invalid.
    pub fn set(&mut self, key: &str, value: &str) -> Result<PatchOutcome, PatchError> {
        if !is_valid_key(key) {
            return Err(PatchError::InvalidKey);
        }
        if !is_valid_value(value) {
            return Err(PatchError::InvalidValue);
        }
        let value = value.trim();

        if let Some(outcome) = self.try_update_existing(key, value) {
            return Ok(outcome);
        }
        if self.try_uncomment_option(key, value) {
            return Ok(PatchOutcome::Uncommented);
        }

        self.append_managed_entry(key, value);
        Ok(PatchOutcome::Appended)
    }

    /// Comments out every active entry for `key`, returning whether any line changed.
    pub fn unset(&mut self, key: &str) -> bool {
        let mut changed = false;
        for stored in &mut self.lines {
            if let Line::Entry { raw, key: k, .. } = &stored.line
                && k == key
            {
                stored.line = Line::Comment(format!("#{raw}"));
                changed = true;
            }
        }
        changed
    }

    /// Comments out every active entry for `key` while scrubbing its value (`#<key>=`),
    /// preventing revoked secrets from remaining in plaintext on disk.
    pub fn unset_scrubbed(&mut self, key: &str) -> bool {
        let mut changed = false;
        for stored in &mut self.lines {
            if let Line::Entry { key: k, .. } = &stored.line
                && k == key
            {
                stored.line = Line::Comment(format!("#{key}="));
                changed = true;
            }
        }
        changed
    }

    fn try_update_existing(&mut self, key: &str, value: &str) -> Option<PatchOutcome> {
        let stored = self
            .lines
            .iter_mut()
            .rev()
            .find(|stored| matches!(&stored.line, Line::Entry { key: k, .. } if k == key))?;
        let Line::Entry {
            raw,
            value: existing,
            value_start,
            ..
        } = &mut stored.line
        else {
            return None;
        };

        if existing == value {
            return Some(PatchOutcome::Unchanged);
        }

        let prefix = raw.get(..*value_start).unwrap_or("");
        let mut patched = String::with_capacity(prefix.len() + value.len());
        patched.push_str(prefix);
        patched.push_str(value);
        *raw = patched;
        *existing = value.to_string();
        Some(PatchOutcome::Updated)
    }

    fn try_uncomment_option(&mut self, key: &str, value: &str) -> bool {
        let Some(stored) = self
            .lines
            .iter_mut()
            .rev()
            .find(|stored| match &stored.line {
                Line::Comment(raw) => is_commented_option(raw, key),
                _ => false,
            })
        else {
            return false;
        };

        stored.line = Line::new_entry(key, value);
        true
    }

    fn append_managed_entry(&mut self, key: &str, value: &str) {
        self.ensure_trailing_newline();

        let has_marker = self.lines.iter().any(|stored| match &stored.line {
            Line::Comment(raw) => raw == MANAGED_MARKER,
            _ => false,
        });

        if !has_marker {
            let needs_blank_separator = self
                .lines
                .last()
                .is_some_and(|last| !matches!(&last.line, Line::Blank(s) if s.is_empty()));
            if needs_blank_separator {
                self.lines.push(StoredLine {
                    line: Line::Blank(String::new()),
                    eol: Some(self.eol),
                });
            }
            self.lines.push(StoredLine {
                line: Line::Comment(MANAGED_MARKER.to_string()),
                eol: Some(self.eol),
            });
        }

        self.lines.push(StoredLine {
            line: Line::new_entry(key, value),
            eol: Some(self.eol),
        });
    }

    fn ensure_trailing_newline(&mut self) {
        if let Some(last) = self.lines.last_mut()
            && last.eol.is_none()
        {
            last.eol = Some(self.eol);
        }
    }
}

impl Line {
    fn new_entry(key: &str, value: &str) -> Self {
        Self::Entry {
            raw: format!("{key}={value}"),
            key: key.to_string(),
            value: value.to_string(),
            value_start: key.len() + 1,
        }
    }

    fn as_raw(&self) -> &str {
        match self {
            Self::Blank(raw)
            | Self::Comment(raw)
            | Self::Invalid { raw, .. }
            | Self::Entry { raw, .. } => raw,
        }
    }
}

fn parse_line(raw: &str) -> Line {
    // In aria2 OptionParser, only '#' at byte 0 begins a comment.
    if raw.starts_with('#') {
        return Line::Comment(raw.to_string());
    }
    if raw.trim().is_empty() {
        return Line::Blank(raw.to_string());
    }
    if raw.trim_start().starts_with('#') {
        return Line::Invalid {
            raw: raw.to_string(),
            kind: IssueKind::IndentedComment,
        };
    }

    let Some((key_raw, after_eq)) = raw.split_once('=') else {
        return Line::Invalid {
            raw: raw.to_string(),
            kind: IssueKind::MissingEquals,
        };
    };

    let key = key_raw.trim();
    if key.is_empty() {
        return Line::Invalid {
            raw: raw.to_string(),
            kind: IssueKind::EmptyKey,
        };
    }

    let trimmed_start = after_eq.trim_start();
    let leading_ws = after_eq.len() - trimmed_start.len();
    let value_start = key_raw.len() + 1 + leading_ws;
    let value = trimmed_start.trim_end();

    Line::Entry {
        raw: raw.to_string(),
        key: key.to_string(),
        value: value.to_string(),
        value_start,
    }
}

fn is_commented_option(raw: &str, key: &str) -> bool {
    let after_hashes = raw.trim_start_matches('#');
    let after_ws = after_hashes.trim_start();
    let Some(rest) = after_ws.strip_prefix(key) else {
        return false;
    };
    rest.trim_start().starts_with('=')
}

fn is_valid_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_value(value: &str) -> bool {
    !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_byte_identical_variants() {
        let cases = [
            "",
            "\n",
            "\r\n",
            "\u{FEFF}",
            "\u{FEFF}# header\r\n\r\ndir = D:\\下載\r\n  # indented comment\r\nno_equals\r\n=empty_key\r\n",
            "# unix\n\nsplit=5\nmax-tries=3",
            "  \t \n# comment\ndir=C:\\a#b\n",
        ];

        for input in cases {
            let doc = ConfDocument::parse(input);
            assert_eq!(doc.render(), input, "round-trip mismatch for {input:?}");
        }
    }

    #[test]
    fn set_modifies_only_target_line_and_preserves_unknown_and_comments() {
        let input = "\
# User header
unknown-advanced-opt=foo=bar#baz

# Another comment
split = 5
max-concurrent-downloads = 5
";
        let mut doc = ConfDocument::parse(input);
        let outcome = doc.set("split", "16").unwrap();
        assert_eq!(outcome, PatchOutcome::Updated);

        let rendered = doc.render();
        let before_lines: Vec<&str> = input.lines().collect();
        let after_lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(before_lines.len(), after_lines.len());

        for (idx, (b, a)) in before_lines.iter().zip(after_lines.iter()).enumerate() {
            if idx == 4 {
                assert_eq!(*a, "split = 16");
            } else {
                assert_eq!(a, b, "line {} unexpectedly changed", idx + 1);
            }
        }
        assert_eq!(doc.get("unknown-advanced-opt"), Some("foo=bar#baz"));
    }

    #[test]
    fn set_unchanged_returns_unchanged_and_preserves_whitespace() {
        let input = "  split  =  5\n";
        let mut doc = ConfDocument::parse(input);
        assert_eq!(doc.set("split", "5").unwrap(), PatchOutcome::Unchanged);
        assert_eq!(doc.render(), input);

        assert_eq!(doc.set("split", "10").unwrap(), PatchOutcome::Updated);
        assert_eq!(doc.render(), "  split  =  10\n");
    }

    #[test]
    fn duplicate_keys_patch_only_last_occurrence() {
        let input = "split=2\n# mid\nsplit = 5\n";
        let mut doc = ConfDocument::parse(input);
        assert_eq!(doc.get("split"), Some("5"));
        assert_eq!(doc.line_of("split"), Some(3));

        assert_eq!(doc.set("split", "8").unwrap(), PatchOutcome::Updated);
        assert_eq!(doc.render(), "split=2\n# mid\nsplit = 8\n");
        assert_eq!(doc.get("split"), Some("8"));
    }

    #[test]
    fn uncomment_exact_key_only() {
        let input = "\
# split the file into pieces
#splitter=1
#split=5
# split = 5
##split=5
";
        let mut doc = ConfDocument::parse(input);
        assert_eq!(doc.set("split", "16").unwrap(), PatchOutcome::Uncommented);
        assert_eq!(
            doc.render(),
            "\
# split the file into pieces
#splitter=1
#split=5
# split = 5
split=16
"
        );

        // Next uncomment picks the second-to-last if first was active, or wait:
        // test `#split=5` and `# split = 5` individually as well.
        let mut doc2 = ConfDocument::parse("# split the file into pieces\n#splitter=1\n#split=5\n");
        assert_eq!(doc2.set("split", "12").unwrap(), PatchOutcome::Uncommented);
        assert_eq!(
            doc2.render(),
            "# split the file into pieces\n#splitter=1\nsplit=12\n"
        );

        let mut doc3 = ConfDocument::parse("# split = 5\n");
        assert_eq!(doc3.set("split", "12").unwrap(), PatchOutcome::Uncommented);
        assert_eq!(doc3.render(), "split=12\n");
    }

    #[test]
    fn append_missing_keys_creates_single_managed_block_and_preserves_crlf() {
        let input = "dir=D:\\dl\r\n";
        let mut doc = ConfDocument::parse(input);

        assert_eq!(doc.set("split", "16").unwrap(), PatchOutcome::Appended);
        assert_eq!(doc.set("max-tries", "10").unwrap(), PatchOutcome::Appended);

        let expected = concat!(
            "dir=D:\\dl\r\n",
            "\r\n",
            "# ==== FluxDL managed settings ====\r\n",
            "split=16\r\n",
            "max-tries=10\r\n",
        );
        assert_eq!(doc.render(), expected);
    }

    #[test]
    fn append_without_trailing_newline_does_not_glue_lines() {
        let input = "dir=D:\\dl";
        let mut doc = ConfDocument::parse(input);
        assert_eq!(doc.set("split", "8").unwrap(), PatchOutcome::Appended);

        let eol = if cfg!(windows) { "\r\n" } else { "\n" };
        let expected =
            format!("dir=D:\\dl{eol}{eol}# ==== FluxDL managed settings ===={eol}split=8{eol}");
        assert_eq!(doc.render(), expected);
    }

    #[test]
    fn unset_comments_out_all_duplicates() {
        let input = "all-proxy=http://127.0.0.1:7890\n# keep\nall-proxy = http://127.0.0.1:8080\n";
        let mut doc = ConfDocument::parse(input);
        assert!(doc.unset("all-proxy"));
        assert!(!doc.unset("all-proxy"));
        assert_eq!(doc.get("all-proxy"), None);
        assert_eq!(
            doc.render(),
            "#all-proxy=http://127.0.0.1:7890\n# keep\n#all-proxy = http://127.0.0.1:8080\n"
        );
    }

    #[test]
    fn values_with_hash_equals_windows_path_and_unicode() {
        let input = "dir=D:\\下載\\#temp=1\nheader=X-Test: a=b#c\n";
        let doc = ConfDocument::parse(input);
        assert_eq!(doc.get("dir"), Some("D:\\下載\\#temp=1"));
        assert_eq!(doc.get("header"), Some("X-Test: a=b#c"));
        assert_eq!(doc.issues(), Vec::new());
    }

    #[test]
    fn set_trims_surrounding_whitespace_for_aria2_round_trip_consistency() {
        let mut doc = ConfDocument::parse("rpc-secret=old\n");
        assert_eq!(
            doc.set("rpc-secret", "  mytoken  "),
            Ok(PatchOutcome::Updated)
        );
        assert_eq!(doc.get("rpc-secret"), Some("mytoken"));
        let reparsed = ConfDocument::parse(&doc.render());
        assert_eq!(reparsed.get("rpc-secret"), Some("mytoken"));
    }

    #[test]
    fn issues_report_exact_line_and_kind_without_breaking_other_lines() {
        let input = "\
# valid comment
  # indented comment
split=16
missing_equals_line
 = empty_key
dir=D:\\下載
";
        let doc = ConfDocument::parse(input);
        assert_eq!(
            doc.issues(),
            vec![
                ParseIssue {
                    line: 2,
                    kind: IssueKind::IndentedComment,
                },
                ParseIssue {
                    line: 4,
                    kind: IssueKind::MissingEquals,
                },
                ParseIssue {
                    line: 5,
                    kind: IssueKind::EmptyKey,
                },
            ]
        );
        assert_eq!(doc.get("split"), Some("16"));
        assert_eq!(doc.get("dir"), Some("D:\\下載"));
        assert_eq!(doc.effective().len(), 2);
    }

    #[test]
    fn invalid_key_and_value_return_patch_error() {
        let mut doc = ConfDocument::parse("");
        assert_eq!(doc.set("", "1"), Err(PatchError::InvalidKey));
        assert_eq!(doc.set("-split", "1"), Err(PatchError::InvalidKey));
        assert_eq!(doc.set("Split", "1"), Err(PatchError::InvalidKey));
        assert_eq!(doc.set("split_x", "1"), Err(PatchError::InvalidKey));
        assert_eq!(doc.set("split", "1\n2"), Err(PatchError::InvalidValue));
        assert_eq!(doc.set("split", "1\r2"), Err(PatchError::InvalidValue));
        assert_eq!(doc.set("split", "1\0"), Err(PatchError::InvalidValue));
        assert_eq!(doc.set("0day", "ok"), Ok(PatchOutcome::Appended));
    }
}
