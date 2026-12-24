use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[test]
fn zh_tw_po_covers_all_slint_tr_strings_without_orphans_or_placeholder_drift() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ui_dir = manifest_dir.join("ui");
    let po_path = ui_dir.join("translations/zh_TW/LC_MESSAGES/fluxdl.po");

    let mut slint_files = Vec::new();
    collect_slint_files(&ui_dir, &mut slint_files);
    assert!(!slint_files.is_empty(), "expected .slint files under ui/");

    let mut used_strings = BTreeSet::new();
    for file in &slint_files {
        let src = fs::read_to_string(file).expect("read .slint file");
        extract_tr_strings(&src, &mut used_strings);
    }
    assert!(
        !used_strings.is_empty(),
        "expected @tr(...) calls in .slint files"
    );

    let po_content = fs::read_to_string(&po_path).expect("read zh_TW fluxdl.po");
    let translations = parse_po_entries(&po_content);

    let missing: Vec<&String> = used_strings
        .iter()
        .filter(|msgid| {
            translations
                .get(*msgid)
                .is_none_or(|msgstr| msgstr.trim().is_empty())
        })
        .collect();
    assert!(
        missing.is_empty(),
        "missing or empty zh_TW translations for {} strings:\n{:#?}",
        missing.len(),
        missing
    );

    let orphans: Vec<&String> = translations
        .keys()
        .filter(|msgid| !used_strings.contains(*msgid))
        .collect();
    assert!(
        orphans.is_empty(),
        "obsolete/orphan msgid entries in zh_TW fluxdl.po ({}):\n{:#?}",
        orphans.len(),
        orphans
    );

    assert_placeholders_and_terms(&translations);
}

fn assert_placeholders_and_terms(translations: &BTreeMap<String, String>) {
    let mut placeholder_mismatches = Vec::new();
    for (msgid, msgstr) in translations {
        let src_ph = extract_placeholders(msgid);
        let dst_ph = extract_placeholders(msgstr);
        if src_ph != dst_ph {
            placeholder_mismatches.push((msgid, msgstr, src_ph, dst_ph));
        }
    }
    assert!(
        placeholder_mismatches.is_empty(),
        "placeholder mismatch between msgid and msgstr ({}):\n{:#?}",
        placeholder_mismatches.len(),
        placeholder_mismatches
    );

    let bad_terms: Vec<(&String, &String)> = translations
        .iter()
        .filter(|(_, msgstr)| msgstr.contains("設置") || msgstr.contains("全局"))
        .collect();
    assert!(
        bad_terms.is_empty(),
        "non-Taiwan terminology (設置/全局) found in zh_TW fluxdl.po:\n{bad_terms:#?}",
    );
}

fn extract_placeholders(text: &str) -> BTreeMap<usize, usize> {
    let bytes = text.as_bytes();
    let mut counts = BTreeMap::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > start
                && bytes.get(j) == Some(&b'}')
                && let Ok(idx) = text[start..j].parse::<usize>()
            {
                *counts.entry(idx).or_insert(0) += 1;
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    counts
}

fn collect_slint_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in fs::read_dir(dir).expect("read ui dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_slint_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("slint") {
            out.push(path);
        }
    }
}

fn extract_tr_strings(src: &str, out: &mut BTreeSet<String>) {
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip `//` line comments and `/* ... */` block comments.
        if bytes.get(i..i + 2) == Some(b"//") {
            i = skip_until_byte(bytes, i + 2, b'\n');
            continue;
        }
        if bytes.get(i..i + 2) == Some(b"/*") {
            i = skip_block_comment(bytes, i + 2);
            continue;
        }
        // Skip plain string literals outside `@tr(...)` so `http://` never triggers comment skip.
        if bytes[i] == b'"'
            && let Some((_, next_idx)) = read_quoted_literal(src, i)
        {
            i = next_idx;
            continue;
        }
        if bytes.get(i..i + 4) == Some(b"@tr(")
            && let Some((text, next_idx)) = parse_tr_literal(src, i + 4)
        {
            out.insert(text);
            i = next_idx;
            continue;
        }
        i += 1;
    }
}

fn skip_until_byte(bytes: &[u8], mut i: usize, target: u8) -> usize {
    while i < bytes.len() {
        if bytes[i] == target {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn skip_block_comment(bytes: &[u8], mut i: usize) -> usize {
    while i + 1 < bytes.len() {
        if &bytes[i..i + 2] == b"*/" {
            return i + 2;
        }
        i += 1;
    }
    bytes.len()
}

fn parse_tr_literal(src: &str, mut j: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    j = skip_ws(bytes, j);
    let (first, after_first) = read_quoted_literal(src, j)?;
    j = skip_ws(bytes, after_first);
    // Support `@tr("ctx" => "msg")` by extracting the message literal after `=>`.
    if bytes.get(j..j + 2) == Some(b"=>") {
        j = skip_ws(bytes, j + 2);
        return read_quoted_literal(src, j);
    }
    Some((first, after_first))
}

fn skip_ws(bytes: &[u8], mut j: usize) -> usize {
    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
        j += 1;
    }
    j
}

fn read_quoted_literal(src: &str, mut j: usize) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    if bytes.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    let start = j;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
        } else if bytes[j] == b'"' {
            return Some((src[start..j].to_string(), j + 1));
        } else {
            j += 1;
        }
    }
    None
}

fn parse_po_entries(po: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut cur_id: Option<String> = None;
    let mut cur_str: Option<String> = None;
    let mut in_str = false;
    let mut is_fuzzy = false;

    for raw_line in po.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush_po_entry(&mut map, &mut cur_id, &mut cur_str, is_fuzzy);
            in_str = false;
            is_fuzzy = false;
            continue;
        }
        if line.starts_with('#') {
            if line.starts_with("#,") && line.contains("fuzzy") {
                is_fuzzy = true;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush_po_entry(&mut map, &mut cur_id, &mut cur_str, is_fuzzy);
            cur_id = Some(unquote_po_segment(rest));
            cur_str = None;
            in_str = false;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            cur_str = Some(unquote_po_segment(rest));
            in_str = true;
        } else if line.starts_with('"') {
            let seg = unquote_po_segment(line);
            let target = if in_str { &mut cur_str } else { &mut cur_id };
            if let Some(buf) = target.as_mut() {
                buf.push_str(&seg);
            }
        }
    }

    flush_po_entry(&mut map, &mut cur_id, &mut cur_str, is_fuzzy);
    map
}

fn flush_po_entry(
    map: &mut BTreeMap<String, String>,
    cur_id: &mut Option<String>,
    cur_str: &mut Option<String>,
    is_fuzzy: bool,
) {
    if let (Some(id), Some(val)) = (cur_id.take(), cur_str.take())
        && !is_fuzzy
        && !id.is_empty()
    {
        map.insert(id, val);
    }
}

fn unquote_po_segment(segment: &str) -> String {
    let trimmed = segment.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner.to_string()
    } else {
        trimmed.to_string()
    }
}
