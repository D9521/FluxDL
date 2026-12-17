//! Single-instance guard using a Windows named mutex, `WM_COPYDATA` forwarding, and wake-up broadcast.

use std::path::PathBuf;

pub const WAKE_MESSAGE_NAME: &str = "FluxDL_WakeUp_Existing_Instance_v1";
pub const TRAY_WINDOW_CLASS: &str = "FluxDL_TrayWindow_Class";
pub const COPYDATA_MAGIC: usize = 0x464C_5558; // "FLUX"
pub const MAX_COPYDATA_BYTES: usize = 64 * 1024;

/// Download targets passed via command line or Explorer file association / drag-and-drop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchPayload {
    pub urls: Vec<String>,
    pub torrent_path: Option<PathBuf>,
}

impl LaunchPayload {
    pub fn is_empty(&self) -> bool {
        self.urls.is_empty() && self.torrent_path.is_none()
    }

    pub fn urls_text(&self) -> Option<String> {
        if self.urls.is_empty() {
            None
        } else {
            Some(self.urls.join("\n"))
        }
    }

    /// Serializes the payload into a compact UTF-8 line format for `WM_COPYDATA`.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = String::new();
        for url in &self.urls {
            if !url.chars().any(char::is_control) {
                out.push_str("U:");
                out.push_str(url);
                out.push('\n');
            }
        }
        if let Some(ref path) = self.torrent_path {
            let s = path.to_string_lossy();
            if !s.chars().any(char::is_control) {
                out.push_str("T:");
                out.push_str(&s);
                out.push('\n');
            }
        }
        out.into_bytes()
    }

    /// Decodes a `WM_COPYDATA` UTF-8 payload, validating size limits and content.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > MAX_COPYDATA_BYTES {
            return None;
        }
        let text = std::str::from_utf8(bytes).ok()?;
        let mut payload = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if let Some(url) = line.strip_prefix("U:") {
                let u = url.trim();
                if is_supported_uri(u) && !payload.urls.iter().any(|existing| existing == u) {
                    payload.urls.push(u.to_string());
                }
            } else if let Some(path) = line.strip_prefix("T:") {
                let p = path.trim();
                if is_torrent_path(p) && !p.chars().any(char::is_control) {
                    payload.torrent_path = Some(PathBuf::from(p));
                }
            }
        }
        if payload.is_empty() {
            None
        } else {
            Some(payload)
        }
    }
}

/// Parsed command-line options and launch targets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub allow_multiple: bool,
    pub start_minimized: bool,
    pub payload: LaunchPayload,
}

/// Parses command-line arguments (excluding `argv[0]`) for flags, URIs, and `.torrent` files.
pub fn parse_cli_args<I, S>(args: I) -> CliArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = CliArgs::default();
    for raw in args {
        let arg = raw.as_ref().trim().trim_matches('"');
        if arg.is_empty() {
            continue;
        }
        if arg == "--allow-multiple" {
            parsed.allow_multiple = true;
            continue;
        }
        if arg == "--minimized" {
            parsed.start_minimized = true;
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        if is_supported_uri(arg) {
            if !parsed.payload.urls.iter().any(|u| u == arg) {
                parsed.payload.urls.push(arg.to_string());
            }
        } else if is_torrent_path(arg) && !arg.chars().any(char::is_control) {
            parsed.payload.torrent_path = Some(PathBuf::from(arg));
        }
    }
    parsed
}

fn is_supported_uri(s: &str) -> bool {
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("http://") && s.len() > 7)
        || (lower.starts_with("https://") && s.len() > 8)
        || (lower.starts_with("ftp://") && s.len() > 6)
        || (lower.starts_with("magnet:?") && s.len() > 10)
}

fn is_torrent_path(s: &str) -> bool {
    s.len() > 8 && s.to_ascii_lowercase().ends_with(".torrent")
}

/// Holds the process-lifetime single-instance mutex.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is owned by this guard.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

