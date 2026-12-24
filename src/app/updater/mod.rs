//! Self-updater for GitHub Releases (`D9521/FluxDL`) with zero extra HTTP/ZIP dependencies.

mod github;
mod script;

use std::fs;
use std::path::{Path, PathBuf};

use crate::rpc_client::Aria2Rpc;

use super::event::{Notice, UiEvent, UiSink, UpdateStatus};
use super::temp_fetch::{
    InternalGidSet, TempDownloadRequest, download_temp_via_aria2, remove_dir_best_effort,
    remove_file_best_effort,
};
use super::updater_verify::{parse_checksum_for_asset, verify_downloaded_asset, verify_pe_binary};

pub use github::{
    CURRENT_VERSION, GITHUB_REPO, LATEST_RELEASE_API_URL, ReleaseInfo, SemVer, parse_github_release,
};
pub use script::{
    extract_zip_archive, render_windows_updater_script, spawn_windows_replace_and_relaunch,
};

/// Checks whether `exe_path` starts with a Windows PE header and meets `min_bytes`.
///
/// # Errors
///
/// Returns an error string if the binary is missing, too small, unreadable, or lacks a valid PE header.
pub fn verify_pe_executable(exe_path: &Path, min_bytes: u64) -> Result<(), String> {
    verify_pe_binary(exe_path, min_bytes)
}

