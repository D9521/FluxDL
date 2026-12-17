//! Self-updater for GitHub Releases (`D9521/FluxDL`) with zero extra HTTP/ZIP dependencies.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;

use crate::rpc_client::Aria2Rpc;
use crate::rpc_client::types::TaskStatus;

use super::event::{Notice, UiEvent, UiSink, UpdateStatus};

/// Target GitHub repository (`owner/name`) for FluxDL releases.
pub const GITHUB_REPO: &str = "D9521/FluxDL";
/// Compile-time crate version (matches Cargo.toml).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// GitHub REST endpoint returning the latest published release.
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/D9521/FluxDL/releases/latest";

/// Parsed `major.minor.patch` semantic version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// Parses tags such as `"v0.1.4"`, `"0.2.0"`, or `"v1.0.0-beta.1"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let core = trimmed.split(['-', '+']).next()?;
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

/// Verified metadata for a newer GitHub Release asset ready to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: u64,
    pub is_zip: bool,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Parses GitHub `/releases/latest` JSON and returns `Some(ReleaseInfo)` if a newer compatible
/// Windows release asset is available relative to `current_version`.
pub fn parse_github_release(
    json_raw: &str,
    current_version: &str,
) -> Result<Option<ReleaseInfo>, String> {
    let release: GhRelease =
        serde_json::from_str(json_raw).map_err(|e| format!("invalid GitHub release JSON: {e}"))?;

    if release.draft || release.prerelease {
        return Ok(None);
    }

    let current = SemVer::parse(current_version)
        .ok_or_else(|| format!("invalid current version: {current_version}"))?;
    let remote = SemVer::parse(&release.tag_name)
        .ok_or_else(|| format!("invalid remote tag version: {}", release.tag_name))?;

    if remote <= current {
        return Ok(None);
    }

    let asset = select_windows_asset(&release.assets)
        .ok_or_else(|| "no compatible Windows release asset found".to_string())?;

    if !is_trusted_github_asset_url(&asset.browser_download_url) {
        return Err("release asset URL is not hosted on GitHub".to_string());
    }

    let normalized_version = format!("{}.{}.{}", remote.major, remote.minor, remote.patch);
    let is_zip = asset.name.to_ascii_lowercase().ends_with(".zip");

    Ok(Some(ReleaseInfo {
        version: normalized_version,
        tag_name: release.tag_name,
        html_url: release.html_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        is_zip,
    }))
}

fn select_windows_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    // 1. Prefer `FluxDL-*-win64.zip` or any Windows zip archive.
    if let Some(a) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".zip") && (lower.contains("win64") || lower.contains("windows"))
    }) {
        return Some(a);
    }
    // 2. Fallback: any zip archive containing `fluxdl`.
    if let Some(a) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".zip") && lower.contains("fluxdl")
    }) {
        return Some(a);
    }
    // 3. Fallback: standalone `fluxdl.exe`.
    assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".exe") && lower.contains("fluxdl")
    })
}

fn is_trusted_github_asset_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://github.com/")
        || lower.starts_with("https://objects.githubusercontent.com/")
        || lower.starts_with("https://release-assets.githubusercontent.com/")
}

/// Checks whether `exe_path` starts with a Windows PE `"MZ"` header and meets `min_bytes`.
pub fn verify_pe_executable(exe_path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = fs::metadata(exe_path).map_err(|e| format!("cannot stat downloaded binary: {e}"))?;
    if !meta.is_file() || meta.len() < min_bytes {
        return Err("downloaded fluxdl.exe is incomplete or corrupted".to_string());
    }
    let mut file =
        File::open(exe_path).map_err(|e| format!("cannot read downloaded binary: {e}"))?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)
        .map_err(|e| format!("failed to read PE header: {e}"))?;
    if &magic != b"MZ" {
        return Err("downloaded file is not a valid Windows executable".to_string());
    }
    Ok(())
}

/// Finds the extracted directory containing `fluxdl.exe` (supporting both flat and single-folder zips).
pub fn locate_extracted_payload_dir(extract_root: &Path) -> Option<PathBuf> {
    if extract_root.join("fluxdl.exe").is_file() {
        return Some(extract_root.to_path_buf());
    }
    let entries = fs::read_dir(extract_root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("fluxdl.exe").is_file() {
            return Some(path);
        }
    }
    None
}

