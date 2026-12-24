use std::collections::BTreeSet;

use fluxdl::config_sync::schema::{
    FILE_ALLOCATION_VALUES, LOG_LEVEL_VALUES, UI_SETTINGS, ValueKind, find_ui_setting, validate,
};
use fluxdl::view::settings_search::INDEX;

const EXPECTED_CATEGORIES: [(&str, &str); 8] = [
    ("Download Settings", "下載設定"),
    ("Speed Limits", "速度限制"),
    ("Network & Connection", "網路與連線"),
    ("BitTorrent", "BitTorrent"),
    ("Aria2 RPC", "Aria2 RPC"),
    ("Behavior", "一般行為"),
    ("Appearance", "外觀與語言"),
    ("Advanced", "進階配置"),
];

#[test]
fn schema_settings_defaults_and_enum_indices_are_consistent() {
    let mut seen_keys = BTreeSet::new();
    for spec in UI_SETTINGS {
        assert!(
            seen_keys.insert(spec.key),
            "duplicate key in UI_SETTINGS: {}",
            spec.key
        );
        if let Some(default_val) = spec.aria2_default {
            assert!(
                validate(&spec.kind, default_val).is_ok(),
                "default value {default_val:?} fails validation for {}",
                spec.key
            );
        }
    }

    // Verify enum default indices match bridge_sync / Slint defaults.
    let file_alloc = find_ui_setting("file-allocation").expect("file-allocation spec");
    assert_eq!(file_alloc.kind, ValueKind::Enum(FILE_ALLOCATION_VALUES));
    assert_eq!(file_alloc.aria2_default, Some("none"));
    assert_eq!(
        FILE_ALLOCATION_VALUES.iter().position(|&v| v == "none"),
        Some(0)
    );

    let log_level = find_ui_setting("log-level").expect("log-level spec");
    assert_eq!(log_level.kind, ValueKind::Enum(LOG_LEVEL_VALUES));
    assert_eq!(log_level.aria2_default, Some("warn"));
    assert_eq!(LOG_LEVEL_VALUES.iter().position(|&v| v == "warn"), Some(3));
}

#[test]
fn settings_search_index_covers_every_ui_setting_and_matches_sidebar_categories() {
    let mut covered_sections = BTreeSet::new();
    for entry in INDEX {
        let idx = usize::try_from(entry.section_index).expect("non-negative section index");
        let &(expected_en, expected_zh) = EXPECTED_CATEGORIES
            .get(idx)
            .expect("section index within 0..=7");
        assert_eq!(
            entry.category_en, expected_en,
            "English category mismatch for {:?}",
            entry.title_en
        );
        assert_eq!(
            entry.category_zh, expected_zh,
            "zh_TW category mismatch for {:?}",
            entry.title_zh
        );
        covered_sections.insert(idx);
    }
    assert_eq!(
        covered_sections.len(),
        EXPECTED_CATEGORIES.len(),
        "every SettingsPage sidebar section must appear in settings_search::INDEX"
    );

    // Every aria2 key in UI_SETTINGS must be searchable via settings_search::INDEX.
    for spec in UI_SETTINGS {
        let found = INDEX.iter().any(|entry| {
            entry
                .keywords
                .split_whitespace()
                .any(|kw| kw.eq_ignore_ascii_case(spec.key))
        });
        assert!(
            found,
            "UI_SETTINGS key {:?} is missing from settings_search::INDEX keywords",
            spec.key
        );
    }
}
