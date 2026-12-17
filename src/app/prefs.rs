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
/// Maximum number of recently used download directories remembered for quick selection.
pub const MAX_RECENT_DIRS: usize = 5;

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

/// Action to execute automatically after all active downloads finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AfterAllDone {
    #[default]
    None,
    Sleep,
    Shutdown,
}

impl AfterAllDone {
    pub fn as_str(self) -> &'static str {
        match self {
            AfterAllDone::None => "none",
            AfterAllDone::Sleep => "sleep",
            AfterAllDone::Shutdown => "shutdown",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(AfterAllDone::None),
            "sleep" => Some(AfterAllDone::Sleep),
            "shutdown" => Some(AfterAllDone::Shutdown),
            _ => None,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            AfterAllDone::None => 0,
            AfterAllDone::Sleep => 1,
            AfterAllDone::Shutdown => 2,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => AfterAllDone::Sleep,
            2 => AfterAllDone::Shutdown,
            _ => AfterAllDone::None,
        }
    }
}

/// User-selected software update policy for GitHub Releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateMode {
    /// Manual checks only; never contacts GitHub automatically.
    Off,
    /// Automatically checks for updates on startup and notifies the user (default).
    #[default]
    Notify,
    /// Automatically checks, downloads, and installs updates when idle.
    Auto,
}

impl UpdateMode {
    pub fn as_str(self) -> &'static str {
        match self {
            UpdateMode::Off => "off",
            UpdateMode::Notify => "notify",
            UpdateMode::Auto => "auto",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "manual" | "false" | "0" => Some(UpdateMode::Off),
            "notify" | "check" => Some(UpdateMode::Notify),
            "auto" | "install" | "true" | "1" => Some(UpdateMode::Auto),
            _ => None,
        }
    }

    pub fn to_index(self) -> i32 {
        match self {
            UpdateMode::Off => 0,
            UpdateMode::Notify => 1,
            UpdateMode::Auto => 2,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => UpdateMode::Off,
            2 => UpdateMode::Auto,
            _ => UpdateMode::Notify,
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
    pub clipboard_prefill: bool,
    pub watch_clipboard: bool,
    pub default_delete_files: bool,
    pub after_all_done: AfterAllDone,
    pub update_mode: UpdateMode,
    pub window_width: u32,
    pub window_height: u32,
    /// Optional custom path to an external `aria2.conf` file.
    pub conf_path: Option<PathBuf>,
    /// Recently used save directories (most recent first, max [`MAX_RECENT_DIRS`]).
    pub recent_dirs: Vec<String>,
}

impl UiPrefs {
    /// Records `dir` at the front of `recent_dirs`, deduplicating and capping at [`MAX_RECENT_DIRS`].
    /// Returns `true` if `recent_dirs` was modified.
    pub fn record_recent_dir(&mut self, dir: &str) -> bool {
        let trimmed = dir.trim();
        if trimmed.is_empty() || trimmed.contains('|') || trimmed.chars().any(char::is_control) {
            return false;
        }
        let prev = self.recent_dirs.clone();
        self.recent_dirs.retain(|existing| {
            #[cfg(windows)]
            {
                !existing.eq_ignore_ascii_case(trimmed)
            }
            #[cfg(not(windows))]
            {
                existing != trimmed
            }
        });
        self.recent_dirs.insert(0, trimmed.to_string());
        self.recent_dirs.truncate(MAX_RECENT_DIRS);
        self.recent_dirs != prev
    }
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            language: Lang::ZhTw,
            close_to_tray: true,
            notify_on_complete: true,
            clipboard_prefill: true,
            watch_clipboard: false,
            default_delete_files: false,
            after_all_done: AfterAllDone::None,
            update_mode: UpdateMode::Notify,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            conf_path: None,
            recent_dirs: Vec::new(),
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
    let clipboard_prefill = doc
        .get("clipboard-prefill")
        .and_then(parse_bool)
        .unwrap_or(true);
    let watch_clipboard = doc
        .get("watch-clipboard")
        .and_then(parse_bool)
        .unwrap_or(false);
    let default_delete_files = doc
        .get("default-delete-files")
        .and_then(parse_bool)
        .unwrap_or(false);
    let after_all_done = doc
        .get("after-all-done")
        .and_then(AfterAllDone::parse)
        .unwrap_or_default();
    let update_mode = doc
        .get("auto-update")
        .and_then(UpdateMode::parse)
        .unwrap_or_default();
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
    let recent_dirs = parse_recent_dirs(doc.get("recent-dirs"));

    UiPrefs {
        theme,
        language,
        close_to_tray,
        notify_on_complete,
        clipboard_prefill,
        watch_clipboard,
        default_delete_files,
        after_all_done,
        update_mode,
        window_width,
        window_height,
        conf_path,
        recent_dirs,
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
        "clipboard-prefill",
        if prefs.clipboard_prefill {
            "true"
        } else {
            "false"
        },
    );
    let _ = doc.set(
        "watch-clipboard",
        if prefs.watch_clipboard {
            "true"
        } else {
            "false"
        },
    );
    let _ = doc.set(
        "default-delete-files",
        if prefs.default_delete_files {
            "true"
        } else {
            "false"
        },
    );
    let _ = doc.set("after-all-done", prefs.after_all_done.as_str());
    let _ = doc.set("auto-update", prefs.update_mode.as_str());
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

    let cleaned_recent: Vec<&str> = prefs
        .recent_dirs
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.contains('|') && !s.chars().any(char::is_control))
        .take(MAX_RECENT_DIRS)
        .collect();
    if cleaned_recent.is_empty() {
        doc.unset("recent-dirs");
    } else {
        let _ = doc.set("recent-dirs", &cleaned_recent.join("|"));
    }

    atomic_write(path, doc.render().as_bytes())
}

