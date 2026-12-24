//! Lossless bidirectional `aria2.conf` synchronization engine.

pub mod atomic;
pub mod document;
pub mod schema;
pub mod template;
pub mod watcher;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use document::{ConfDocument, ParseIssue, PatchError};
use schema::{UI_SETTINGS, ValueError, ValueKind, find_ui_setting, is_hot_reloadable, validate};

/// Splits a file path into its non-empty parent directory (defaulting to `.`) and file name.
pub(crate) fn split_parent_and_name(path: &Path) -> Option<(&Path, &OsStr)> {
    let file_name = path.file_name()?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    Some((parent, file_name))
}

/// Current effective values for the UI-whitelisted settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSettings {
    pub values: BTreeMap<&'static str, String>,
}

/// Outcome of applying UI changes to `aria2.conf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiApplyResult {
    pub hot: Vec<(String, String)>,
    pub restart_required: Vec<String>,
    pub ui: UiSettings,
}

/// Outcome of reloading `aria2.conf` after an external change notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalChange {
    Ignored,
    Applied {
        hot: Vec<(String, String)>,
        restart_required: Vec<String>,
        ui: UiSettings,
    },
    Invalid {
        issues: Vec<ParseIssue>,
        bad_values: Vec<(String, usize)>,
    },
}

/// Error returned when validating or writing UI setting changes.
#[derive(Debug)]
pub enum ConfigError {
    UnknownSetting(String),
    Validation { key: String, error: ValueError },
    Patch { key: String, error: PatchError },
    Io(io::Error),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSetting(key) => write!(f, "unknown UI setting: {key}"),
            Self::Validation { key, error } => {
                write!(f, "invalid value for {key}: {error}")
            }
            Self::Patch { key, error } => {
                write!(f, "cannot patch {key}: {error}")
            }
            Self::Io(err) => write!(f, "config I/O error: {err}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Validation { error, .. } => Some(error),
            Self::Patch { error, .. } => Some(error),
            Self::Io(err) => Some(err),
            Self::UnknownSetting(_) => None,
        }
    }
}

impl From<io::Error> for ConfigError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Coordinates lossless patching, atomic saves, self-write suppression, and external diffs.
pub struct ConfigSync {
    path: PathBuf,
    last_valid_content: String,
    disk_doc: ConfDocument,
    last_content: String,
    last_valid: BTreeMap<String, String>,
}

impl ConfigSync {
    /// Loads `aria2.conf` from disk. Syntax or value errors are preserved via [`Self::issues`]
    /// rather than failing the load, so the UI can prompt the user to fix them.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` if reading `path` fails.
    pub fn load(path: &Path) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        let parsed = ConfDocument::parse(&content);
        let bad = collect_bad_values(&parsed);

        let mut last_valid = parsed.effective();
        for (bad_key, _) in &bad {
            last_valid.remove(bad_key);
        }

