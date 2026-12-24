//! Cryptographic SHA-256 verification, PE signature checks, and ZIP Slip / symlink inspection
//! for the self-updater without adding external crate dependencies.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            for b in word.to_be_bytes() {
                out.push(char::from(HEX_DIGITS[usize::from(b >> 4)]));
                out.push(char::from(HEX_DIGITS[usize::from(b & 0x0f)]));
            }
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut sched = [0u32; 64];
        for (i, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            sched[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = sched[i - 15].rotate_right(7)
                ^ sched[i - 15].rotate_right(18)
                ^ (sched[i - 15] >> 3);
            let s1 = sched[i - 2].rotate_right(17)
                ^ sched[i - 2].rotate_right(19)
                ^ (sched[i - 2] >> 10);
            sched[i] = sched[i - 16]
                .wrapping_add(s0)
                .wrapping_add(sched[i - 7])
                .wrapping_add(s1);
        }

        let [
            mut v0,
            mut v1,
            mut v2,
            mut v3,
            mut v4,
            mut v5,
            mut v6,
            mut v7,
        ] = self.state;
        for i in 0..64 {
            let s1 = v4.rotate_right(6) ^ v4.rotate_right(11) ^ v4.rotate_right(25);
            let ch = (v4 & v5) ^ ((!v4) & v6);
            let t1 = v7
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(sched[i]);
            let s0 = v0.rotate_right(2) ^ v0.rotate_right(13) ^ v0.rotate_right(22);
            let maj = (v0 & v1) ^ (v0 & v2) ^ (v1 & v2);
            let t2 = s0.wrapping_add(maj);

            v7 = v6;
            v6 = v5;
            v5 = v4;
            v4 = v3.wrapping_add(t1);
            v3 = v2;
            v2 = v1;
            v1 = v0;
            v0 = t1.wrapping_add(t2);
        }

        for (slot, delta) in self.state.iter_mut().zip([v0, v1, v2, v3, v4, v5, v6, v7]) {
            *slot = slot.wrapping_add(delta);
        }
    }
}

/// Computes the lowercase 64-hex SHA-256 digest of a file on disk.
pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

/// Normalizes a 64-character hex SHA-256 string (with optional `"sha256:"` prefix).
pub(crate) fn normalize_sha256(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parses a `SHA256SUMS` or `<asset>.sha256` file and extracts the digest for `asset_name`.
pub(crate) fn parse_checksum_for_asset(content: &str, asset_name: &str) -> Option<String> {
    for raw_line in content.lines() {
        let line = raw_line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        let Some(digest) = normalize_sha256(first) else {
            continue;
        };
        match parts.next() {
            // Single-hash `<asset>.sha256` file without filename.
            None => return Some(digest),
            Some(file_field) => {
                let cleaned = file_field.trim_start_matches('*').trim_start_matches("./");
                let base = cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned);
                if base.eq_ignore_ascii_case(asset_name) {
                    return Some(digest);
                }
            }
        }
    }
    None
}

/// Validates a downloaded file's exact size (when expected > 0) and optional SHA-256 digest.
pub(crate) fn verify_downloaded_asset(
    path: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot stat downloaded asset: {e}"))?;
    if !meta.is_file() {
        return Err("downloaded update asset is not a regular file".to_string());
    }
    if expected_size > 0 && meta.len() != expected_size {
        return Err(format!(
            "downloaded update size mismatch: expected {expected_size} bytes, got {}",
            meta.len()
        ));
    }
    if let Some(expected) = expected_sha256 {
        let normalized = normalize_sha256(expected)
            .ok_or_else(|| "invalid expected SHA-256 digest".to_string())?;
        let actual = sha256_file(path).map_err(|e| format!("failed to hash update asset: {e}"))?;
        if actual != normalized {
            return Err(format!(
                "update SHA-256 verification failed (expected {normalized}, got {actual})"
            ));
        }
    }
    Ok(())
}

