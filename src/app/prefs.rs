//! Persistent UI-only preferences (`ui.ini`), stored separately from `aria2.conf`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::config_sync::atomic::atomic_write;
use crate::config_sync::document::ConfDocument;

pub const DEFAULT_WINDOW_WIDTH: u32 = 1040;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 680;
pub const MIN_WINDOW_WIDTH: u32 = 820;
pub const MIN_WINDOW_HEIGHT: u32 = 540;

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

/// User interface and desktop behavior preferences persisted in `ui.ini`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiPrefs {
    pub theme: ThemeMode,
    pub language: Lang,
    pub close_to_tray: bool,
    pub notify_on_complete: bool,
    pub window_width: u32,
    pub window_height: u32,
    /// Optional custom path to an external `aria2.conf` file.
    pub conf_path: Option<PathBuf>,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            language: Lang::ZhTw,
            close_to_tray: true,
            notify_on_complete: true,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            conf_path: None,
        }
    }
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
    let close_to_tray = doc
        .get("close-to-tray")
        .and_then(parse_bool)
        .unwrap_or(true);
    let notify_on_complete = doc
        .get("notify-on-complete")
        .and_then(parse_bool)
        .unwrap_or(true);
    let window_width = doc
        .get("window-width")
        .and_then(|s| s.parse::<u32>().ok())
        .map(|w| w.clamp(MIN_WINDOW_WIDTH, 3840))
        .unwrap_or(DEFAULT_WINDOW_WIDTH);
    let window_height = doc
        .get("window-height")
        .and_then(|s| s.parse::<u32>().ok())
        .map(|h| h.clamp(MIN_WINDOW_HEIGHT, 2160))
        .unwrap_or(DEFAULT_WINDOW_HEIGHT);
    let conf_path = doc
        .get("conf-path")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    UiPrefs {
        theme,
        language,
        close_to_tray,
        notify_on_complete,
        window_width,
        window_height,
        conf_path,
    }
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
    let _ = doc.set(
        "close-to-tray",
        if prefs.close_to_tray { "true" } else { "false" },
    );
    let _ = doc.set(
        "notify-on-complete",
        if prefs.notify_on_complete {
            "true"
        } else {
            "false"
        },
    );
    let _ = doc.set(
        "window-width",
        &prefs.window_width.clamp(MIN_WINDOW_WIDTH, 3840).to_string(),
    );
    let _ = doc.set(
        "window-height",
        &prefs
            .window_height
            .clamp(MIN_WINDOW_HEIGHT, 2160)
            .to_string(),
    );

    match &prefs.conf_path {
        Some(p) if !p.as_os_str().is_empty() => {
            let _ = doc.set("conf-path", &p.to_string_lossy());
        }
        _ => {
            doc.unset("conf-path");
        }
    }

    atomic_write(path, doc.render().as_bytes())
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_corrupt_prefs_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.ini");
        assert_eq!(load_prefs(&path), UiPrefs::default());

        fs::write(&path, "theme=neon\nlanguage=xx\nclose-to-tray=maybe\n").unwrap();
        assert_eq!(load_prefs(&path), UiPrefs::default());
    }

    #[test]
    fn save_and_load_round_trip_preserves_comments_and_all_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.ini");
        fs::write(&path, "# keep this note\ntheme=light\n").unwrap();

        let prefs = UiPrefs {
            theme: ThemeMode::Dark,
            language: Lang::En,
            close_to_tray: false,
            notify_on_complete: false,
            window_width: 1280,
            window_height: 800,
            conf_path: Some(PathBuf::from(r"D:\custom\aria2.conf")),
        };
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path), prefs);

        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# keep this note"));
        assert!(raw.contains("theme=dark"));
        assert!(raw.contains("language=en"));
        assert!(raw.contains("close-to-tray=false"));
        assert!(raw.contains("notify-on-complete=false"));
        assert!(raw.contains("window-width=1280"));
        assert!(raw.contains("window-height=800"));
        assert!(raw.contains(r"conf-path=D:\custom\aria2.conf"));

        // Clearing conf_path comments it out and restores None.
        let mut cleared = prefs;
        cleared.conf_path = None;
        save_prefs(&path, &cleared).unwrap();
        assert_eq!(load_prefs(&path).conf_path, None);
    }
}
