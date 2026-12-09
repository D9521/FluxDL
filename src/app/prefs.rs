//! Persistent UI-only preferences (`ui.ini`), stored separately from `aria2.conf`.

use std::fs;
use std::io;
use std::path::Path;

use crate::config_sync::atomic::atomic_write;
use crate::config_sync::document::ConfDocument;

/// Color theme preference for the FluxDL window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" => Some(ThemeMode::System),
            "light" => Some(ThemeMode::Light),
            "dark" => Some(ThemeMode::Dark),
            _ => None,
        }
    }
}

/// UI display language preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    ZhTw,
    En,
}

impl Lang {
    pub fn as_code(self) -> &'static str {
        match self {
            Lang::ZhTw => "zh_TW",
            Lang::En => "en",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "zh_TW" | "zh-TW" | "zh_tw" | "zh-tw" => Some(Lang::ZhTw),
            "en" | "EN" | "en_US" | "en-US" => Some(Lang::En),
            _ => None,
        }
    }
}

/// User interface preferences persisted in `ui.ini`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiPrefs {
    pub theme: ThemeMode,
    pub language: Lang,
}

/// Loads `ui.ini`, falling back to defaults on missing files, I/O errors, or invalid values.
pub fn load_prefs(path: &Path) -> UiPrefs {
    let Ok(content) = fs::read_to_string(path) else {
        return UiPrefs::default();
    };
    let doc = ConfDocument::parse(&content);
    let theme = doc
        .get("theme")
        .and_then(ThemeMode::parse)
        .unwrap_or_default();
    let language = doc
        .get("language")
        .and_then(Lang::parse)
        .unwrap_or_default();
    UiPrefs { theme, language }
}

/// Losslessly patches and atomically writes `ui.ini`.
pub fn save_prefs(path: &Path, prefs: &UiPrefs) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut doc = if existing.is_empty() {
        let eol = if cfg!(windows) { "\r\n" } else { "\n" };
        ConfDocument::parse(&format!(
            "# FluxDL UI preferences{eol}theme={}{eol}language={}{eol}",
            prefs.theme.as_str(),
            prefs.language.as_code()
        ))
    } else {
        ConfDocument::parse(&existing)
    };

    let _ = doc.set("theme", prefs.theme.as_str());
    let _ = doc.set("language", prefs.language.as_code());

    atomic_write(path, doc.render().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_prefs_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.ini");
        assert_eq!(load_prefs(&path), UiPrefs::default());

        fs::write(&path, "theme=neon\nlanguage=xx\n").unwrap();
        assert_eq!(load_prefs(&path), UiPrefs::default());
    }

    #[test]
    fn save_and_load_round_trip_preserves_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.ini");
        fs::write(&path, "# keep this note\ntheme=light\n").unwrap();

        let prefs = UiPrefs {
            theme: ThemeMode::Dark,
            language: Lang::En,
        };
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path), prefs);

        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# keep this note"));
        assert!(raw.contains("theme=dark"));
        assert!(raw.contains("language=en"));
    }
}
