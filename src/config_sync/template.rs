//! First-run data directory resolution and default `aria2.conf` / `aria2.session` initialization.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Resolved file locations inside the `FluxDL` data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    pub dir: PathBuf,
    pub conf: PathBuf,
    pub session: PathBuf,
    pub ui_ini: PathBuf,
}

/// Resolves the `FluxDL` data directory.
///
/// Uses `<exe_dir>/data` when any portable marker is present next to the executable:
/// - `portable` (file or directory)
/// - `portable.txt` (file)
/// - `data/aria2.conf` (pre-existing portable data folder)
///
/// Otherwise falls back to `<config_dir>/FluxDL`.
#[must_use]
pub fn resolve_data_dir(exe_dir: &Path) -> PathBuf {
    let is_portable = exe_dir.join("portable").exists()
        || exe_dir.join("portable.txt").is_file()
        || exe_dir.join("data").join("aria2.conf").is_file();
    if is_portable {
        return exe_dir.join("data");
    }
    dirs::config_dir().map_or_else(|| exe_dir.join("data"), |base| base.join("FluxDL"))
}

/// Ensures the data directory, `aria2.conf`, and `aria2.session` exist without overwriting existing files.
///
/// # Errors
///
/// Returns an `io::Error` if creating the directory or initializing missing files fails.
pub fn ensure_initialized(dir: &Path, download_dir: &Path) -> io::Result<DataPaths> {
    fs::create_dir_all(dir)?;

    let conf = dir.join("aria2.conf");
    let session = dir.join("aria2.session");
    let ui_ini = dir.join("ui.ini");

    let content = render_default_conf(download_dir, &session);
    create_file_if_missing(&conf, content.as_bytes())?;
    create_file_if_missing(&session, b"")?;

    Ok(DataPaths {
        dir: dir.to_path_buf(),
        conf,
        session,
        ui_ini,
    })
}

fn create_file_if_missing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(err) => return Err(err),
    };

    let write_res = (|| -> io::Result<()> {
        if !bytes.is_empty() {
            file.write_all(bytes)?;
        }
        file.sync_all()
    })();
    drop(file);

    if let Err(err) = write_res {
        if let Err(rm_err) = fs::remove_file(path)
            && rm_err.kind() != io::ErrorKind::NotFound
        {
            crate::logging::warn(&format!(
                "failed to clean up partial file {}: {rm_err}",
                path.display()
            ));
        }
        return Err(err);
    }

    Ok(())
}

/// Renders the default `aria2.conf` template with Traditional Chinese section comments.
#[must_use]
pub fn render_default_conf(download_dir: &Path, session: &Path) -> String {
    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    let dl_path = absolutize_lossy(download_dir);
    let session_path = absolutize_lossy(session);

    let dir_line = format!("dir={dl_path}");
    let input_file_line = format!("input-file={session_path}");
    let save_session_line = format!("save-session={session_path}");

    let lines = [
        "# FluxDL 預設 aria2 設定檔",
        "# 可自由編輯；在 UI 修改設定時僅會更新對應項目，其餘內容將完整保留。",
        "",
        "# ==== 【基本設定】 ====",
        &dir_line,
        "max-concurrent-downloads=5",
        "max-connection-per-server=16",
        "split=16",
        "max-overall-download-limit=0",
        "max-overall-upload-limit=0",
        "seed-ratio=1.0",
        "#all-proxy=",
        "",
        "# ==== 【RPC】 ====",
        "enable-rpc=true",
        "rpc-listen-port=6800",
        "#rpc-secret=",
        "#rpc-allow-origin-all=false",
        "#rpc-listen-all=false",
        "",
        "# ==== 【Session】 ====",
        &input_file_line,
        &save_session_line,
        "save-session-interval=30",
        "continue=true",
        "",
        "# ==== 【BT】 ====",
        "enable-dht=true",
        "enable-peer-exchange=true",
        "bt-max-peers=55",
        "#listen-port=6881-6999",
        "#bt-tracker=",
        "",
        "# ==== 【進階範例】 ====",
        "#user-agent=Mozilla/5.0",
        "#disk-cache=32M",
        "#file-allocation=none",
        "#min-split-size=10M",
        "#max-tries=5",
        "#retry-wait=5",
        "#auto-file-renaming=true",
        "#check-integrity=true",
        "#log-level=warn",
    ];

    let mut out = lines.join(eol);
    out.push_str(eol);
    out
}

