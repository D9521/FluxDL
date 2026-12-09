//! Lossless bidirectional `aria2.conf` synchronization engine.

pub mod atomic;
pub mod document;
pub mod schema;
pub mod template;
pub mod watcher;

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use document::{ConfDocument, ParseIssue, PatchError};
use schema::{UI_SETTINGS, ValueError, find_ui_setting, is_hot_reloadable, validate};

/// Current effective values for the 8 UI-whitelisted settings.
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
            ConfigError::UnknownSetting(key) => write!(f, "unknown UI setting: {key}"),
            ConfigError::Validation { key, error } => {
                write!(f, "invalid value for {key}: {error}")
            }
            ConfigError::Patch { key, error } => {
                write!(f, "cannot patch {key}: {error}")
            }
            ConfigError::Io(err) => write!(f, "config I/O error: {err}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Validation { error, .. } => Some(error),
            ConfigError::Patch { error, .. } => Some(error),
            ConfigError::Io(err) => Some(err),
            ConfigError::UnknownSetting(_) => None,
        }
    }
}

impl From<io::Error> for ConfigError {
    fn from(err: io::Error) -> Self {
        ConfigError::Io(err)
    }
}

/// Coordinates lossless patching, atomic saves, self-write suppression, and external diffs.
pub struct ConfigSync {
    path: PathBuf,
    doc: ConfDocument,
    last_content: String,
    last_valid: BTreeMap<String, String>,
}

impl ConfigSync {
    /// Loads `aria2.conf` from disk. Syntax or value errors are preserved via [`Self::issues`]
    /// rather than failing the load, so the UI can prompt the user to fix them.
    pub fn load(path: &Path) -> io::Result<Self> {
        let content = fs::read_to_string(path)?;
        let doc = ConfDocument::parse(&content);
        let bad = collect_bad_values(&doc);

        let mut last_valid = doc.effective();
        for (bad_key, _) in &bad {
            last_valid.remove(bad_key);
        }

        Ok(Self {
            path: path.to_path_buf(),
            doc,
            last_content: content,
            last_valid,
        })
    }

    /// Returns the watched `aria2.conf` path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the effective value for any key from the last valid configuration state.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.last_valid.get(key).map(String::as_str)
    }

    /// Returns the 8 UI-whitelisted settings using `aria2_default` or `""` for missing keys.
    pub fn ui_settings(&self) -> UiSettings {
        ui_settings_from_map(&self.last_valid)
    }

    /// Returns syntax issues detected in the current parsed document.
    pub fn issues(&self) -> Vec<ParseIssue> {
        self.doc.issues()
    }

    /// Returns invalid whitelist values `(key, 1-based line)` in the current parsed document.
    pub fn bad_values(&self) -> Vec<(String, usize)> {
        collect_bad_values(&self.doc)
    }

    /// Validates all UI changes first, patches `aria2.conf` atomically once, and reports hot/restart keys.
    pub fn apply_ui_changes(
        &mut self,
        changes: &[(&str, Option<&str>)],
    ) -> Result<UiApplyResult, ConfigError> {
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

        let mut next_doc = self.doc.clone();
        for &(key, maybe_val) in changes {
            match maybe_val {
                Some(val) => {
                    next_doc.set(key, val).map_err(|error| ConfigError::Patch {
                        key: key.to_string(),
                        error,
                    })?;
                }
                None => {
                    next_doc.unset(key);
                }
            }
        }

        let next_content = next_doc.render();
        if next_content != self.last_content {
            atomic::atomic_write(&self.path, next_content.as_bytes())?;
        }

        let next_valid = next_doc.effective();
        let (hot, restart_required) = diff_changes(&self.last_valid, &next_valid);
        let ui = ui_settings_from_map(&next_valid);

        self.doc = next_doc;
        self.last_content = next_content;
        self.last_valid = next_valid;

        Ok(UiApplyResult {
            hot,
            restart_required,
            ui,
        })
    }

    /// Re-reads `aria2.conf` from disk, suppressing self-writes and rejecting invalid edits while
    /// keeping the previous valid state intact.
    pub fn on_file_changed(&mut self) -> io::Result<ExternalChange> {
        let content = fs::read_to_string(&self.path)?;
        if content == self.last_content {
            return Ok(ExternalChange::Ignored);
        }

        let next_doc = ConfDocument::parse(&content);
        let issues = next_doc.issues();
        let bad_values = collect_bad_values(&next_doc);

        if !issues.is_empty() || !bad_values.is_empty() {
            // Track latest observed content so reverting back to the prior valid text triggers Applied.
            self.last_content = content;
            return Ok(ExternalChange::Invalid { issues, bad_values });
        }

        let next_valid = next_doc.effective();
        let (hot, restart_required) = diff_changes(&self.last_valid, &next_valid);
        let ui = ui_settings_from_map(&next_valid);

        self.doc = next_doc;
        self.last_content = content;
        self.last_valid = next_valid;

        Ok(ExternalChange::Applied {
            hot,
            restart_required,
            ui,
        })
    }
}

fn collect_bad_values(doc: &ConfDocument) -> Vec<(String, usize)> {
    let mut bad = Vec::new();
    for spec in UI_SETTINGS {
        if let Some(val) = doc.get(spec.key)
            && validate(&spec.kind, val).is_err()
        {
            bad.push((spec.key.to_string(), doc.line_of(spec.key).unwrap_or(1)));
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
        if old.get(key) != Some(new_val) {
            if is_hot_reloadable(key) {
                hot.push((key.clone(), new_val.clone()));
            } else {
                restart_required.push(key.clone());
            }
        }
    }

    for key in old.keys() {
        if !new.contains_key(key) {
            if let Some(default_val) = find_ui_setting(key).and_then(|spec| spec.aria2_default) {
                hot.push((key.clone(), default_val.to_string()));
            } else {
                restart_required.push(key.clone());
            }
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
        assert!(res.restart_required.is_empty());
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
}