/// Finds the extracted directory containing `fluxdl.exe` (supporting both flat and single-folder zips).
#[must_use]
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
///
/// # Errors
///
/// Returns an error string if writing a temporary probe file in `target_dir` fails.
pub fn verify_dir_writable(target_dir: &Path) -> Result<(), String> {
    let probe = target_dir.join(format!(".fluxdl_update_probe_{}", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| {
        format!(
            "install folder is not writable ({}): {e}",
            target_dir.display()
        )
    })?;
    remove_file_best_effort(&probe);
    Ok(())
}

/// Removes any leftover `.bak` or `.new` file next to the running binary from a previous update.
pub fn cleanup_old_update_artifacts(exe_dir: &Path) {
    remove_file_best_effort(&exe_dir.join("fluxdl.exe.bak"));
    remove_file_best_effort(&exe_dir.join("fluxdl.exe.new"));
}

/// Staged release payload verified on disk and ready for binary replacement.
#[derive(Debug, Clone)]
pub(crate) struct StagedUpdate {
    pub source_dir: PathBuf,
    pub root_dir: PathBuf,
    pub version: String,
}

#[derive(Debug, Default)]
enum UpdateStage {
    #[default]
    Idle,
    Staged(StagedUpdate),
    Restarting,
}

/// Mutable update staging state owned by the background controller actor.
#[derive(Debug, Default)]
pub struct UpdateRuntime {
    latest: Option<ReleaseInfo>,
    stage: UpdateStage,
}

impl UpdateRuntime {
    pub(crate) fn is_restarting(&self) -> bool {
        matches!(self.stage, UpdateStage::Restarting)
    }

    pub(crate) fn latest_release(&self) -> Option<ReleaseInfo> {
        self.latest.clone()
    }

    pub(crate) fn ready_staged(&self) -> Option<StagedUpdate> {
        if let UpdateStage::Staged(staged) = &self.stage
            && staged.source_dir.join("fluxdl.exe").is_file()
        {
            Some(staged.clone())
        } else {
            None
        }
    }

    pub(crate) fn set_up_to_date(&mut self) {
        self.latest = None;
        self.clear_staged_if_mismatched(None);
    }

    pub(crate) fn set_latest(&mut self, release: ReleaseInfo) {
        self.clear_staged_if_mismatched(Some(&release.version));
        self.latest = Some(release);
    }

    pub(crate) fn set_staged(&mut self, staged: StagedUpdate) {
        self.stage = UpdateStage::Staged(staged);
    }

    pub(crate) fn mark_restarting(&mut self) {
        self.stage = UpdateStage::Restarting;
    }

    fn clear_staged_if_mismatched(&mut self, next_version: Option<&str>) {
        if let UpdateStage::Staged(ref staged) = self.stage
            && next_version != Some(staged.version.as_str())
        {
            remove_dir_best_effort(&staged.root_dir);
            self.stage = UpdateStage::Idle;
        }
    }
}

/// Fetches latest GitHub Release metadata via a standalone `Aria2Rpc` connection.
pub(crate) async fn fetch_latest_release_info(
    rpc: &mut Aria2Rpc,
    internal_gids: Option<&InternalGidSet>,
) -> Result<Option<ReleaseInfo>, String> {
    let temp_dir = std::env::temp_dir().join("fluxdl-update");
    fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;

    let meta_name = format!("latest_release_{}.json", std::process::id());
    let meta_path = temp_dir.join(&meta_name);
    let headers = vec![
        "Accept: application/vnd.github+json".to_string(),
        format!("User-Agent: FluxDL/{CURRENT_VERSION}"),
    ];

    let fetch_res = download_temp_via_aria2(
        rpc,
        &TempDownloadRequest {
            url: LATEST_RELEASE_API_URL,
            dest_dir: &temp_dir,
            out_name: &meta_name,
            headers: &headers,
            connections: 1,
            timeout_secs: 20,
            internal_gids,
        },
    )
    .await;

    let raw_json = match fetch_res {
        Ok(()) => fs::read_to_string(&meta_path).map_err(|e| e.to_string()),
        Err(err) => Err(err),
    };
    remove_file_best_effort(&meta_path);

    let json = raw_json?;
    parse_github_release(&json, CURRENT_VERSION)
}

/// Downloads, size/SHA-256 verifies, extracts, and validates a release into a staging folder.
pub(crate) async fn download_and_stage_release_standalone(
    rpc: &mut Aria2Rpc,
    release: &ReleaseInfo,
    internal_gids: Option<&InternalGidSet>,
) -> Result<StagedUpdate, String> {
    let version = release.version.clone();
    let staging_root = std::env::temp_dir()
        .join("fluxdl-update")
        .join(format!("v{version}_{}", std::process::id()));
    remove_dir_best_effort(&staging_root);
    fs::create_dir_all(&staging_root).map_err(|e| e.to_string())?;

    let asset_file_name = if release.is_zip {
        "release.zip"
    } else {
        "fluxdl.exe"
    };
    let asset_path = staging_root.join(asset_file_name);
    let headers = vec![format!("User-Agent: FluxDL/{CURRENT_VERSION}")];

    if let Err(detail) = download_temp_via_aria2(
        rpc,
        &TempDownloadRequest {
            url: &release.download_url,
            dest_dir: &staging_root,
            out_name: asset_file_name,
            headers: &headers,
            connections: 4,
            timeout_secs: 180,
            internal_gids,
        },
    )
    .await
    {
        remove_dir_best_effort(&staging_root);
        return Err(detail);
    }

    let expected_sha256 = resolve_expected_sha256(rpc, release, &staging_root, internal_gids).await;
    if let Err(detail) =
        verify_downloaded_asset(&asset_path, release.asset_size, expected_sha256.as_deref())
    {
        remove_dir_best_effort(&staging_root);
        return Err(detail);
    }

    let payload_dir = if release.is_zip {
        extract_staged_zip(&asset_path, &staging_root).await?
    } else {
        staging_root.clone()
    };

    if let Err(detail) = verify_pe_executable(&payload_dir.join("fluxdl.exe"), 512 * 1024) {
        remove_dir_best_effort(&staging_root);
        return Err(detail);
    }

    Ok(StagedUpdate {
        source_dir: payload_dir,
        root_dir: staging_root,
        version,
    })
}

async fn resolve_expected_sha256(
    rpc: &mut Aria2Rpc,
    release: &ReleaseInfo,
    staging_root: &Path,
    internal_gids: Option<&InternalGidSet>,
) -> Option<String> {
    if release.expected_sha256.is_some() {
        return release.expected_sha256.clone();
    }
    let checksum_url = release.checksum_url.as_deref()?;
    let sums_name = "SHA256SUMS.tmp";
    let sums_path = staging_root.join(sums_name);
    let headers = vec![format!("User-Agent: FluxDL/{CURRENT_VERSION}")];
    let ok = download_temp_via_aria2(
        rpc,
        &TempDownloadRequest {
            url: checksum_url,
            dest_dir: staging_root,
            out_name: sums_name,
            headers: &headers,
            connections: 1,
            timeout_secs: 15,
            internal_gids,
        },
    )
    .await
    .is_ok();
    let digest = if ok {
        fs::read_to_string(&sums_path)
            .ok()
            .and_then(|raw| parse_checksum_for_asset(&raw, &release.asset_name))
    } else {
        None
    };
    remove_file_best_effort(&sums_path);
    digest
}

async fn extract_staged_zip(asset_path: &Path, staging_root: &Path) -> Result<PathBuf, String> {
    let extract_dir = staging_root.join("extracted");
    let zip_owned = asset_path.to_path_buf();
    let extract_owned = extract_dir.clone();

    let extract_res =
        tokio::task::spawn_blocking(move || extract_zip_archive(&zip_owned, &extract_owned))
            .await
            .map_err(|e| format!("archive extraction task panicked: {e}"))
            .and_then(|res| res);

    if let Err(detail) = extract_res {
        remove_dir_best_effort(staging_root);
        return Err(detail);
    }
    remove_file_best_effort(asset_path);

    let Some(dir) = locate_extracted_payload_dir(&extract_dir) else {
        remove_dir_best_effort(staging_root);
        return Err("release archive does not contain fluxdl.exe".to_string());
    };
    Ok(dir)
}

/// Launches the Windows replacement script for a staged update and requests app restart.
pub(crate) fn launch_replacement(
    staged: &StagedUpdate,
    runtime: &mut UpdateRuntime,
    exe_dir: &Path,
    sink: &impl UiSink,
) {
    if let Err(detail) = verify_dir_writable(exe_dir) {
        emit_update_error(detail, sink);
        return;
    }
    if let Err(detail) = spawn_windows_replace_and_relaunch(
        &staged.source_dir,
        exe_dir,
        std::process::id(),
        &staged.root_dir,
    ) {
        emit_update_error(detail, sink);
        return;
    }

    runtime.mark_restarting();
    sink.emit(UiEvent::UpdateState(UpdateStatus::ReadyToRestart {
        version: staged.version.clone(),
    }));
    sink.emit(UiEvent::RestartForUpdate);
}

pub(crate) fn emit_check_failure(detail: String, manual: bool, sink: &impl UiSink) {
    crate::logging::warn(&format!("update check failed: {detail}"));
    if manual {
        emit_update_error(detail, sink);
    } else {
        sink.emit(UiEvent::UpdateState(UpdateStatus::Idle));
    }
}

pub(crate) fn emit_update_error(detail: String, sink: &impl UiSink) {
    crate::logging::error(&format!("update error: {detail}"));
    sink.emit(UiEvent::UpdateState(UpdateStatus::Failed {
        detail: detail.clone(),
    }));
    sink.emit(UiEvent::Notice(Notice::UpdateFailed { detail }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_payload_and_verify_pe_header_work_for_nested_and_flat_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("FluxDL-v0.1.4-win64");
        fs::create_dir_all(&nested).unwrap();
        let fake_exe = nested.join("fluxdl.exe");
        let mut content = vec![0u8; 256];
        content[0..2].copy_from_slice(b"MZ");
        content[60..64].copy_from_slice(&128u32.to_le_bytes());
        content[128..132].copy_from_slice(b"PE\0\0");
        fs::write(&fake_exe, content).unwrap();

        let found = locate_extracted_payload_dir(tmp.path()).unwrap();
        assert_eq!(found, nested);
        assert!(verify_pe_executable(&fake_exe, 64).is_ok());

        let bad_exe = tmp.path().join("bad.exe");
        fs::write(&bad_exe, b"NOT_A_PE_BINARY_FILE").unwrap();
        assert!(verify_pe_executable(&bad_exe, 4).is_err());
    }
}
