[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Aria2Path = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    if ([string]::IsNullOrWhiteSpace($Version)) {
        $cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw -Encoding UTF8
        if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
            $Version = $Matches[1]
        } else {
            throw "Unable to detect package version from Cargo.toml"
        }
    }

    if (-not $SkipBuild) {
        Write-Host "==> Building FluxDL v$Version (release)..." -ForegroundColor Cyan
        cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    }

    $FluxExe = Join-Path $RepoRoot "target\release\fluxdl.exe"
    if (-not (Test-Path -LiteralPath $FluxExe)) {
        throw "Built binary not found at $FluxExe"
    }

    if ([string]::IsNullOrWhiteSpace($Aria2Path)) {
        $candidates = @(
            (Join-Path $RepoRoot "assets\aria2\aria2c.exe"),
            (Join-Path $RepoRoot "aria2c.exe")
        )
        foreach ($cand in $candidates) {
            if (Test-Path -LiteralPath $cand) {
                $Aria2Path = $cand
                break
            }
        }
        if ([string]::IsNullOrWhiteSpace($Aria2Path)) {
            $cmd = Get-Command aria2c.exe -ErrorAction SilentlyContinue
            if ($cmd) {
                $Aria2Path = $cmd.Source
                # Resolve Scoop shim if present.
                $shimFile = [System.IO.Path]::ChangeExtension($Aria2Path, ".shim")
                if (Test-Path -LiteralPath $shimFile) {
                    $shimLine = Get-Content -LiteralPath $shimFile | Where-Object { $_ -match '^path\s*=\s*(.+)$' } | Select-Object -First 1
                    if ($shimLine -and ($shimLine -match '^path\s*=\s*"?([^"]+)"?$')) {
                        $resolved = $Matches[1].Trim()
                        if (Test-Path -LiteralPath $resolved) {
                            $Aria2Path = $resolved
                        }
                    }
                }
            }
        }
    }

    if ([string]::IsNullOrWhiteSpace($Aria2Path) -or (-not (Test-Path -LiteralPath $Aria2Path))) {
        throw "aria2c.exe not found. Pass -Aria2Path <path> or install aria2c in PATH."
    }

    $DistDir = Join-Path $RepoRoot "dist"
    $PackageName = "FluxDL-v$Version-win64"
    $StageDir = Join-Path $DistDir $PackageName
    $ZipPath = Join-Path $DistDir "$PackageName.zip"
    $SumsPath = Join-Path $DistDir "SHA256SUMS"

    New-Item -ItemType Directory -Path $DistDir -Force | Out-Null
    if (Test-Path -LiteralPath $StageDir) {
        Remove-Item -LiteralPath $StageDir -Recurse -Force
    }
    if (Test-Path -LiteralPath $ZipPath) {
        Remove-Item -LiteralPath $ZipPath -Force
    }
    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null

    Copy-Item -LiteralPath $FluxExe -Destination (Join-Path $StageDir "fluxdl.exe") -Force
    Copy-Item -LiteralPath $Aria2Path -Destination (Join-Path $StageDir "aria2c.exe") -Force

    $LicenseFile = Join-Path $RepoRoot "LICENSE"
    if (Test-Path -LiteralPath $LicenseFile) {
        Copy-Item -LiteralPath $LicenseFile -Destination (Join-Path $StageDir "LICENSE") -Force
    }

    # Include aria2 license notices if bundled under assets/aria2/licenses or prior dist stage.
    $Aria2LicensesDir = Join-Path (Split-Path -Parent $Aria2Path) "licenses"
    if (-not (Test-Path -LiteralPath $Aria2LicensesDir)) {
        $fallbackLicenses = Get-ChildItem -Path $DistDir -Directory -Filter "FluxDL-v*-win64" -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName "licenses" } |
            Where-Object { Test-Path -LiteralPath $_ } |
            Select-Object -First 1
        if ($fallbackLicenses) {
            $Aria2LicensesDir = $fallbackLicenses
        }
    }
    if (Test-Path -LiteralPath $Aria2LicensesDir) {
        Copy-Item -LiteralPath $Aria2LicensesDir -Destination (Join-Path $StageDir "licenses") -Recurse -Force
    }

    $ReadmeTxt = @"
FluxDL v$Version (Windows x64)
==============================

Quick Start:
1. Extract this archive to any folder.
2. Double-click fluxdl.exe to launch.

Portable Mode:
Create an empty file named "portable" or "portable.txt" (or a "portable" folder)
next to fluxdl.exe to store aria2.conf, aria2.session, and ui.ini under .\data\.

License:
- FluxDL is licensed under GNU GPL v3.0 (see LICENSE).
- Bundled aria2c.exe is licensed under GNU GPL v2.0+ with OpenSSL exception.
"@
    Set-Content -LiteralPath (Join-Path $StageDir "README.txt") -Value $ReadmeTxt -Encoding UTF8

    Write-Host "==> Compressing $ZipPath..." -ForegroundColor Cyan
    Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal -Force

    $Hash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $SumLine = "$Hash  $PackageName.zip"
    Set-Content -LiteralPath $SumsPath -Value $SumLine -Encoding Ascii

    Write-Host "==> Package created: $ZipPath" -ForegroundColor Green
    Write-Host "==> SHA256SUMS:      $SumLine" -ForegroundColor Green
} finally {
    Pop-Location
}