        Ok(Self {
            path: path.to_path_buf(),
            last_valid_content: content.clone(),
            disk_doc: parsed,
            last_content: content,
            last_valid,
        })
    }

    /// Returns the watched `aria2.conf` path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the effective value for any key from the last valid configuration state.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.last_valid.get(key).map(String::as_str)
    }

    /// Returns the UI-whitelisted settings using `aria2_default` or `""` for missing keys.
    #[must_use]
    pub fn ui_settings(&self) -> UiSettings {
        ui_settings_from_map(&self.last_valid)
    }

    /// Returns syntax issues detected in the latest parsed on-disk document.
    #[must_use]
    pub fn issues(&self) -> Vec<ParseIssue> {
        self.disk_doc.issues()
    }

    /// Returns invalid whitelist values `(key, 1-based line)` in the latest parsed on-disk document.
    #[must_use]
    pub fn bad_values(&self) -> Vec<(String, usize)> {
        collect_bad_values(&self.disk_doc)
    }

    /// Validates all UI changes first, patches the latest on-disk `aria2.conf` atomically once,
    /// and reports hot/restart keys without clobbering unapplied or invalid external edits.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError`] if any setting key is unknown, fails validation or patching, or
    /// reading/writing `aria2.conf` fails.
    pub fn apply_ui_changes(
        &mut self,
        changes: &[(&str, Option<&str>)],
    ) -> Result<UiApplyResult, ConfigError> {
        validate_ui_changes(changes)?;

        // Always patch against the current on-disk file so mid-edit or un-debounced user changes are preserved.
        let (disk_text, file_missing) = match fs::read_to_string(&self.path) {
            Ok(text) => (text, false),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                (self.last_valid_content.clone(), true)
            }
            Err(err) => return Err(ConfigError::Io(err)),
        };

        let mut base_doc = ConfDocument::parse(&disk_text);
        patch_doc(&mut base_doc, changes)?;

        let next_content = base_doc.render();
        if file_missing || next_content != disk_text {
            atomic::atomic_write(&self.path, next_content.as_bytes())?;
        }
        self.last_content.clone_from(&next_content);

        if base_doc.issues().is_empty() && collect_bad_values(&base_doc).is_empty() {
            return Ok(self.commit_valid_doc(base_doc, next_content));
        }

        Ok(self.apply_partial_ui_updates(base_doc, changes))
    }

    /// Repairs a missing `input-file` session path before starting `aria2c`:
    /// - If a portable `aria2.session` path moved to a new drive/folder, rebases `input-file`
    ///   and `save-session` in `aria2.conf` to `expected_session` and ensures the file exists.
    /// - Otherwise, if the parent directory of `input-file` exists, creates an empty session file.
    ///
    /// Returns `Ok(true)` if `aria2.conf` or the session file was repaired.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Io`] if creating the missing session file or persisting rebased paths fails.
    pub fn ensure_session_file_ready(
        &mut self,
        expected_session: &Path,
    ) -> Result<bool, ConfigError> {
        let Some(raw_input) = self.last_valid.get("input-file").cloned() else {
            return Ok(false);
        };
        let configured = PathBuf::from(&raw_input);
        if configured.is_file() {
            return Ok(false);
        }

        let is_relocated_session = configured
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("aria2.session"))
            && !configured.parent().is_some_and(Path::is_dir);

        if is_relocated_session {
            if let Some(parent) = expected_session.parent() {
                fs::create_dir_all(parent)?;
            }
            if !expected_session.exists() {
                fs::write(expected_session, b"")?;
            }
            let rebased = expected_session.to_string_lossy().into_owned();
            let mut doc = self.disk_doc.clone();
            doc.set("input-file", &rebased)
                .map_err(|error| ConfigError::Patch {
                    key: "input-file".to_string(),
                    error,
                })?;
            if self.last_valid.contains_key("save-session") {
                doc.set("save-session", &rebased)
                    .map_err(|error| ConfigError::Patch {
                        key: "save-session".to_string(),
                        error,
                    })?;
            }
            let rendered = doc.render();
            atomic::atomic_write(&self.path, rendered.as_bytes())?;
            self.last_content.clone_from(&rendered);
            self.last_valid_content = rendered;
            self.disk_doc = doc;
            self.last_valid
                .insert("input-file".to_string(), rebased.clone());
            if self.last_valid.contains_key("save-session") {
                self.last_valid.insert("save-session".to_string(), rebased);
            }
            crate::logging::info(&format!(
                "rebased missing portable aria2.session from {raw_input} to {}",
                expected_session.display()
            ));
            return Ok(true);
        }

        if configured.parent().is_some_and(Path::is_dir) {
            fs::write(&configured, b"")?;
            crate::logging::info(&format!(
                "created missing aria2 input-file at {}",
                configured.display()
            ));
            return Ok(true);
        }

        Ok(false)
    }

    /// Re-reads `aria2.conf` from disk, suppressing self-writes and rejecting invalid edits while
    /// keeping the previous valid state intact.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` if reading `aria2.conf` fails.
    pub fn on_file_changed(&mut self) -> io::Result<ExternalChange> {
        self.reload_inner(false)
    }

    /// Force-reloads `aria2.conf` from disk regardless of whether the raw text matches `last_content`.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` if reading `aria2.conf` fails.
    pub fn reload_force(&mut self) -> io::Result<ExternalChange> {
        self.reload_inner(true)
    }

    fn reload_inner(&mut self, force: bool) -> io::Result<ExternalChange> {
        let content = fs::read_to_string(&self.path)?;
        if !force && content == self.last_content {
            return Ok(ExternalChange::Ignored);
        }

        let next_doc = ConfDocument::parse(&content);
        let issues = next_doc.issues();
        let bad_values = collect_bad_values(&next_doc);

        if !issues.is_empty() || !bad_values.is_empty() {
            // Track latest observed content and disk_doc while keeping last valid state intact.
            self.disk_doc = next_doc;
            self.last_content = content;
            return Ok(ExternalChange::Invalid { issues, bad_values });
        }

        self.last_content = content.clone();
        let applied = self.commit_valid_doc(next_doc, content);
        Ok(ExternalChange::Applied {
            hot: applied.hot,
            restart_required: applied.restart_required,
            ui: applied.ui,
        })
    }

    fn commit_valid_doc(&mut self, doc: ConfDocument, content: String) -> UiApplyResult {
        let next_valid = doc.effective();
        let (hot, restart_required) = diff_changes(&self.last_valid, &next_valid);
        let ui = ui_settings_from_map(&next_valid);

        self.last_valid_content = content;
        self.disk_doc = doc;
        self.last_valid = next_valid;

        UiApplyResult {
            hot,
            restart_required,
            ui,
        }
    }

    fn apply_partial_ui_updates(
        &mut self,
        disk_doc: ConfDocument,
        changes: &[(&str, Option<&str>)],
    ) -> UiApplyResult {
        // File still contains user syntax/value errors: keep `last_valid_content` at the last valid
        // snapshot, update `disk_doc` for banner accuracy, and apply only the patched whitelist keys.
        let old_valid = self.last_valid.clone();
        for &(key, maybe_val) in changes {
            match maybe_val {
                Some(val) => {
                    self.last_valid
                        .insert(key.to_string(), val.trim().to_string());
                }
                None => {
                    self.last_valid.remove(key);
                }
            }
        }

        let (hot, restart_required) = diff_changes(&old_valid, &self.last_valid);
        let ui = ui_settings_from_map(&self.last_valid);
        self.disk_doc = disk_doc;

        UiApplyResult {
            hot,
            restart_required,
            ui,
        }
    }
}

