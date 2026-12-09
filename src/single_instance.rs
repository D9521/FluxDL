//! Single-instance guard using a Windows named mutex and broadcast wake-up message.

pub const WAKE_MESSAGE_NAME: &str = "FluxDL_WakeUp_Existing_Instance_v1";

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
/// Returns `Some(guard)` if this is the primary instance, or `None` after signaling
/// the existing instance to restore its window.
pub fn acquire_or_wake_existing() -> Option<SingleInstanceGuard> {
    #[cfg(windows)]
    {
        use std::ptr;

        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            HWND_BROADCAST, PostMessageW, RegisterWindowMessageW,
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
                let msg_name: Vec<u16> = WAKE_MESSAGE_NAME
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let wake_msg = RegisterWindowMessageW(msg_name.as_ptr());
                if wake_msg != 0 {
                    PostMessageW(HWND_BROADCAST, wake_msg, 0, 0);
                }
            }
            return None;
        }

        Some(SingleInstanceGuard { handle })
    }

    #[cfg(not(windows))]
    {
        Some(SingleInstanceGuard {})
    }
}
