//! GitHub Releases JSON parsing, semantic versioning, and trusted Windows asset selection.

use std::cmp::Ordering;
use std::path::Path;

use serde::Deserialize;

use super::super::updater_verify::normalize_sha256;

/// Target GitHub repository (`owner/name`) for `FluxDL` releases.
pub const GITHUB_REPO: &str = "D9521/FluxDL";
/// Compile-time crate version (matches `Cargo.toml`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// GitHub REST endpoint returning the latest published release.
pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/D9521/FluxDL/releases/latest";

/// Parsed `major.minor.patch` semantic version with pre-release awareness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub is_prerelease: bool,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch, !self.is_prerelease).cmp(&(
            other.major,
            other.minor,
            other.patch,
            !other.is_prerelease,
        ))
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl SemVer {
    /// Parses tags such as `"v0.1.4"`, `"0.2.0"`, or `"v1.0.0-beta.1"`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
        let without_build = without_v.split('+').next()?;
        let (core, is_prerelease) = match without_build.split_once('-') {
            Some((prefix, pre)) if !pre.is_empty() => (prefix, true),
            Some(_) => return None,
            None => (without_build, false),
        };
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
            is_prerelease,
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
    pub expected_sha256: Option<String>,
    pub checksum_url: Option<String>,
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
    #[serde(default)]
    digest: Option<String>,
}

/// Parses GitHub `/releases/latest` JSON and returns `Some(ReleaseInfo)` if a newer compatible
/// Windows release asset is available relative to `current_version`.
///
/// # Errors
///
/// Returns an error string if the JSON is malformed, versions are invalid, no compatible
/// Windows asset exists, or the asset URL is not hosted on GitHub.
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

    let expected_sha256 = asset.digest.as_deref().and_then(normalize_sha256);
    let checksum_url = select_checksum_asset(&release.assets, &asset.name)
        .filter(|a| is_trusted_github_asset_url(&a.browser_download_url))
        .map(|a| a.browser_download_url.clone());

    let normalized_version = format!("{}.{}.{}", remote.major, remote.minor, remote.patch);
    let is_zip = has_ascii_ext(&asset.name, "zip");

    Ok(Some(ReleaseInfo {
        version: normalized_version,
        tag_name: release.tag_name,
        html_url: release.html_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        is_zip,
        expected_sha256,
        checksum_url,
    }))
}

fn has_ascii_ext(name: &str, ext: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn select_windows_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    if let Some(a) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        has_ascii_ext(&a.name, "zip") && (lower.contains("win64") || lower.contains("windows"))
    }) {
        return Some(a);
    }
    if let Some(a) = assets
        .iter()
        .find(|a| has_ascii_ext(&a.name, "zip") && a.name.to_ascii_lowercase().contains("fluxdl"))
    {
        return Some(a);
    }
    assets
        .iter()
        .find(|a| has_ascii_ext(&a.name, "exe") && a.name.to_ascii_lowercase().contains("fluxdl"))
}

fn select_checksum_asset<'a>(assets: &'a [GhAsset], asset_name: &str) -> Option<&'a GhAsset> {
    let specific = format!("{asset_name}.sha256");
    assets.iter().find(|a| {
        a.name.eq_ignore_ascii_case(&specific)
            || a.name.eq_ignore_ascii_case("SHA256SUMS")
            || a.name.eq_ignore_ascii_case("SHA256SUMS.txt")
    })
}

fn is_trusted_github_asset_url(url: &str) -> bool {
    const TRUSTED_PREFIXES: [&str; 3] = [
        "https://github.com/d9521/fluxdl/",
        "https://objects.githubusercontent.com/",
        "https://release-assets.githubusercontent.com/",
    ];
    TRUSTED_PREFIXES.iter().any(|prefix| {
        url.as_bytes()
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parses_and_orders_versions_correctly() {
        let v013 = SemVer::parse("v0.1.3").unwrap();
        let v014 = SemVer::parse("0.1.4").unwrap();
        let v020 = SemVer::parse("v0.2.0").unwrap();
        let v100_rc = SemVer::parse("v1.0.0-rc.1").unwrap();
        let v100 = SemVer::parse("v1.0.0").unwrap();
        assert!(v013 < v014);
        assert!(v014 < v020);
        assert!(v020 < v100_rc);
        assert!(v100_rc < v100);
        assert_eq!(SemVer::parse("vvv1.0.0"), None);
        assert_eq!(SemVer::parse("not-a-version"), None);
    }

    #[test]
    fn parse_github_release_detects_digest_checksum_and_ignores_same_or_older() {
        let digest = "b".repeat(64);
        let json = format!(
            r#"{{
            "tag_name": "v0.1.4",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/D9521/FluxDL/releases/tag/v0.1.4",
            "assets": [
                {{
                    "name": "FluxDL-v0.1.4-win64.zip",
                    "browser_download_url": "https://github.com/D9521/FluxDL/releases/download/v0.1.4/FluxDL-v0.1.4-win64.zip",
                    "size": 9500000,
                    "digest": "sha256:{digest}"
                }},
                {{
                    "name": "SHA256SUMS",
                    "browser_download_url": "https://github.com/D9521/FluxDL/releases/download/v0.1.4/SHA256SUMS",
                    "size": 128
                }}
            ]
        }}"#
        );

        let info = parse_github_release(&json, "0.1.3").unwrap().unwrap();
        assert_eq!(info.version, "0.1.4");
        assert_eq!(info.asset_name, "FluxDL-v0.1.4-win64.zip");
        assert_eq!(info.expected_sha256.as_deref(), Some(digest.as_str()));
        assert!(info.checksum_url.is_some());
        assert!(info.is_zip);

        assert_eq!(parse_github_release(&json, "0.1.4").unwrap(), None);
        assert_eq!(parse_github_release(&json, "0.2.0").unwrap(), None);
        assert!(parse_github_release(&json, "0.1.4-rc.1").unwrap().is_some());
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
}