/// Attempts to acquire the single-instance lock.
///
/// Returns `Some(guard)` if this is the primary instance, or `None` after forwarding
/// any launch payload via `WM_COPYDATA` (or broadcasting wake-up) to the existing instance.
pub fn acquire_or_wake_existing(payload: &LaunchPayload) -> Option<SingleInstanceGuard> {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use std::ptr;

        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, LPARAM,
        };
        use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
        use windows_sys::Win32::System::Threading::CreateMutexW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            FindWindowW, HWND_BROADCAST, PostMessageW, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
            SendMessageTimeoutW, WM_COPYDATA,
        };

        let mutex_name: Vec<u16> = "Local\\FluxDL_SingleInstance_Mutex_v1\0"
            .encode_utf16()
            .collect();
        // SAFETY: Valid NUL-terminated UTF-16 mutex name.
        let handle = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
        if handle.is_null() {
            // Do not block startup if mutex creation fails unexpectedly.
            return Some(SingleInstanceGuard {
                handle: ptr::null_mut(),
            });
        }

        // SAFETY: Immediately inspects the Win32 error set by CreateMutexW.
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);

                let mut delivered = false;
                if !payload.is_empty() {
                    let class_wide: Vec<u16> = TRAY_WINDOW_CLASS
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let target = FindWindowW(class_wide.as_ptr(), ptr::null());
                    if !target.is_null() {
                        let encoded = payload.encode();
                        if !encoded.is_empty() && encoded.len() <= MAX_COPYDATA_BYTES {
                            let cds = COPYDATASTRUCT {
                                dwData: COPYDATA_MAGIC,
                                cbData: encoded.len() as u32,
                                lpData: encoded.as_ptr() as *mut c_void,
                            };
                            let mut result: usize = 0;
                            let sent = SendMessageTimeoutW(
                                target,
                                WM_COPYDATA,
                                0,
                                (&raw const cds) as LPARAM,
                                SMTO_ABORTIFHUNG,
                                2000,
                                &raw mut result,
                            );
                            delivered = sent != 0;
                        }
                    }
                }

                if !delivered {
                    let msg_name: Vec<u16> = WAKE_MESSAGE_NAME
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let wake_msg = RegisterWindowMessageW(msg_name.as_ptr());
                    if wake_msg != 0 {
                        PostMessageW(HWND_BROADCAST, wake_msg, 0, 0);
                    }
                }
            }
            return None;
        }

        Some(SingleInstanceGuard { handle })
    }

    #[cfg(not(windows))]
    {
        let _ = payload;
        Some(SingleInstanceGuard {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cli_args_extracts_flags_urls_and_torrent() {
        let parsed = parse_cli_args([
            "--minimized",
            "https://example.com/a.iso",
            "magnet:?xt=urn:btih:0123456789abcdef",
            "https://example.com/a.iso",
            r#""D:\Downloads\ubuntu.torrent""#,
            "--unknown-flag",
            "plain-text-ignored",
        ]);
        assert!(parsed.start_minimized);
        assert!(!parsed.allow_multiple);
        assert_eq!(
            parsed.payload.urls,
            vec![
                "https://example.com/a.iso",
                "magnet:?xt=urn:btih:0123456789abcdef"
            ]
        );
        assert_eq!(
            parsed.payload.torrent_path,
            Some(PathBuf::from(r"D:\Downloads\ubuntu.torrent"))
        );
    }

    #[test]
    fn launch_payload_encode_decode_round_trip_and_rejects_invalid() {
        let original = LaunchPayload {
            urls: vec![
                "https://example.com/file.zip".into(),
                "ftp://mirror.example.org/pub/app.tar.gz".into(),
            ],
            torrent_path: Some(PathBuf::from(r"C:\Temp\my torrent.torrent")),
        };
        let encoded = original.encode();
        let decoded = LaunchPayload::decode(&encoded).unwrap();
        assert_eq!(decoded, original);

        assert_eq!(LaunchPayload::decode(b""), None);
        assert_eq!(LaunchPayload::decode(b"U:not-a-url\nT:file.txt\n"), None);
        assert_eq!(
            LaunchPayload::decode(&vec![b'a'; MAX_COPYDATA_BYTES + 1]),
            None
        );
    }
}
