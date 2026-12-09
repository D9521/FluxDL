//! OS shell helpers: reveal file in Explorer, open files/editor, clipboard, and login auto-start.

use std::io;
use std::path::Path;
use std::process::Command;

/// Opens the containing folder and selects `path` when it exists as a file.
pub fn reveal_in_folder(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if path.is_file() {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(path.as_os_str());
            Command::new("explorer.exe").arg(arg).spawn()?;
            return Ok(());
        }
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        open_path(target)
    }

    #[cfg(target_os = "macos")]
    {
        if path.is_file() {
            Command::new("open").arg("-R").arg(path).spawn()?;
        } else {
            let target = if path.is_dir() {
                path
            } else {
                path.parent().unwrap_or(path)
            };
            Command::new("open").arg(target).spawn()?;
        }
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new("xdg-open").arg(target).spawn()?;
        Ok(())
    }
}

/// Opens `conf` in the system default editor, falling back to `notepad.exe` on Windows if unassociated.
pub fn open_in_editor(conf: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if shell_execute_open(conf).is_ok() {
            return Ok(());
        }
        Command::new("notepad.exe").arg(conf).spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-t").arg(conf).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(conf).spawn()?;
        Ok(())
    }
}

/// Opens a file or directory using the system default handler.
pub fn open_path(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        shell_execute_open(path)
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

/// Copies UTF-8 text to the OS clipboard.
pub fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(windows)]
    {
        win_clipboard::set_text(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}

/// Reads plain text from the OS clipboard, if available.
pub fn read_clipboard_text() -> Option<String> {
    #[cfg(windows)]
    {
        win_clipboard::get_text()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Extracts downloadable URLs (`http://`, `https://`, `ftp://`, `magnet:?`) from raw clipboard text.
///
/// Returns `Some(joined)` only when every non-empty line is a supported link so random prose is ignored.
pub fn extract_clipboard_download_urls(raw: &str) -> Option<String> {
    let mut urls = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_download_url(trimmed) {
            urls.push(trimmed);
        } else {
            return None;
        }
    }
    if urls.is_empty() {
        None
    } else {
        Some(urls.join("\n"))
    }
}

fn is_download_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("http://") && s.len() > 7 && !s.chars().any(char::is_whitespace))
        || (lower.starts_with("https://") && s.len() > 8 && !s.chars().any(char::is_whitespace))
        || (lower.starts_with("ftp://") && s.len() > 6 && !s.chars().any(char::is_whitespace))
        || (lower.starts_with("magnet:?") && s.len() > 10 && !s.chars().any(char::is_whitespace))
}

/// Checks whether FluxDL is registered to launch automatically on user login.
pub fn is_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        win_autostart::is_enabled()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Registers or removes FluxDL auto-start on user login (starts minimized to the tray).
pub fn set_autostart(enabled: bool, exe_path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        win_autostart::set_enabled(enabled, exe_path)
    }
    #[cfg(not(windows))]
    {
        let _ = (enabled, exe_path);
        Ok(())
    }
}

#[cfg(windows)]
fn shell_execute_open(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: `verb` and `target` are NUL-terminated UTF-16 buffers valid for the duration of the call.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    if (result as isize) > 32 {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "ShellExecuteW failed with code {}",
            result as isize
        )))
    }
}

#[cfg(windows)]
mod win_clipboard {
    use std::ptr;

    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    const CF_UNICODETEXT: u32 = 13;

    pub fn set_text(text: &str) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * size_of::<u16>();

        // SAFETY: Win32 clipboard sequence with null-checks and balanced lock/close calls.
        unsafe {
            if OpenClipboard(ptr::null_mut()) == 0 {
                return false;
            }
            if EmptyClipboard() == 0 {
                CloseClipboard();
                return false;
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                CloseClipboard();
                return false;
            }
            let locked = GlobalLock(hmem);
            if locked.is_null() {
                GlobalFree(hmem);
                CloseClipboard();
                return false;
            }
            ptr::copy_nonoverlapping(wide.as_ptr(), locked.cast::<u16>(), wide.len());
            GlobalUnlock(hmem);

            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                GlobalFree(hmem);
                CloseClipboard();
                return false;
            }
            // Ownership of `hmem` transfers to the OS after a successful SetClipboardData.
            CloseClipboard();
            true
        }
    }

    pub fn get_text() -> Option<String> {
        // SAFETY: Read-only Win32 clipboard access with balanced GlobalUnlock/CloseClipboard.
        unsafe {
            if OpenClipboard(ptr::null_mut()) == 0 {
                return None;
            }
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                CloseClipboard();
                return None;
            }
            let ptr_u16 = GlobalLock(handle).cast::<u16>();
            if ptr_u16.is_null() {
                CloseClipboard();
                return None;
            }
            let mut len = 0usize;
            // Cap read length at 64K code units to avoid stalling on giant clipboard contents.
            while len < 65_536 && *ptr_u16.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr_u16, len);
            let text = String::from_utf16_lossy(slice);
            GlobalUnlock(handle);
            CloseClipboard();
            Some(text)
        }
    }
}

#[cfg(windows)]
mod win_autostart {
    use std::io;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey,
        RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "FluxDL";

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_enabled() -> bool {
        let subkey = to_wide(RUN_SUBKEY);
        let name = to_wide(VALUE_NAME);
        let mut hkey: HKEY = ptr::null_mut();

        // SAFETY: Valid NUL-terminated UTF-16 registry subkey and value names.
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &raw mut hkey,
            ) != ERROR_SUCCESS
            {
                return false;
            }
            let status = RegQueryValueExW(
                hkey,
                name.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            RegCloseKey(hkey);
            status == ERROR_SUCCESS
        }
    }

    pub fn set_enabled(enabled: bool, exe_path: &Path) -> io::Result<()> {
        let subkey = to_wide(RUN_SUBKEY);
        let name = to_wide(VALUE_NAME);
        let mut hkey: HKEY = ptr::null_mut();

        // SAFETY: Valid NUL-terminated UTF-16 registry paths and data buffer.
        unsafe {
            let open_res = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_SET_VALUE,
                &raw mut hkey,
            );
            if open_res != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(open_res as i32));
            }

            let op_res = if enabled {
                let cmd = format!("\"{}\" --minimized", exe_path.display());
                let wide = to_wide(&cmd);
                let byte_len = (wide.len() * size_of::<u16>()) as u32;
                RegSetValueExW(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr().cast::<u8>(),
                    byte_len,
                )
            } else {
                let del = RegDeleteValueW(hkey, name.as_ptr());
                // ERROR_FILE_NOT_FOUND (2) is fine when disabling an already absent value.
                if del == 2 { ERROR_SUCCESS } else { del }
            };

            RegCloseKey(hkey);
            if op_res == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(io::Error::from_raw_os_error(op_res as i32))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_clipboard_download_urls_accepts_links_and_rejects_prose() {
        assert_eq!(
            extract_clipboard_download_urls("  https://example.com/a.zip \n"),
            Some("https://example.com/a.zip".to_string())
        );
        assert_eq!(
            extract_clipboard_download_urls(
                "https://example.com/1.bin\nmagnet:?xt=urn:btih:1234567890abcdef"
            ),
            Some("https://example.com/1.bin\nmagnet:?xt=urn:btih:1234567890abcdef".to_string())
        );
        assert_eq!(extract_clipboard_download_urls("hello world"), None);
        assert_eq!(
            extract_clipboard_download_urls("https://example.com/ok\nnot a url"),
            None
        );
        assert_eq!(extract_clipboard_download_urls("   \n  "), None);
    }
}