/// Verifies that `target_dir` can be written to by the current user before closing the app.
pub fn verify_dir_writable(target_dir: &Path) -> Result<(), String> {
    let probe = target_dir.join(format!(".fluxdl_update_probe_{}", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| {
        format!(
            "install folder is not writable ({}): {e}",
            target_dir.display()
        )
    })?;
    let _ = fs::remove_file(&probe);
    Ok(())
}

/// Removes any leftover `.bak` file next to the running binary from a previous update.
pub fn cleanup_old_update_artifacts(exe_dir: &Path) {
    let _ = fs::remove_file(exe_dir.join("fluxdl.exe.bak"));
}

/// Extracts a `.zip` archive into `dest_dir` using built-in OS tools (`tar.exe` / PowerShell on Windows).
pub fn extract_zip_archive(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("failed to create extract dir: {e}"))?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        // Windows 10 1803+ / Windows 11 ship bsdtar (`tar.exe`), which extracts `.zip` quickly.
        let tar_ok = Command::new("tar.exe")
            .arg("-xf")
            .arg(zip_path)
            .arg("-C")
            .arg(dest_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success());
        if tar_ok {
            return Ok(());
        }

        // Fallback to PowerShell Expand-Archive.
        let zip_escaped = ps_single_quote(&zip_path.to_string_lossy());
        let dest_escaped = ps_single_quote(&dest_dir.to_string_lossy());
        let script = format!(
            "Expand-Archive -LiteralPath {zip_escaped} -DestinationPath {dest_escaped} -Force"
        );
        let status = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                &script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| format!("failed to invoke Expand-Archive: {e}"))?;

        if status.success() {
            Ok(())
        } else {
            Err(format!("Expand-Archive failed with {status}"))
        }
    }

    #[cfg(not(windows))]
    {
        let _ = zip_path;
        Err("self-update extraction is only implemented on Windows".to_string())
    }
}

/// Renders the detached PowerShell script that waits for `current_pid` to exit,
/// atomically swaps `fluxdl.exe` (with rollback on error), updates bundled files,
/// relaunches the new `fluxdl.exe`, and cleans up temporary staging files.
pub fn render_windows_updater_script(
    source_dir: &Path,
    target_dir: &Path,
    current_pid: u32,
    staging_root: &Path,
) -> String {
    let src = ps_single_quote(&source_dir.to_string_lossy());
    let dst = ps_single_quote(&target_dir.to_string_lossy());
    let stage = ps_single_quote(&staging_root.to_string_lossy());

    format!(
        r#"$ErrorActionPreference = 'Stop'
$OldPid = {current_pid}
$SourceDir = {src}
$TargetDir = {dst}
$StagingRoot = {stage}

for ($i = 0; $i -lt 60; $i++) {{
    if (-not (Get-Process -Id $OldPid -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Sleep -Milliseconds 300

$TargetExe = Join-Path $TargetDir 'fluxdl.exe'
$BackupExe = Join-Path $TargetDir 'fluxdl.exe.bak'
$NewExe = Join-Path $SourceDir 'fluxdl.exe'

$swapped = $false
for ($attempt = 0; $attempt -lt 15; $attempt++) {{
    try {{
        if (Test-Path -LiteralPath $BackupExe) {{
            Remove-Item -LiteralPath $BackupExe -Force -ErrorAction SilentlyContinue
        }}
        if (Test-Path -LiteralPath $TargetExe) {{
            Move-Item -LiteralPath $TargetExe -Destination $BackupExe -Force
        }}
        Copy-Item -LiteralPath $NewExe -Destination $TargetExe -Force
        $swapped = $true
        break
    }} catch {{
        if ((-not (Test-Path -LiteralPath $TargetExe)) -and (Test-Path -LiteralPath $BackupExe)) {{
            Move-Item -LiteralPath $BackupExe -Destination $TargetExe -Force -ErrorAction SilentlyContinue
        }}
        Start-Sleep -Milliseconds 400
    }}
}}

if ($swapped) {{
    Get-ChildItem -LiteralPath $SourceDir -Force | Where-Object {{ $_.Name -ine 'fluxdl.exe' }} | ForEach-Object {{
        $destItem = Join-Path $TargetDir $_.Name
        for ($retry = 0; $retry -lt 8; $retry++) {{
            try {{
                Copy-Item -LiteralPath $_.FullName -Destination $destItem -Recurse -Force
                break
            }} catch {{
                Start-Sleep -Milliseconds 300
            }}
        }}
    }}
    Remove-Item -LiteralPath $BackupExe -Force -ErrorAction SilentlyContinue
}}

if (Test-Path -LiteralPath $TargetExe) {{
    Start-Process -FilePath $TargetExe -WorkingDirectory $TargetDir
}}

Start-Sleep -Milliseconds 500
Remove-Item -LiteralPath $StagingRoot -Recurse -Force -ErrorAction SilentlyContinue
"#
    )
}

/// Writes and spawns the detached Windows self-update script without showing a console window.
pub fn spawn_windows_replace_and_relaunch(
    source_dir: &Path,
    target_dir: &Path,
    current_pid: u32,
    staging_root: &Path,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;

        let script_path = staging_root.join(format!("apply_update_{current_pid}.ps1"));
        let script_body =
            render_windows_updater_script(source_dir, target_dir, current_pid, staging_root);

        // Write UTF-8 with BOM so Windows PowerShell 5.1 always decodes Unicode/CJK paths accurately.
        let mut bytes = Vec::with_capacity(3 + script_body.len());
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        bytes.extend_from_slice(script_body.as_bytes());
        fs::write(&script_path, bytes)
            .map_err(|e| format!("failed to write updater script: {e}"))?;

        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn()
            .map_err(|e| format!("failed to launch updater process: {e}"))?;

        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = (source_dir, target_dir, current_pid, staging_root);
        Err("automatic binary replacement is only supported on Windows".to_string())
    }
}

fn ps_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "''"))
}

