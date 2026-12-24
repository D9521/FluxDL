//! Login auto-start registration via Windows Registry (`HKCU\...\Run`).

use std::io;
use std::path::Path;

/// Checks whether `FluxDL` is registered to launch automatically on user login.
#[must_use]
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

/// Registers or removes `FluxDL` auto-start on user login (starts minimized to the tray).
///
/// # Errors
///
/// Returns an `io::Error` if updating the OS auto-start registry entry fails.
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
mod win_autostart {
    use std::io;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    };

    use super::super::path::normalize_native_path;

    const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "FluxDL";

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is an exclusively owned HKEY opened by `RegOpenKeyExW` or `RegCreateKeyExW`.
                #[expect(unsafe_code, reason = "RegCloseKey releases owned registry handle")]
                unsafe {
                    RegCloseKey(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_enabled() -> bool {
        let subkey = to_wide(RUN_SUBKEY);
        let name = to_wide(VALUE_NAME);
        let mut hkey: HKEY = ptr::null_mut();

        // SAFETY: Valid NUL-terminated UTF-16 registry subkey name and output pointer.
        #[expect(unsafe_code, reason = "RegOpenKeyExW Win32 Registry FFI call")]
        let open_res = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                subkey.as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &raw mut hkey,
            )
        };
        if open_res != ERROR_SUCCESS {
            return false;
        }
        let key = RegKeyGuard(hkey);

        // SAFETY: `key.0` is an open registry key and `name` is NUL-terminated UTF-16.
        #[expect(unsafe_code, reason = "RegQueryValueExW Win32 Registry FFI call")]
        let status = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        status == ERROR_SUCCESS
    }

    fn open_run_key(create: bool) -> io::Result<Option<RegKeyGuard>> {
        let subkey = to_wide(RUN_SUBKEY);
        let mut hkey: HKEY = ptr::null_mut();

        let open_res = if create {
            // Create the Run subkey if absent on fresh Windows user profiles.
            // SAFETY: Valid NUL-terminated UTF-16 subkey path and output HKEY pointer.
            #[expect(unsafe_code, reason = "RegCreateKeyExW Win32 Registry FFI call")]
            unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    ptr::null(),
                    &raw mut hkey,
                    ptr::null_mut(),
                )
            }
        } else {
            // SAFETY: Valid NUL-terminated UTF-16 subkey path and output HKEY pointer.
            #[expect(unsafe_code, reason = "RegOpenKeyExW Win32 Registry FFI call")]
            unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    subkey.as_ptr(),
                    0,
                    KEY_SET_VALUE,
                    &raw mut hkey,
                )
            }
        };

        if !create && open_res == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if open_res != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(open_res.cast_signed()));
        }
        Ok(Some(RegKeyGuard(hkey)))
    }

    pub fn set_enabled(enabled: bool, exe_path: &Path) -> io::Result<()> {
        let Some(key) = open_run_key(enabled)? else {
            return Ok(());
        };
        let name = to_wide(VALUE_NAME);

        let op_res = if enabled {
            let normalized = normalize_native_path(exe_path);
            let cmd = format!("\"{}\" --minimized", normalized.display());
            let wide = to_wide(&cmd);
            let byte_len = wide
                .len()
                .checked_mul(size_of::<u16>())
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| io::Error::other("autostart command exceeds registry size limit"))?;

            // SAFETY: `key.0` is open with KEY_SET_VALUE and `wide` contains `byte_len` bytes.
            #[expect(unsafe_code, reason = "RegSetValueExW Win32 Registry FFI call")]
            unsafe {
                RegSetValueExW(
                    key.0,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr().cast::<u8>(),
                    byte_len,
                )
            }
        } else {
            // SAFETY: `key.0` is open with KEY_SET_VALUE and `name` is NUL-terminated UTF-16.
            #[expect(unsafe_code, reason = "RegDeleteValueW Win32 Registry FFI call")]
            let del = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
            if del == ERROR_FILE_NOT_FOUND {
                ERROR_SUCCESS
            } else {
                del
            }
        };

        if op_res == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(op_res.cast_signed()))
        }
    }
}
