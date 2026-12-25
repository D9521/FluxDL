//! Single-instance guard using a Windows named mutex, `WM_COPYDATA` forwarding, and wake-up broadcast.

use std::path::{Path, PathBuf};

use fluxdl::platform::is_download_url;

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
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.urls.is_empty() && self.torrent_path.is_none()
    }

    #[must_use]
    pub fn urls_text(&self) -> Option<String> {
        (!self.urls.is_empty()).then(|| self.urls.join("\n"))
    }

    /// Serializes the payload into a compact UTF-8 line format for `WM_COPYDATA`.
    #[must_use]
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
    #[must_use]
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
                if is_download_url(u) && !payload.urls.iter().any(|existing| existing == u) {
                    payload.urls.push(u.to_string());
                }
            } else if let Some(path) = line.strip_prefix("T:") {
                let p = path.trim();
                if is_torrent_path(p) && !p.chars().any(char::is_control) {
                    payload.torrent_path = Some(PathBuf::from(p));
                }
            }
        }
        (!payload.is_empty()).then_some(payload)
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
#[must_use]
pub fn parse_cli_args<I, S>(args: I) -> CliArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut parsed = CliArgs::default();
    let mut end_of_flags = false;

    for raw in args {
        let arg = raw.as_ref().trim().trim_matches('"');
        if arg.is_empty() {
            continue;
        }
        if !end_of_flags {
            if arg == "--" {
                end_of_flags = true;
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
        }

        if is_download_url(arg) {
            if !parsed.payload.urls.iter().any(|u| u == arg) {
                parsed.payload.urls.push(arg.to_string());
            }
        } else if is_torrent_path(arg) && !arg.chars().any(char::is_control) {
            parsed.payload.torrent_path = Some(PathBuf::from(arg));
        }
    }
    parsed
}

fn is_torrent_path(s: &str) -> bool {
    s.len() > 8
        && Path::new(s)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"))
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
            // SAFETY: `self.handle` is exclusively owned by this guard.
            #[expect(
                unsafe_code,
                reason = "CloseHandle releases owned single-instance mutex"
            )]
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
#[must_use]
pub fn acquire_or_wake_existing(payload: &LaunchPayload) -> Option<SingleInstanceGuard> {
    #[cfg(windows)]
    {
        win_ipc::acquire_or_wake(payload)
    }

    #[cfg(not(windows))]
    {
        let _ = payload;
        Some(SingleInstanceGuard {})
    }
}

#[cfg(windows)]
mod win_ipc {
    use std::ffi::c_void;
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM,
    };
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, HWND_BROADCAST, PostMessageW, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
        SendMessageTimeoutW, WM_COPYDATA,
    };

    use super::{
        COPYDATA_MAGIC, LaunchPayload, MAX_COPYDATA_BYTES, SingleInstanceGuard, TRAY_WINDOW_CLASS,
        WAKE_MESSAGE_NAME,
    };

    pub fn acquire_or_wake(payload: &LaunchPayload) -> Option<SingleInstanceGuard> {
        let mutex_name: Vec<u16> = "Local\\FluxDL_SingleInstance_Mutex_v1\0"
            .encode_utf16()
            .collect();

        // SAFETY: Valid NUL-terminated UTF-16 mutex name.
        #[expect(unsafe_code, reason = "CreateMutexW Win32 single-instance lock")]
        let handle = unsafe { CreateMutexW(ptr::null(), 0, mutex_name.as_ptr()) };
        if handle.is_null() {
            // Do not block startup if mutex creation fails unexpectedly.
            return Some(SingleInstanceGuard {
                handle: ptr::null_mut(),
            });
        }

        // SAFETY: Immediately inspects the Win32 error set by `CreateMutexW`.
        #[expect(unsafe_code, reason = "GetLastError checks ERROR_ALREADY_EXISTS")]
        let err = unsafe { GetLastError() };
        if err != ERROR_ALREADY_EXISTS {
            return Some(SingleInstanceGuard { handle });
        }

        // SAFETY: `handle` is a valid non-null mutex handle opened above.
        #[expect(unsafe_code, reason = "CloseHandle releases duplicate mutex handle")]
        unsafe {
            CloseHandle(handle);
        }

        if !forward_payload_to_existing(payload) {
            broadcast_wake();
        }
        None
    }

    fn forward_payload_to_existing(payload: &LaunchPayload) -> bool {
        if payload.is_empty() {
            return false;
        }
        let encoded = payload.encode();
        if encoded.is_empty() || encoded.len() > MAX_COPYDATA_BYTES {
            return false;
        }
        let Ok(cb_data) = u32::try_from(encoded.len()) else {
            return false;
        };

        let Some(target) = find_existing_tray_window() else {
            return false;
        };

        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC,
            cbData: cb_data,
            lpData: encoded.as_ptr().cast::<c_void>().cast_mut(),
        };
        let mut result: usize = 0;

        // SAFETY: `target` is a window handle from `FindWindowW`; `cds` and `encoded` remain
        // alive for the synchronous `SendMessageTimeoutW` call.
        #[expect(
            unsafe_code,
            reason = "SendMessageTimeoutW forwards WM_COPYDATA payload"
        )]
        let sent = unsafe {
            SendMessageTimeoutW(
                target,
                WM_COPYDATA,
                0,
                (&raw const cds) as LPARAM,
                SMTO_ABORTIFHUNG,
                2000,
                &raw mut result,
            )
        };
        sent != 0 && result != 0
    }

    fn find_existing_tray_window() -> Option<HWND> {
        let class_wide: Vec<u16> = TRAY_WINDOW_CLASS
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // Retry briefly in case the primary instance acquired the mutex milliseconds ago
        // and is still creating its hidden tray window.
        for attempt in 0..10 {
            // SAFETY: `class_wide` is a valid NUL-terminated UTF-16 class name.
            #[expect(
                unsafe_code,
                reason = "FindWindowW locates existing instance tray window"
            )]
            let target = unsafe { FindWindowW(class_wide.as_ptr(), ptr::null()) };
            if !target.is_null() {
                return Some(target);
            }
            if attempt < 9 {
                thread::sleep(Duration::from_millis(50));
            }
        }
        None
    }

    fn broadcast_wake() {
        let msg_name: Vec<u16> = WAKE_MESSAGE_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // SAFETY: `msg_name` is a valid NUL-terminated UTF-16 message name.
        #[expect(
            unsafe_code,
            reason = "RegisterWindowMessageW and PostMessageW wake broadcast"
        )]
        unsafe {
            let wake_msg = RegisterWindowMessageW(msg_name.as_ptr());
            if wake_msg != 0 {
                PostMessageW(HWND_BROADCAST, wake_msg, 0, 0);
            }
        }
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

        let hyphen_torrent = parse_cli_args(["-release.torrent"]);
        assert_eq!(
            hyphen_torrent.payload.torrent_path,
            Some(PathBuf::from("-release.torrent"))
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
