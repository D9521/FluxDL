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

/// Color theme preference for the `FluxDL` window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    #[must_use]
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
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
    #[must_use]
    pub fn as_code(self) -> &'static str {
        match self {
            Self::ZhTw => "zh_TW",
            Self::En => "en",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "zh_TW" | "zh-TW" | "zh_tw" | "zh-tw" => Some(Self::ZhTw),
            "en" | "EN" | "en_US" | "en-US" => Some(Self::En),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_index(self) -> i32 {
        match self {
            Self::ZhTw => 0,
            Self::En => 1,
        }
    }

    #[must_use]
    pub fn from_index(idx: i32) -> Self {
        if idx == 1 { Self::En } else { Self::ZhTw }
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
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Sleep => "sleep",
            Self::Shutdown => "shutdown",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "sleep" => Some(Self::Sleep),
            "shutdown" => Some(Self::Shutdown),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_index(self) -> i32 {
        match self {
            Self::None => 0,
            Self::Sleep => 1,
            Self::Shutdown => 2,
        }
    }

    #[must_use]
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Sleep,
            2 => Self::Shutdown,
            _ => Self::None,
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
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Notify => "notify",
            Self::Auto => "auto",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "manual" | "false" | "0" => Some(Self::Off),
            "notify" | "check" => Some(Self::Notify),
            "auto" | "install" | "true" | "1" => Some(Self::Auto),
            _ => None,
        }
    }

    #[must_use]
    pub fn to_index(self) -> i32 {
        match self {
            Self::Off => 0,
            Self::Notify => 1,
            Self::Auto => 2,
        }
    }

    #[must_use]
    pub fn from_index(idx: i32) -> Self {
        match idx {
            0 => Self::Off,
            2 => Self::Auto,
            _ => Self::Notify,
        }
    }
}

/// User interface and desktop behavior preferences persisted in `ui.ini`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "persisted UI settings naturally consist of independent user toggle switches"
)]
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
        if self.recent_dirs.first().is_some_and(|head| head == trimmed) {
            return false;
        }

        self.recent_dirs
            .retain(|existing| !dirs_equal(existing, trimmed));
        self.recent_dirs.insert(0, trimmed.to_string());
        self.recent_dirs.truncate(MAX_RECENT_DIRS);
        true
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
#[must_use]
pub fn load_prefs(path: &Path) -> UiPrefs {
    let Ok(content) = fs::read_to_string(path) else {
        return UiPrefs::default();
    };
    let doc = ConfDocument::parse(&content);

    UiPrefs {
        theme: doc
            .get("theme")
            .and_then(ThemeMode::parse)
            .unwrap_or_default(),
        language: doc
            .get("language")
            .and_then(Lang::parse)
            .unwrap_or_default(),
        close_to_tray: get_bool(&doc, "close-to-tray", true),
        notify_on_complete: get_bool(&doc, "notify-on-complete", true),
        clipboard_prefill: get_bool(&doc, "clipboard-prefill", true),
        watch_clipboard: get_bool(&doc, "watch-clipboard", false),
        default_delete_files: get_bool(&doc, "default-delete-files", false),
        after_all_done: doc
            .get("after-all-done")
            .and_then(AfterAllDone::parse)
            .unwrap_or_default(),
        update_mode: doc
            .get("auto-update")
            .and_then(UpdateMode::parse)
            .unwrap_or_default(),
        window_width: get_clamped_u32(&doc, "window-width", MIN_WINDOW_WIDTH, 3840)
            .unwrap_or(DEFAULT_WINDOW_WIDTH),
        window_height: get_clamped_u32(&doc, "window-height", MIN_WINDOW_HEIGHT, 2160)
            .unwrap_or(DEFAULT_WINDOW_HEIGHT),
        conf_path: doc
            .get("conf-path")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from),
        recent_dirs: parse_recent_dirs(doc.get("recent-dirs")),
    }
}