/// Checks whether `exe_path` is a valid Windows PE binary (`MZ` DOS header + optional `PE\0\0` NT header).
pub(crate) fn verify_pe_binary(exe_path: &Path, min_bytes: u64) -> Result<(), String> {
    let meta = fs::metadata(exe_path).map_err(|e| format!("cannot stat downloaded binary: {e}"))?;
    if !meta.is_file() || meta.len() < min_bytes {
        return Err("downloaded fluxdl.exe is incomplete or corrupted".to_string());
    }
    let mut file =
        File::open(exe_path).map_err(|e| format!("cannot read downloaded binary: {e}"))?;
    let mut dos = [0u8; 64];
    file.read_exact(&mut dos)
        .map_err(|e| format!("failed to read DOS header: {e}"))?;
    if &dos[..2] != b"MZ" {
        return Err("downloaded file is not a valid Windows executable".to_string());
    }
    let pe_offset = u64::from(u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]));
    if pe_offset >= 64 && pe_offset.saturating_add(4) <= meta.len() {
        file.seek(SeekFrom::Start(pe_offset))
            .map_err(|e| format!("failed to seek to PE header: {e}"))?;
        let mut pe_sig = [0u8; 4];
        file.read_exact(&mut pe_sig)
            .map_err(|e| format!("failed to read PE signature: {e}"))?;
        if &pe_sig != b"PE\0\0" {
            return Err("downloaded file has invalid PE header signature".to_string());
        }
    } else if meta.len() >= 512 * 1024 {
        return Err("downloaded executable has invalid PE header offset".to_string());
    }
    Ok(())
}

/// Inspects a `.zip` file's Central Directory to reject ZIP Slip traversal, rooted paths, and symlinks
/// before passing the archive to `tar.exe` or PowerShell `Expand-Archive`.
pub(crate) fn validate_zip_archive_safety(zip_path: &Path) -> Result<(), String> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const MAX_EOCD_SEARCH: u64 = 65_557;
    const MAX_ENTRIES: usize = 2048;

    let mut file = File::open(zip_path).map_err(|e| format!("cannot open zip archive: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("cannot stat zip archive: {e}"))?
        .len();
    if file_len < 22 {
        return Err("zip archive is truncated".to_string());
    }

    let tail_len = usize::try_from(file_len.min(MAX_EOCD_SEARCH)).unwrap_or(65_557);
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| format!("zip seek failed: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("zip read failed: {e}"))?;

    let eocd_pos = (0..=tail_len.saturating_sub(22))
        .rev()
        .find(|&i| tail[i..i + 4] == EOCD_SIG)
        .ok_or_else(|| "zip archive missing central directory record".to_string())?;

    let total_entries = usize::from(u16::from_le_bytes([
        tail[eocd_pos + 10],
        tail[eocd_pos + 11],
    ]));
    let cd_size = u64::from(u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]));
    let cd_offset = u64::from(u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]));

    if total_entries == 0 || total_entries > MAX_ENTRIES {
        return Err(format!(
            "zip archive entry count out of range: {total_entries}"
        ));
    }
    if cd_offset.saturating_add(cd_size) > file_len || cd_size > 8 * 1024 * 1024 {
        return Err("zip central directory bounds are invalid".to_string());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("zip central directory seek failed: {e}"))?;
    let cd_len = usize::try_from(cd_size).map_err(|_| "zip central directory too large")?;
    let mut cd = vec![0u8; cd_len];
    file.read_exact(&mut cd)
        .map_err(|e| format!("zip central directory read failed: {e}"))?;

    validate_central_directory_entries(&cd, total_entries)
}