/// Mutable update staging state owned by the background controller actor.
#[derive(Debug, Default)]
pub struct UpdateRuntime {
    pub latest: Option<ReleaseInfo>,
    pub staged_source_dir: Option<PathBuf>,
    pub staged_root_dir: Option<PathBuf>,
    pub staged_version: Option<String>,
}

/// Checks GitHub Releases via managed `aria2c`, emits status/notices, and optionally auto-installs.
pub async fn run_check_for_updates(
    rpc: &mut Aria2Rpc,
    runtime: &mut UpdateRuntime,
    exe_dir: &Path,
    manual: bool,
    auto_install: bool,
    sink: &impl UiSink,
) {
    let Some(release) = fetch_latest_release(rpc, runtime, manual, sink).await else {
        return;
    };

    if auto_install {
        run_install_update(rpc, runtime, exe_dir, true, sink).await;
    } else {
        sink.emit(UiEvent::Notice(Notice::UpdateAvailable {
            version: release.version,
        }));
    }
}

async fn fetch_latest_release(
    rpc: &mut Aria2Rpc,
    runtime: &mut UpdateRuntime,
    manual: bool,
    sink: &impl UiSink,
) -> Option<ReleaseInfo> {
    sink.emit(UiEvent::UpdateState(UpdateStatus::Checking));

    let temp_dir = std::env::temp_dir().join("fluxdl-update");
    if let Err(err) = fs::create_dir_all(&temp_dir) {
        let detail = err.to_string();
        if manual {
            sink.emit(UiEvent::UpdateState(UpdateStatus::Failed {
                detail: detail.clone(),
            }));
            sink.emit(UiEvent::Notice(Notice::UpdateFailed { detail }));
        } else {
            sink.emit(UiEvent::UpdateState(UpdateStatus::Idle));
        }
        return None;
    }

    let meta_name = format!("latest_release_{}.json", std::process::id());
    let meta_path = temp_dir.join(&meta_name);
    let headers = vec![
        "Accept: application/vnd.github+json".to_string(),
        format!("User-Agent: FluxDL/{CURRENT_VERSION}"),
    ];

    let fetch_res = download_temp_via_aria2(
        rpc,
        LATEST_RELEASE_API_URL,
        &temp_dir,
        &meta_name,
        &headers,
        1,
        20,
    )
    .await;

    let raw_json = match fetch_res {
        Ok(()) => fs::read_to_string(&meta_path).map_err(|e| e.to_string()),
        Err(err) => Err(err),
    };
    let _ = fs::remove_file(&meta_path);

    let json = match raw_json {
        Ok(s) => s,
        Err(detail) => {
            if manual {
                sink.emit(UiEvent::UpdateState(UpdateStatus::Failed {
                    detail: detail.clone(),
                }));
                sink.emit(UiEvent::Notice(Notice::UpdateFailed { detail }));
            } else {
                sink.emit(UiEvent::UpdateState(UpdateStatus::Idle));
            }
            return None;
        }
    };

    match parse_github_release(&json, CURRENT_VERSION) {
        Ok(None) => {
            runtime.latest = None;
            sink.emit(UiEvent::UpdateState(UpdateStatus::UpToDate));
            if manual {
                sink.emit(UiEvent::Notice(Notice::UpdateUpToDate));
            }
            None
        }
        Ok(Some(release)) => {
            sink.emit(UiEvent::UpdateState(UpdateStatus::Available {
                version: release.version.clone(),
                asset_name: release.asset_name.clone(),
            }));
            runtime.latest = Some(release.clone());
            Some(release)
        }
        Err(detail) => {
            if manual {
                sink.emit(UiEvent::UpdateState(UpdateStatus::Failed {
                    detail: detail.clone(),
                }));
                sink.emit(UiEvent::Notice(Notice::UpdateFailed { detail }));
            } else {
                sink.emit(UiEvent::UpdateState(UpdateStatus::Idle));
            }
            None
        }
    }
}