fn validate_ui_changes(changes: &[(&str, Option<&str>)]) -> Result<(), ConfigError> {
    for &(key, maybe_val) in changes {
        let Some(spec) = find_ui_setting(key) else {
            return Err(ConfigError::UnknownSetting(key.to_string()));
        };
        if let Some(val) = maybe_val {
            validate(&spec.kind, val).map_err(|error| ConfigError::Validation {
                key: key.to_string(),
                error,
            })?;
        }
    }
    Ok(())
}

fn patch_doc(doc: &mut ConfDocument, changes: &[(&str, Option<&str>)]) -> Result<(), ConfigError> {
    for &(key, maybe_val) in changes {
        if let Some(val) = maybe_val {
            doc.set(key, val).map_err(|error| ConfigError::Patch {
                key: key.to_string(),
                error,
            })?;
        } else {
            let is_secret =
                find_ui_setting(key).is_some_and(|spec| matches!(spec.kind, ValueKind::Secret));
            if is_secret {
                doc.unset_scrubbed(key);
            } else {
                doc.unset(key);
            }
        }
    }
    Ok(())
}

fn collect_bad_values(doc: &ConfDocument) -> Vec<(String, usize)> {
    let mut bad = Vec::new();
    for spec in UI_SETTINGS {
        if let Some((val, line)) = doc.get_with_line(spec.key)
            && validate(&spec.kind, val).is_err()
        {
            bad.push((spec.key.to_string(), line));
        }
    }
    bad
}

fn ui_settings_from_map(effective: &BTreeMap<String, String>) -> UiSettings {
    let mut values = BTreeMap::new();
    for spec in UI_SETTINGS {
        let val = effective
            .get(spec.key)
            .cloned()
            .or_else(|| spec.aria2_default.map(str::to_string))
            .unwrap_or_default();
        values.insert(spec.key, val);
    }
    UiSettings { values }
}