fn validate_central_directory_entries(cd: &[u8], total_entries: usize) -> Result<(), String> {
    const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];

    let mut pos = 0usize;
    for _ in 0..total_entries {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != CD_SIG {
            return Err("corrupt zip central directory header".to_string());
        }
        let name_len = usize::from(u16::from_le_bytes([cd[pos + 28], cd[pos + 29]]));
        let extra_len = usize::from(u16::from_le_bytes([cd[pos + 30], cd[pos + 31]]));
        let comment_len = usize::from(u16::from_le_bytes([cd[pos + 32], cd[pos + 33]]));
        let ext_attr = u32::from_le_bytes([cd[pos + 38], cd[pos + 39], cd[pos + 40], cd[pos + 41]]);

        let name_end = pos + 46 + name_len;
        if name_end + extra_len + comment_len > cd.len() {
            return Err("truncated zip central directory entry".to_string());
        }
        let name = std::str::from_utf8(&cd[pos + 46..name_end])
            .map_err(|_| "zip entry name is not valid UTF-8".to_string())?;
        validate_zip_entry_name(name)?;

        let unix_mode = (ext_attr >> 16) & 0o170_000;
        if unix_mode == 0o120_000 {
            return Err(format!("zip archive contains disallowed symlink: {name}"));
        }

        pos = name_end + extra_len + comment_len;
    }

    Ok(())
}

fn validate_zip_entry_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.starts_with(['/', '\\'])
        || name.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return Err(format!("disallowed zip entry path: {name}"));
    }
    for segment in name.split(['/', '\\']) {
        if segment == ".." || segment.contains(':') {
            return Err(format!("zip path traversal rejected: {name}"));
        }
    }
    Ok(())
}

/// Recursively checks an extracted directory tree to guarantee no symlinks/reparse points were created.
pub(crate) fn verify_extracted_tree_has_no_symlinks(root: &Path) -> Result<(), String> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|e| format!("failed to inspect extracted dir {}: {e}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("failed to read extracted entry: {e}"))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("failed to stat extracted entry {}: {e}", path.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "extracted archive contains disallowed symlink: {}",
                    path.display()
                ));
            }
            if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_nist_vectors() {
        let mut empty = Sha256::new();
        empty.update(b"");
        assert_eq!(
            empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(
            abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parse_checksum_for_asset_supports_sums_and_single_hash() {
        let digest = "a".repeat(64);
        let sums = format!("# comment\n{digest}  FluxDL-v0.1.5-win64.zip\n");
        assert_eq!(
            parse_checksum_for_asset(&sums, "FluxDL-v0.1.5-win64.zip").as_deref(),
            Some(digest.as_str())
        );
        assert_eq!(
            parse_checksum_for_asset(&format!("{digest}\n"), "FluxDL-v0.1.5-win64.zip").as_deref(),
            Some(digest.as_str())
        );
    }

    #[test]
    fn zip_entry_validation_rejects_traversal_and_drive_prefixes() {
        assert!(validate_zip_entry_name("FluxDL-v0.1.5-win64/fluxdl.exe").is_ok());
        assert!(validate_zip_entry_name("../evil.exe").is_err());
        assert!(validate_zip_entry_name(r"foo\..\evil.exe").is_err());
        assert!(validate_zip_entry_name("/etc/passwd").is_err());
        assert!(validate_zip_entry_name(r"C:\Windows\evil.dll").is_err());
    }

    #[test]
    fn validate_zip_archive_safety_rejects_zip_slip_central_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("slip.zip");
        // Build a minimal ZIP with one Central Directory entry named `../evil.exe`.
        let name = b"../evil.exe";
        let mut cd = Vec::new();
        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
        cd.resize(46, 0);
        cd[28..30].copy_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
        cd.extend_from_slice(name);

        let mut eocd = vec![0u8; 22];
        eocd[0..4].copy_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        eocd[8..10].copy_from_slice(&1u16.to_le_bytes());
        eocd[10..12].copy_from_slice(&1u16.to_le_bytes());
        eocd[12..16].copy_from_slice(&u32::try_from(cd.len()).unwrap().to_le_bytes());
        eocd[16..20].copy_from_slice(&0u32.to_le_bytes());

        let mut blob = cd;
        blob.extend_from_slice(&eocd);
        fs::write(&zip_path, blob).unwrap();

        let err = validate_zip_archive_safety(&zip_path).unwrap_err();
        assert!(err.contains("traversal"));
    }
}
