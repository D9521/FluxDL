use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[test]
fn zh_tw_po_covers_all_slint_tr_strings() {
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

    let mut missing = Vec::new();
    for msgid in &used_strings {
        match translations.get(msgid) {
            Some(msgstr) if !msgstr.trim().is_empty() => {}
            _ => missing.push(msgid.clone()),
        }
    }

    assert!(
        missing.is_empty(),
        "missing or empty zh_TW translations for {} strings:\n{:#?}",
        missing.len(),
        missing
    );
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
    while i + 5 <= bytes.len() {
        if &bytes[i..i + 4] == b"@tr(" {
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                j += 1;
                let start = j;
                while j < bytes.len() {
                    if bytes[j] == b'\\' && j + 1 < bytes.len() {
                        j += 2;
                    } else if bytes[j] == b'"' {
                        let raw = &src[start..j];
                        out.insert(raw.to_string());
                        j += 1;
                        break;
                    } else {
                        j += 1;
                    }
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
}

fn parse_po_entries(po: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut cur_id: Option<String> = None;
    let mut cur_str: Option<String> = None;
    let mut in_str = false;

    for raw_line in po.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            if let (Some(id), Some(val)) = (cur_id.take(), cur_str.take())
                && !id.is_empty()
            {
                map.insert(id, val);
            }
            in_str = false;
            continue;
        }
        if let Some(rest) = line.strip_prefix("msgid ") {
            if let (Some(id), Some(val)) = (cur_id.take(), cur_str.take())
                && !id.is_empty()
            {
                map.insert(id, val);
            }
            cur_id = Some(unquote_po_segment(rest));
            cur_str = None;
            in_str = false;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            cur_str = Some(unquote_po_segment(rest));
            in_str = true;
        } else if line.starts_with('"') {
            let seg = unquote_po_segment(line);
            if in_str {
                if let Some(s) = cur_str.as_mut() {
                    s.push_str(&seg);
                }
            } else if let Some(id) = cur_id.as_mut() {
                id.push_str(&seg);
            }
        }
    }

    if let (Some(id), Some(val)) = (cur_id, cur_str)
        && !id.is_empty()
    {
        map.insert(id, val);
    }

    map
}

fn unquote_po_segment(segment: &str) -> String {
    let trimmed = segment.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        inner.to_string()
    } else {
        trimmed.to_string()
    }
}