fn parse_recent_dirs(raw: Option<&str>) -> Vec<String> {
    let Some(val) = raw else {
        return Vec::new();
    };
    let mut dirs = Vec::new();
    for segment in val.split('|') {
        let trimmed = segment.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
            continue;
        }
        let already = dirs.iter().any(|existing: &String| {
            #[cfg(windows)]
            {
                existing.eq_ignore_ascii_case(trimmed)
            }
            #[cfg(not(windows))]
            {
                existing == trimmed
            }
        });
        if !already {
            dirs.push(trimmed.to_string());
            if dirs.len() >= MAX_RECENT_DIRS {
                break;
            }
        }
    }
    dirs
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
            clipboard_prefill: false,
            watch_clipboard: true,
            default_delete_files: true,
            after_all_done: AfterAllDone::Sleep,
            update_mode: UpdateMode::Auto,
            window_width: 1280,
            window_height: 800,
            conf_path: Some(PathBuf::from(r"D:\custom\aria2.conf")),
            recent_dirs: vec![r"D:\Downloads".into(), r"E:\Videos".into()],
        };
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path), prefs);

        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# keep this note"));
        assert!(raw.contains("theme=dark"));
        assert!(raw.contains("language=en"));
        assert!(raw.contains("close-to-tray=false"));
        assert!(raw.contains("notify-on-complete=false"));
        assert!(raw.contains("clipboard-prefill=false"));
        assert!(raw.contains("watch-clipboard=true"));
        assert!(raw.contains("default-delete-files=true"));
        assert!(raw.contains("after-all-done=sleep"));
        assert!(raw.contains("auto-update=auto"));
        assert!(raw.contains("window-width=1280"));
        assert!(raw.contains("window-height=800"));
        assert!(raw.contains(r"conf-path=D:\custom\aria2.conf"));
        assert!(raw.contains(r"recent-dirs=D:\Downloads|E:\Videos"));

        // Clearing conf_path comments it out and restores None.
        let mut cleared = prefs;
        cleared.conf_path = None;
        cleared.recent_dirs.clear();
        save_prefs(&path, &cleared).unwrap();
        let reloaded = load_prefs(&path);
        assert_eq!(reloaded.conf_path, None);
        assert!(reloaded.recent_dirs.is_empty());
    }

    #[test]
    fn record_recent_dir_deduplicates_moves_to_front_and_caps_at_five() {
        let mut prefs = UiPrefs::default();
        assert!(!prefs.record_recent_dir("   "));
        assert!(!prefs.record_recent_dir("D:\\bad|dir"));

        for i in 1..=6 {
            assert!(prefs.record_recent_dir(&format!(r"D:\Dir{i}")));
        }
        assert_eq!(
            prefs.recent_dirs,
            vec![r"D:\Dir6", r"D:\Dir5", r"D:\Dir4", r"D:\Dir3", r"D:\Dir2",]
        );

        // Recording an existing entry moves it to the front without duplicating.
        assert!(prefs.record_recent_dir(r"D:\Dir3"));
        assert_eq!(
            prefs.recent_dirs,
            vec![r"D:\Dir3", r"D:\Dir6", r"D:\Dir5", r"D:\Dir4", r"D:\Dir2",]
        );
        // Recording the current front entry is a no-op.
        assert!(!prefs.record_recent_dir(r"D:\Dir3"));
    }
}