/// Losslessly patches and atomically writes `ui.ini`.
///
/// # Errors
///
/// Returns an `io::Error` if reading an existing `ui.ini` fails (other than `NotFound`),
/// patching any preference fails, or writing the file fails.
pub fn save_prefs(path: &Path, prefs: &UiPrefs) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };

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

    let width = prefs.window_width.clamp(MIN_WINDOW_WIDTH, 3840).to_string();
    let height = prefs
        .window_height
        .clamp(MIN_WINDOW_HEIGHT, 2160)
        .to_string();

    for (key, value) in [
        ("theme", prefs.theme.as_str()),
        ("language", prefs.language.as_code()),
        ("close-to-tray", bool_str(prefs.close_to_tray)),
        ("notify-on-complete", bool_str(prefs.notify_on_complete)),
        ("clipboard-prefill", bool_str(prefs.clipboard_prefill)),
        ("watch-clipboard", bool_str(prefs.watch_clipboard)),
        ("default-delete-files", bool_str(prefs.default_delete_files)),
        ("after-all-done", prefs.after_all_done.as_str()),
        ("auto-update", prefs.update_mode.as_str()),
        ("window-width", width.as_str()),
        ("window-height", height.as_str()),
    ] {
        set_field(&mut doc, key, value)?;
    }

    match &prefs.conf_path {
        Some(p) if !p.as_os_str().is_empty() => {
            set_field(&mut doc, "conf-path", &p.to_string_lossy())?;
        }
        _ => {
            doc.unset("conf-path");
        }
    }

    write_recent_dirs(&mut doc, &prefs.recent_dirs)?;
    let rendered = doc.render();
    if !existing.is_empty() && rendered == existing {
        return Ok(());
    }
    atomic_write(path, rendered.as_bytes())
}

fn write_recent_dirs(doc: &mut ConfDocument, recent_dirs: &[String]) -> io::Result<()> {
    let cleaned: Vec<&str> = recent_dirs
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('|') && !s.chars().any(char::is_control))
        .take(MAX_RECENT_DIRS)
        .collect();
    if cleaned.is_empty() {
        doc.unset("recent-dirs");
        Ok(())
    } else {
        set_field(doc, "recent-dirs", &cleaned.join("|"))
    }
}

fn set_field(doc: &mut ConfDocument, key: &str, value: &str) -> io::Result<()> {
    doc.set(key, value).map(|_| ()).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid ui.ini value for {key}: {err}"),
        )
    })
}

fn bool_str(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

fn get_bool(doc: &ConfDocument, key: &str, default: bool) -> bool {
    doc.get(key).and_then(parse_bool).unwrap_or(default)
}

fn get_clamped_u32(doc: &ConfDocument, key: &str, min: u32, max: u32) -> Option<u32> {
    doc.get(key)
        .and_then(|s| s.parse::<u32>().ok())
        .map(|v| v.clamp(min, max))
}

fn dirs_equal(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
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
        if dirs
            .iter()
            .any(|existing: &String| dirs_equal(existing, trimmed))
        {
            continue;
        }
        dirs.push(trimmed.to_string());
        if dirs.len() >= MAX_RECENT_DIRS {
            break;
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
        for expected in [
            "# keep this note",
            "theme=dark",
            "language=en",
            "close-to-tray=false",
            "notify-on-complete=false",
            "clipboard-prefill=false",
            "watch-clipboard=true",
            "default-delete-files=true",
            "after-all-done=sleep",
            "auto-update=auto",
            "window-width=1280",
            "window-height=800",
            r"conf-path=D:\custom\aria2.conf",
            r"recent-dirs=D:\Downloads|E:\Videos",
        ] {
            assert!(raw.contains(expected), "missing {expected} in ui.ini");
        }

        // Clearing conf_path comments it out and restores None.
        let mut cleared = prefs;
        cleared.conf_path = None;
        cleared.recent_dirs.clear();
        save_prefs(&path, &cleared).unwrap();
        let reloaded = load_prefs(&path);
        assert_eq!(reloaded.conf_path, None);
        assert_eq!(reloaded.recent_dirs, Vec::<String>::new());
    }

    #[test]
    fn save_prefs_rejects_control_chars_in_conf_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.ini");
        let bad = UiPrefs {
            conf_path: Some(PathBuf::from("D:\\bad\npath\\aria2.conf")),
            ..UiPrefs::default()
        };
        assert!(save_prefs(&path, &bad).is_err());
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

    #[test]
    fn save_prefs_skips_disk_write_when_content_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui.ini");
        let prefs = UiPrefs::default();
        save_prefs(&path, &prefs).unwrap();

        let sentinel = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(sentinel).unwrap();
        drop(file);

        // Saving identical preferences must skip `atomic_write` + `fsync`, preserving mtime.
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), sentinel);

        // Changing a field writes the updated file and advances mtime.
        let changed = UiPrefs {
            close_to_tray: !prefs.close_to_tray,
            ..prefs
        };
        save_prefs(&path, &changed).unwrap();
        assert_ne!(fs::metadata(&path).unwrap().modified().unwrap(), sentinel);
    }
}