fn diff_changes(
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut hot = Vec::new();
    let mut restart_required = Vec::new();

    for (key, new_val) in new {
        if old.get(key) == Some(new_val) {
            continue;
        }
        if is_hot_reloadable(key) {
            hot.push((key.clone(), new_val.clone()));
        } else {
            restart_required.push(key.clone());
        }
    }

    for (key, old_val) in old {
        if new.contains_key(key) {
            continue;
        }
        if is_hot_reloadable(key)
            && let Some(default_val) = find_ui_setting(key).and_then(|spec| spec.aria2_default)
        {
            if old_val != default_val {
                hot.push((key.clone(), default_val.to_string()));
            }
        } else {
            restart_required.push(key.clone());
        }
    }

    (hot, restart_required)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sync::document::IssueKind;
    use crate::config_sync::template::ensure_initialized;

    #[test]
    fn ui_changes_patch_only_target_line_and_self_write_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let dl_dir = dir.path().join("Downloads");
        let paths = ensure_initialized(dir.path(), &dl_dir).unwrap();

        let before = fs::read_to_string(&paths.conf).unwrap();
        let mut sync = ConfigSync::load(&paths.conf).unwrap();

        let res = sync
            .apply_ui_changes(&[
                ("split", Some("8")),
                ("all-proxy", Some("http://127.0.0.1:7890")),
            ])
            .unwrap();
        assert_eq!(
            res.hot,
            vec![
                ("all-proxy".to_string(), "http://127.0.0.1:7890".to_string()),
                ("split".to_string(), "8".to_string()),
            ]
        );
        assert_eq!(res.restart_required, Vec::<String>::new());
        assert_eq!(res.ui.values["split"], "8");
        assert_eq!(res.ui.values["all-proxy"], "http://127.0.0.1:7890");

        let after = fs::read_to_string(&paths.conf).unwrap();
        let before_lines: Vec<&str> = before.lines().collect();
        let after_lines: Vec<&str> = after.lines().collect();
        assert_eq!(before_lines.len(), after_lines.len());
        let diffs: Vec<_> = before_lines
            .iter()
            .zip(after_lines.iter())
            .filter(|(b, a)| b != a)
            .collect();
        assert_eq!(diffs.len(), 2);

        assert_eq!(sync.on_file_changed().unwrap(), ExternalChange::Ignored);
    }

    #[test]
    fn external_hot_restart_and_delete_diffs() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(&conf, "dir=D:\\dl\nsplit=16\nrpc-listen-port=6800\n").unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();

        // Modify hot key + restart-required key, and delete `split`.
        fs::write(&conf, "dir=D:\\dl2\nrpc-listen-port=6801\n").unwrap();

        let change = sync.on_file_changed().unwrap();
        assert_eq!(
            change,
            ExternalChange::Applied {
                hot: vec![
                    ("dir".to_string(), "D:\\dl2".to_string()),
                    ("split".to_string(), "5".to_string()),
                ],
                restart_required: vec!["rpc-listen-port".to_string()],
                ui: sync.ui_settings(),
            }
        );
        assert_eq!(sync.ui_settings().values["split"], "5");
        assert_eq!(sync.ui_settings().values["dir"], "D:\\dl2");
    }

    #[test]
    fn external_invalid_preserves_previous_valid_state_until_fixed() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(&conf, "split=16\n").unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();
        assert_eq!(sync.ui_settings().values["split"], "16");

        // Write invalid whitelist value
        fs::write(&conf, "split=abc\n").unwrap();
        assert_eq!(
            sync.on_file_changed().unwrap(),
            ExternalChange::Invalid {
                issues: vec![],
                bad_values: vec![("split".to_string(), 1)],
            }
        );
        assert_eq!(sync.ui_settings().values["split"], "16");

        // Write syntax error
        fs::write(&conf, "split=16\nbad_line_without_equals\n").unwrap();
        assert_eq!(
            sync.on_file_changed().unwrap(),
            ExternalChange::Invalid {
                issues: vec![ParseIssue {
                    line: 2,
                    kind: IssueKind::MissingEquals,
                }],
                bad_values: vec![],
            }
        );
        assert_eq!(sync.ui_settings().values["split"], "16");

        // Fix file back to valid value (even restoring the exact original value)
        fs::write(&conf, "split=16\n").unwrap();
        let fixed = sync.on_file_changed().unwrap();
        assert!(matches!(fixed, ExternalChange::Applied { .. }));
        assert_eq!(sync.ui_settings().values["split"], "16");
    }

    #[test]
    fn ui_unset_pushes_default_or_requires_restart_when_no_default() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(&conf, "dir=D:\\dl\nsplit=16\n").unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();
        let res = sync
            .apply_ui_changes(&[("split", None), ("dir", None)])
            .unwrap();
        assert_eq!(res.hot, vec![("split".to_string(), "5".to_string())]);
        assert_eq!(res.restart_required, vec!["dir".to_string()]);
    }

    #[test]
    fn ui_changes_preserve_unprocessed_invalid_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(&conf, "dir=D:\\dl\nsplit=16\n").unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();

        // Externally add an unknown option and a syntax error without calling `on_file_changed`.
        fs::write(
            &conf,
            "dir=D:\\dl\nsplit=16\nunknown-custom-opt=keep-verbatim\nbroken_line_without_equals\n",
        )
        .unwrap();

        let res = sync.apply_ui_changes(&[("split", Some("8"))]).unwrap();
        assert_eq!(res.hot, vec![("split".to_string(), "8".to_string())]);
        assert_eq!(res.restart_required, Vec::<String>::new());
        assert_eq!(res.ui.values["split"], "8");

        let on_disk = fs::read_to_string(&conf).unwrap();
        assert!(on_disk.contains("unknown-custom-opt=keep-verbatim"));
        assert!(on_disk.contains("broken_line_without_equals"));
        assert!(on_disk.contains("split=8"));
        assert_eq!(
            sync.issues(),
            vec![ParseIssue {
                line: 4,
                kind: IssueKind::MissingEquals,
            }]
        );
        assert_eq!(sync.on_file_changed().unwrap(), ExternalChange::Ignored);
    }

    #[test]
    fn ui_changes_preserve_unprocessed_valid_external_edits_and_include_in_hot() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(&conf, "dir=D:\\dl\nsplit=16\nmax-concurrent-downloads=5\n").unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();

        // Externally write valid edits during the debounce window without calling `on_file_changed`.
        fs::write(
            &conf,
            "dir=D:\\dl\nsplit=16\nmax-concurrent-downloads=3\nmax-tries=9\n",
        )
        .unwrap();

        let res = sync.apply_ui_changes(&[("split", Some("8"))]).unwrap();
        let on_disk = fs::read_to_string(&conf).unwrap();
        assert!(on_disk.contains("max-tries=9"));
        assert!(on_disk.contains("max-concurrent-downloads=3"));
        assert!(on_disk.contains("split=8"));
        assert!(
            res.hot
                .contains(&("max-concurrent-downloads".to_string(), "3".to_string()))
        );
        assert!(
            res.hot
                .contains(&("max-tries".to_string(), "9".to_string()))
        );
        assert!(res.hot.contains(&("split".to_string(), "8".to_string())));
        assert_eq!(res.ui.values["max-concurrent-downloads"], "3");
        assert_eq!(res.ui.values["split"], "8");
        assert_eq!(sync.on_file_changed().unwrap(), ExternalChange::Ignored);
    }

    #[test]
    fn rpc_ui_changes_and_unset_always_require_restart() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        fs::write(
            &conf,
            "dir=D:\\dl\nrpc-listen-port=6800\n#rpc-secret=\n#rpc-allow-origin-all=false\n",
        )
        .unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();
        let res = sync
            .apply_ui_changes(&[
                ("rpc-listen-port", Some("6801")),
                ("rpc-secret", Some("topsecret")),
                ("rpc-allow-origin-all", Some("true")),
            ])
            .unwrap();
        assert_eq!(res.hot, Vec::<(String, String)>::new());
        assert_eq!(
            res.restart_required,
            vec![
                "rpc-allow-origin-all".to_string(),
                "rpc-listen-port".to_string(),
                "rpc-secret".to_string(),
            ]
        );
        assert_eq!(res.ui.values["rpc-listen-port"], "6801");
        assert_eq!(res.ui.values["rpc-secret"], "topsecret");
        assert_eq!(res.ui.values["rpc-allow-origin-all"], "true");

        let unset_res = sync.apply_ui_changes(&[("rpc-secret", None)]).unwrap();
        assert_eq!(unset_res.hot, Vec::<(String, String)>::new());
        assert_eq!(unset_res.restart_required, vec!["rpc-secret".to_string()]);
        assert_eq!(unset_res.ui.values["rpc-secret"], "");
        let on_disk = fs::read_to_string(&conf).unwrap();
        assert!(on_disk.contains("#rpc-secret="));
        assert!(!on_disk.contains("topsecret"));
    }

    #[test]
    fn ensure_session_file_ready_rebases_relocated_portable_session() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("aria2.conf");
        let new_session = dir.path().join("aria2.session");
        fs::write(
            &conf,
            "dir=D:\\dl\ninput-file=Z:\\NonExistentPortableDrive\\data\\aria2.session\nsave-session=Z:\\NonExistentPortableDrive\\data\\aria2.session\n",
        )
        .unwrap();

        let mut sync = ConfigSync::load(&conf).unwrap();
        assert!(sync.ensure_session_file_ready(&new_session).unwrap());
        assert!(new_session.is_file());
        assert_eq!(
            sync.get("input-file"),
            Some(new_session.to_string_lossy().as_ref())
        );
        assert_eq!(
            sync.get("save-session"),
            Some(new_session.to_string_lossy().as_ref())
        );
    }
}