fn absolutize_lossy(path: &Path) -> String {
    if path.is_absolute() {
        return path.to_string_lossy().into_owned();
    }
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_sync::document::ConfDocument;
    use crate::config_sync::schema::{UI_SETTINGS, validate};

    #[test]
    fn resolve_data_dir_respects_portable_marker() {
        let dir = tempfile::tempdir().unwrap();
        let non_portable = resolve_data_dir(dir.path());
        assert_ne!(non_portable, dir.path().join("data"));
        assert!(non_portable.ends_with("FluxDL"));

        // 1. Extensionless `portable` file
        fs::write(dir.path().join("portable"), b"").unwrap();
        assert_eq!(resolve_data_dir(dir.path()), dir.path().join("data"));
        fs::remove_file(dir.path().join("portable")).unwrap();

        // 2. `portable` directory
        fs::create_dir(dir.path().join("portable")).unwrap();
        assert_eq!(resolve_data_dir(dir.path()), dir.path().join("data"));
        fs::remove_dir(dir.path().join("portable")).unwrap();

        // 3. `portable.txt` file
        fs::write(dir.path().join("portable.txt"), b"").unwrap();
        assert_eq!(resolve_data_dir(dir.path()), dir.path().join("data"));
        fs::remove_file(dir.path().join("portable.txt")).unwrap();

        // 4. Pre-existing `data/aria2.conf`
        fs::create_dir(dir.path().join("data")).unwrap();
        fs::write(dir.path().join("data").join("aria2.conf"), b"").unwrap();
        assert_eq!(resolve_data_dir(dir.path()), dir.path().join("data"));
    }

    #[test]
    fn ensure_initialized_creates_once_and_never_overwrites() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let download_dir = root.path().join("Downloads");

        let paths = ensure_initialized(&data_dir, &download_dir).unwrap();
        assert!(paths.conf.is_file());
        assert!(paths.session.is_file());
        assert_eq!(paths.ui_ini, data_dir.join("ui.ini"));
        assert_eq!(fs::read(&paths.session).unwrap(), b"");

        let custom_conf = "# custom\nsplit=4\n";
        let custom_session = "http://example.com/file.bin\n";
        fs::write(&paths.conf, custom_conf).unwrap();
        fs::write(&paths.session, custom_session).unwrap();

        let paths2 = ensure_initialized(&data_dir, &download_dir).unwrap();
        assert_eq!(paths2, paths);
        assert_eq!(fs::read_to_string(&paths.conf).unwrap(), custom_conf);
        assert_eq!(fs::read_to_string(&paths.session).unwrap(), custom_session);
    }

    #[test]
    fn default_template_parses_cleanly_and_validates_all_ui_settings() {
        let root = tempfile::tempdir().unwrap();
        let download_dir = root.path().join("Downloads");
        let session = root.path().join("aria2.session");

        let rendered = render_default_conf(&download_dir, &session);
        let doc = ConfDocument::parse(&rendered);
        assert!(
            doc.issues().is_empty(),
            "template issues: {:?}",
            doc.issues()
        );

        for spec in UI_SETTINGS {
            let val = doc
                .get(spec.key)
                .or(spec.aria2_default)
                .expect("whitelist key must have template value or aria2_default");
            assert!(
                validate(&spec.kind, val).is_ok(),
                "template value for {} ({val:?}) failed validation",
                spec.key
            );
        }

        let input_file = doc.get("input-file").unwrap();
        let save_session = doc.get("save-session").unwrap();
        assert!(Path::new(input_file).is_absolute());
        assert!(Path::new(save_session).is_absolute());
    }
}
