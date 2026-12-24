//! Windows ZIP extraction and detached PowerShell binary-swap updater script generation.

use std::fs;
use std::path::Path;

#[cfg(windows)]
use super::super::temp_fetch::remove_dir_best_effort;
use super::super::updater_verify::{
    validate_zip_archive_safety, verify_extracted_tree_has_no_symlinks,
};

/// Safely validates and extracts a `.zip` archive into `dest_dir` using absolute System32 tools.
///
/// # Errors
///
/// Returns an error string if the ZIP contains path traversal/symlinks, or extraction fails.
pub fn extract_zip_archive(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    validate_zip_archive_safety(zip_path)?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("failed to create extract dir: {e}"))?;

    #[cfg(windows)]
    {
        extract_zip_windows(zip_path, dest_dir)?;
        verify_extracted_tree_has_no_symlinks(dest_dir)?;
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = (zip_path, verify_extracted_tree_has_no_symlinks);
        Err("self-update extraction is only implemented on Windows".to_string())
    }
}

#[cfg(windows)]
fn extract_zip_windows(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let tar_exe = crate::platform::system32_path("tar.exe");
    let tar_ok = Command::new(&tar_exe)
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

    // Wipe any partial output from a failed `tar.exe` run before falling back to PowerShell.
    remove_dir_best_effort(dest_dir);
    fs::create_dir_all(dest_dir).map_err(|e| format!("failed to recreate extract dir: {e}"))?;

    let ps_exe = crate::platform::system32_path(r"WindowsPowerShell\v1.0\powershell.exe");
    let zip_escaped = ps_single_quote(&zip_path.to_string_lossy());
    let dest_escaped = ps_single_quote(&dest_dir.to_string_lossy());
    let script =
        format!("Expand-Archive -LiteralPath {zip_escaped} -DestinationPath {dest_escaped} -Force");
    let status = Command::new(&ps_exe)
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

const WINDOWS_UPDATER_SCRIPT_BODY: &str = r"
for ($i = 0; $i -lt 60; $i++) {
    if (-not (Get-Process -Id $OldPid -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 250
}
Start-Sleep -Milliseconds 300

$TargetExe = Join-Path $TargetDir 'fluxdl.exe'
$BackupExe = Join-Path $TargetDir 'fluxdl.exe.bak'
$TempExe = Join-Path $TargetDir 'fluxdl.exe.new'
$NewExe = Join-Path $SourceDir 'fluxdl.exe'
$ExpectedLen = (Get-Item -LiteralPath $NewExe).Length

$swapped = $false
$backupCreated = $false
for ($attempt = 0; $attempt -lt 15; $attempt++) {
    try {
        if (Test-Path -LiteralPath $TempExe) {
            Remove-Item -LiteralPath $TempExe -Force -ErrorAction SilentlyContinue
        }
        Copy-Item -LiteralPath $NewExe -Destination $TempExe -Force
        if ((Get-Item -LiteralPath $TempExe).Length -ne $ExpectedLen) {
            throw 'Staged binary size mismatch'
        }
        if ((-not $backupCreated) -and (Test-Path -LiteralPath $TargetExe)) {
            if (Test-Path -LiteralPath $BackupExe) {
                Remove-Item -LiteralPath $BackupExe -Force -ErrorAction SilentlyContinue
            }
            Move-Item -LiteralPath $TargetExe -Destination $BackupExe -Force
            $backupCreated = $true
        } elseif (Test-Path -LiteralPath $TargetExe) {
            Remove-Item -LiteralPath $TargetExe -Force
        }
        Move-Item -LiteralPath $TempExe -Destination $TargetExe -Force
        $swapped = $true
        break
    } catch {
        if (Test-Path -LiteralPath $TempExe) {
            Remove-Item -LiteralPath $TempExe -Force -ErrorAction SilentlyContinue
        }
        if ($backupCreated -and (Test-Path -LiteralPath $BackupExe)) {
            if (Test-Path -LiteralPath $TargetExe) {
                Remove-Item -LiteralPath $TargetExe -Force -ErrorAction SilentlyContinue
            }
            Move-Item -LiteralPath $BackupExe -Destination $TargetExe -Force -ErrorAction SilentlyContinue
            $backupCreated = $false
        }
        Start-Sleep -Milliseconds 400
    }
}

$allBundledOk = $true
if ($swapped) {
    $AllowedNames = @('aria2c.exe', 'README.txt', 'LICENSE', 'LICENSE.txt', 'licenses')
    Get-ChildItem -LiteralPath $SourceDir -Force | Where-Object {
        ($_.Name -ine 'fluxdl.exe') -and ($AllowedNames -contains $_.Name)
    } | ForEach-Object {
        $destTarget = if ($_.PSIsContainer) { $TargetDir } else { Join-Path $TargetDir $_.Name }
        $copied = $false
        for ($retry = 0; $retry -lt 8; $retry++) {
            try {
                Copy-Item -LiteralPath $_.FullName -Destination $destTarget -Recurse -Force
                $copied = $true
                break
            } catch {
                Start-Sleep -Milliseconds 300
            }
        }
        if (-not $copied) { $allBundledOk = $false }
    }
    if ($allBundledOk -and (Test-Path -LiteralPath $BackupExe)) {
        Remove-Item -LiteralPath $BackupExe -Force -ErrorAction SilentlyContinue
    }
}

$oldRunning = [bool](Get-Process -Id $OldPid -ErrorAction SilentlyContinue)
if (($swapped -or (-not $oldRunning)) -and (Test-Path -LiteralPath $TargetExe)) {
    Start-Process -FilePath $TargetExe -WorkingDirectory $TargetDir
}

Start-Sleep -Milliseconds 500
Remove-Item -LiteralPath $StagingRoot -Recurse -Force -ErrorAction SilentlyContinue
";

/// Renders the detached PowerShell script that waits for `current_pid` to exit,
/// atomically swaps `fluxdl.exe` via `.new` staging (preserving `.bak` until verified),
/// updates only allowlisted bundled files (never touching `data/`), relaunches, and cleans up.
#[must_use]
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
        "$ErrorActionPreference = 'Stop'\n\
         $OldPid = {current_pid}\n\
         $SourceDir = {src}\n\
         $TargetDir = {dst}\n\
         $StagingRoot = {stage}\n\
         {WINDOWS_UPDATER_SCRIPT_BODY}"
    )
}

/// Writes and spawns the detached Windows self-update script without showing a console window.
///
/// # Errors
///
/// Returns an error string if writing or spawning the updater script fails.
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
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, DETACHED_PROCESS};

        let script_path = staging_root.join(format!("apply_update_{current_pid}.ps1"));
        let script_body =
            render_windows_updater_script(source_dir, target_dir, current_pid, staging_root);

        // Write UTF-8 with BOM so Windows PowerShell 5.1 always decodes Unicode/CJK paths accurately.
        let mut bytes = Vec::with_capacity(3 + script_body.len());
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        bytes.extend_from_slice(script_body.as_bytes());
        fs::write(&script_path, bytes)
            .map_err(|e| format!("failed to write updater script: {e}"))?;

        let ps_exe = crate::platform::system32_path(r"WindowsPowerShell\v1.0\powershell.exe");
        Command::new(&ps_exe)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_script_uses_staged_swap_and_allowlisted_bundled_copy() {
        let script = render_windows_updater_script(
            Path::new(r"C:\Temp\stage\FluxDL-v0.1.4-win64"),
            Path::new(r"D:\User's Apps\FluxDL"),
            4321,
            Path::new(r"C:\Temp\stage"),
        );
        assert!(script.contains("$OldPid = 4321"));
        assert!(script.contains("$TargetDir = 'D:\\User''s Apps\\FluxDL'"));
        assert!(script.contains("fluxdl.exe.new"));
        assert!(script.contains("$AllowedNames"));
        assert!(script.contains("$backupCreated"));
        assert!(script.contains("Start-Process -FilePath $TargetExe"));
    }
}