/// Downloads (if not already staged), verifies, extracts, and launches the Windows replacement script.
pub async fn run_install_update(
    rpc: &mut Aria2Rpc,
    runtime: &mut UpdateRuntime,
    exe_dir: &Path,
    defer_if_busy: bool,
    sink: &impl UiSink,
) {
    // If already downloaded & verified earlier (e.g. deferred while active downloads ran), apply now.
    if let (Some(src), Some(root), Some(ver)) = (
        runtime.staged_source_dir.clone(),
        runtime.staged_root_dir.clone(),
        runtime.staged_version.clone(),
    ) && src.join("fluxdl.exe").is_file()
    {
        if let Err(detail) = verify_dir_writable(exe_dir) {
            emit_update_error(detail, sink);
            return;
        }
        if let Err(detail) =
            spawn_windows_replace_and_relaunch(&src, exe_dir, std::process::id(), &root)
        {
            emit_update_error(detail, sink);
            return;
        }
        sink.emit(UiEvent::UpdateState(UpdateStatus::ReadyToRestart {
            version: ver,
        }));
        sink.emit(UiEvent::RestartForUpdate);
        return;
    }

    if runtime.latest.is_none() {
        let _ = fetch_latest_release(rpc, runtime, true, sink).await;
    }
    let Some(release) = runtime.latest.clone() else {
        return;
    };

    if let Err(detail) = verify_dir_writable(exe_dir) {
        emit_update_error(detail, sink);
        return;
    }

    let version = release.version.clone();
    sink.emit(UiEvent::UpdateState(UpdateStatus::Downloading {
        version: version.clone(),
    }));
    sink.emit(UiEvent::Notice(Notice::UpdateDownloading {
        version: version.clone(),
    }));

    let staging_root = std::env::temp_dir().join("fluxdl-update").join(format!(
        "v{}_{}",
        version,
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&staging_root);
    if let Err(err) = fs::create_dir_all(&staging_root) {
        emit_update_error(err.to_string(), sink);
        return;
    }

    let asset_file_name = if release.is_zip {
        "release.zip"
    } else {
        "fluxdl.exe"
    };
    let asset_path = staging_root.join(asset_file_name);
    let headers = vec![format!("User-Agent: FluxDL/{CURRENT_VERSION}")];

    if let Err(detail) = download_temp_via_aria2(
        rpc,
        &release.download_url,
        &staging_root,
        asset_file_name,
        &headers,
        4,
        180,
    )
    .await
    {
        let _ = fs::remove_dir_all(&staging_root);
        emit_update_error(detail, sink);
        return;
    }

    let payload_dir = if release.is_zip {
        let extract_dir = staging_root.join("extracted");
        if let Err(detail) = extract_zip_archive(&asset_path, &extract_dir) {
            let _ = fs::remove_dir_all(&staging_root);
            emit_update_error(detail, sink);
            return;
        }
        let _ = fs::remove_file(&asset_path);
        match locate_extracted_payload_dir(&extract_dir) {
            Some(dir) => dir,
            None => {
                let _ = fs::remove_dir_all(&staging_root);
                emit_update_error(
                    "release archive does not contain fluxdl.exe".to_string(),
                    sink,
                );
                return;
            }
        }
    } else {
        staging_root.clone()
    };

    if let Err(detail) = verify_pe_executable(&payload_dir.join("fluxdl.exe"), 512 * 1024) {
        let _ = fs::remove_dir_all(&staging_root);
        emit_update_error(detail, sink);
        return;
    }

    runtime.staged_source_dir = Some(payload_dir.clone());
    runtime.staged_root_dir = Some(staging_root.clone());
    runtime.staged_version = Some(version.clone());

    if defer_if_busy
        && let Ok(snap) = rpc.poll_snapshot().await
        && snap.global_stat.num_active > 0
    {
        sink.emit(UiEvent::UpdateState(UpdateStatus::ReadyToRestart {
            version: version.clone(),
        }));
        sink.emit(UiEvent::Notice(Notice::UpdateReadyToRestart { version }));
        return;
    }

    if let Err(detail) =
        spawn_windows_replace_and_relaunch(&payload_dir, exe_dir, std::process::id(), &staging_root)
    {
        emit_update_error(detail, sink);
        return;
    }

    sink.emit(UiEvent::UpdateState(UpdateStatus::ReadyToRestart {
        version,
    }));
    sink.emit(UiEvent::RestartForUpdate);
}

fn emit_update_error(detail: String, sink: &impl UiSink) {
    sink.emit(UiEvent::UpdateState(UpdateStatus::Failed {
        detail: detail.clone(),
    }));
    sink.emit(UiEvent::Notice(Notice::UpdateFailed { detail }));
}

async fn download_temp_via_aria2(
    rpc: &mut Aria2Rpc,
    url: &str,
    dest_dir: &Path,
    out_name: &str,
    headers: &[String],
    connections: u8,
    timeout_secs: u64,
) -> Result<(), String> {
    let target = dest_dir.join(out_name);
    let _ = fs::remove_file(&target);

    let mut opts = BTreeMap::new();
    opts.insert(
        "dir".to_string(),
        Value::String(dest_dir.to_string_lossy().into_owned()),
    );
    opts.insert("out".to_string(), Value::String(out_name.to_string()));
    opts.insert(
        "allow-overwrite".to_string(),
        Value::String("true".to_string()),
    );
    opts.insert(
        "auto-file-renaming".to_string(),
        Value::String("false".to_string()),
    );
    opts.insert("max-tries".to_string(), Value::String("2".to_string()));
    opts.insert("timeout".to_string(), Value::String("15".to_string()));
    opts.insert(
        "connect-timeout".to_string(),
        Value::String("10".to_string()),
    );
    opts.insert(
        "max-connection-per-server".to_string(),
        Value::String(connections.to_string()),
    );
    opts.insert("split".to_string(), Value::String(connections.to_string()));
    if !headers.is_empty() {
        opts.insert(
            "header".to_string(),
            Value::Array(headers.iter().cloned().map(Value::String).collect()),
        );
    }

    let gid = rpc
        .add_uri_with_values(vec![url.to_string()], Some(opts))
        .await
        .map_err(|e| e.to_string())?;

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut completed = false;
    let mut err_msg = "download timed out".to_string();

    while Instant::now() < deadline {
        match rpc
            .tell_status(&gid, Some(&["status", "errorMessage", "errorCode"]))
            .await
        {
            Ok(info) => match info.status {
                TaskStatus::Complete => {
                    completed = true;
                    break;
                }
                TaskStatus::Error | TaskStatus::Removed => {
                    if let Some(msg) = info.error_message.filter(|m| !m.trim().is_empty()) {
                        err_msg = msg;
                    } else if let Some(code) = info.error_code.filter(|c| !c.trim().is_empty()) {
                        err_msg = format!("aria2 error code {code}");
                    } else {
                        err_msg = "download failed".to_string();
                    }
                    break;
                }
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            },
            Err(err) => {
                err_msg = err.to_string();
                break;
            }
        }
    }

    if !completed {
        let _ = rpc.force_remove(&gid).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
    let _ = rpc.remove_download_result(&gid).await;

    if completed && target.is_file() {
        Ok(())
    } else {
        Err(err_msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parses_and_orders_versions_correctly() {
        let v013 = SemVer::parse("v0.1.3").unwrap();
        let v014 = SemVer::parse("0.1.4").unwrap();
        let v020 = SemVer::parse("v0.2.0").unwrap();
        let v100 = SemVer::parse("v1.0.0-rc.1").unwrap();
        assert!(v013 < v014);
        assert!(v014 < v020);
        assert!(v020 < v100);
        assert_eq!(SemVer::parse("not-a-version"), None);
    }

    #[test]
    fn parse_github_release_detects_newer_win64_zip_and_ignores_same_or_older() {
        let json = r#"{
            "tag_name": "v0.1.4",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/D9521/FluxDL/releases/tag/v0.1.4",
            "assets": [
                {
                    "name": "FluxDL-v0.1.4-linux.tar.gz",
                    "browser_download_url": "https://github.com/D9521/FluxDL/releases/download/v0.1.4/FluxDL-v0.1.4-linux.tar.gz",
                    "size": 1000
                },
                {
                    "name": "FluxDL-v0.1.4-win64.zip",
                    "browser_download_url": "https://github.com/D9521/FluxDL/releases/download/v0.1.4/FluxDL-v0.1.4-win64.zip",
                    "size": 9500000
                }
            ]
        }"#;

        let info = parse_github_release(json, "0.1.3").unwrap().unwrap();
        assert_eq!(info.version, "0.1.4");
        assert_eq!(info.asset_name, "FluxDL-v0.1.4-win64.zip");
        assert!(info.is_zip);

        // Same or newer local version returns None.
        assert_eq!(parse_github_release(json, "0.1.4").unwrap(), None);
        assert_eq!(parse_github_release(json, "0.2.0").unwrap(), None);
    }

    #[test]
    fn parse_github_release_rejects_untrusted_asset_host() {
        let json = r#"{
            "tag_name": "v9.9.9",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "FluxDL-v9.9.9-win64.zip",
                    "browser_download_url": "https://evil.example.com/FluxDL.zip",
                    "size": 100
                }
            ]
        }"#;
        assert!(parse_github_release(json, "0.1.3").is_err());
    }

    #[test]
    fn locate_payload_and_verify_pe_header_work_for_nested_and_flat_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("FluxDL-v0.1.4-win64");
        fs::create_dir_all(&nested).unwrap();
        let fake_exe = nested.join("fluxdl.exe");
        let mut content = b"MZ".to_vec();
        content.resize(256, 0);
        fs::write(&fake_exe, content).unwrap();

        let found = locate_extracted_payload_dir(tmp.path()).unwrap();
        assert_eq!(found, nested);
        assert!(verify_pe_executable(&fake_exe, 64).is_ok());

        let bad_exe = tmp.path().join("bad.exe");
        fs::write(&bad_exe, b"NOT_A_PE_BINARY_FILE").unwrap();
        assert!(verify_pe_executable(&bad_exe, 4).is_err());
    }

    #[test]
    fn updater_script_escapes_single_quotes_and_preserves_pid() {
        let script = render_windows_updater_script(
            Path::new(r"C:\Temp\stage\FluxDL-v0.1.4-win64"),
            Path::new(r"D:\User's Apps\FluxDL"),
            4321,
            Path::new(r"C:\Temp\stage"),
        );
        assert!(script.contains("$OldPid = 4321"));
        assert!(script.contains("$TargetDir = 'D:\\User''s Apps\\FluxDL'"));
        assert!(script.contains("Move-Item -LiteralPath $TargetExe -Destination $BackupExe"));
        assert!(script.contains("Start-Process -FilePath $TargetExe"));
    }
}
