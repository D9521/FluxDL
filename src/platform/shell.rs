//! OS shell launching, Explorer reveal, power control, and working-set trimming.

use std::io;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use super::path::{
    RevealTarget, canonical_or_normalized, normalize_native_path, resolve_reveal_target,
};

/// Opens the containing folder and selects `path` when it exists as a file.
///
/// # Errors
///
/// Returns an `io::Error` if no target exists or launching the file manager fails.
pub fn reveal_in_folder(path: &Path) -> io::Result<()> {
    reveal_in_folder_with_fallback(path, None)
}

/// Opens the containing folder and selects `path` when it exists as a file,
/// falling back to `fallback_dir` or the nearest existing ancestor directory.
///
/// # Errors
///
/// Returns an `io::Error` if neither `path` nor `fallback_dir` resolves to an existing entry,
/// or launching the file manager fails.
pub fn reveal_in_folder_with_fallback(path: &Path, fallback_dir: Option<&Path>) -> io::Result<()> {
    let target = resolve_reveal_target(path, fallback_dir).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no existing file or directory for {}", path.display()),
        )
    })?;

    #[cfg(windows)]
    {
        match target {
            RevealTarget::SelectFile(file_path) => {
                if win_shell::open_and_select_item(&file_path).is_ok() {
                    return Ok(());
                }
                Command::new("explorer.exe")
                    .raw_arg(build_explorer_select_raw_arg(&file_path))
                    .spawn()?;
                Ok(())
            }
            RevealTarget::OpenDir(dir_path) => {
                if open_path(&dir_path).is_ok() {
                    return Ok(());
                }
                Command::new("explorer.exe").arg(&dir_path).spawn()?;
                Ok(())
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        match target {
            RevealTarget::SelectFile(file_path) => {
                Command::new("open").arg("-R").arg(file_path).spawn()?;
            }
            RevealTarget::OpenDir(dir_path) => {
                Command::new("open").arg(dir_path).spawn()?;
            }
        }
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = match target {
            RevealTarget::SelectFile(ref file_path) => {
                file_path.parent().unwrap_or(file_path).to_path_buf()
            }
            RevealTarget::OpenDir(dir_path) => dir_path,
        };
        Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

/// Opens `conf` in the system default editor, falling back to `notepad.exe` on Windows if unassociated.
///
/// # Errors
///
/// Returns an `io::Error` if launching both the default handler and fallback editor fails.
pub fn open_in_editor(conf: &Path) -> io::Result<()> {
    let normalized = normalize_native_path(conf);

    #[cfg(windows)]
    {
        if win_shell::shell_execute_open(&normalized).is_ok() {
            return Ok(());
        }
        Command::new("notepad.exe").arg(&normalized).spawn()?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-t").arg(&normalized).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(&normalized).spawn()?;
        Ok(())
    }
}

/// Opens a file or directory using the system default handler.
///
/// # Errors
///
/// Returns an `io::Error` if the OS refuses to open `path`.
pub fn open_path(path: &Path) -> io::Result<()> {
    let normalized = canonical_or_normalized(path);

    #[cfg(windows)]
    {
        win_shell::shell_execute_open(&normalized)
    }

    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(&normalized).spawn()?;
        Ok(())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open").arg(&normalized).spawn()?;
        Ok(())
    }
}

/// Puts the host system into sleep (suspend) state.
///
/// # Errors
///
/// Returns an `io::Error` on unsupported platforms or when the Win32 power API fails.
pub fn suspend_system() -> io::Result<()> {
    #[cfg(windows)]
    {
        win_shell::suspend_system()
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "system sleep is only implemented on Windows",
        ))
    }
}

/// Schedules an OS shutdown after `delay_secs` seconds (can be cancelled with [`cancel_scheduled_shutdown`]).
///
/// # Errors
///
/// Returns an `io::Error` if scheduling shutdown is unsupported or `shutdown.exe` exits non-zero.
pub fn schedule_shutdown(delay_secs: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let status = Command::new("shutdown.exe")
            .args(["/s", "/t", &delay_secs.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "shutdown.exe exited with {status}"
            )))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = delay_secs;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "scheduled shutdown is only implemented on Windows",
        ))
    }
}

/// Cancels a previously scheduled OS shutdown, if any.
///
/// # Errors
///
/// Returns an `io::Error` if cancelling shutdown is unsupported or `shutdown.exe /a` exits non-zero.
pub fn cancel_scheduled_shutdown() -> io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let status = Command::new("shutdown.exe")
            .arg("/a")
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "shutdown.exe /a exited with {status}"
            )))
        }
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cancel shutdown is only implemented on Windows",
        ))
    }
}

/// Compacts the process heap and asks the OS to trim unused pages from the working set.
///
/// Called after tearing down the GUI window when minimizing to the system tray so idle
/// background memory stays minimal in Windows Task Manager.
pub fn trim_process_memory() {
    #[cfg(windows)]
    {
        win_shell::trim_process_memory();
    }
}

/// Displays a native blocking error dialog for fatal startup failures when no console is attached.
pub fn show_error_dialog(title: &str, message: &str) {
    #[cfg(windows)]
    {
        win_shell::show_error_dialog(title, message);
    }
    #[cfg(not(windows))]
    {
        let _ = (title, message);
    }
}

/// Resolves an absolute path inside Windows `System32` (preventing CWD/exe-dir binary hijacking).
#[must_use]
pub fn system32_path(relative: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        win_shell::system32_dir().join(relative)
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from(relative)
    }
}

#[cfg(any(windows, test))]
fn build_explorer_select_raw_arg(file_path: &Path) -> std::ffi::OsString {
    // Explorer requires `/select,"C:\path\with spaces"` with quotes strictly around the path;
    // quoting `/select,` itself causes Explorer to fall back to "This PC".
    let mut raw = std::ffi::OsString::from("/select,\"");
    raw.push(file_path.as_os_str());
    raw.push("\"");
    raw
}

#[cfg(windows)]
mod win_shell {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNORMAL,
    };

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;

    #[link(name = "ole32")]
    #[expect(unsafe_code, reason = "ole32 COM initialization FFI declarations")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "powrprof")]
    #[expect(unsafe_code, reason = "powrprof SetSuspendState FFI declaration")]
    unsafe extern "system" {
        fn SetSuspendState(hibernate: u8, force: u8, wakeup_events_disabled: u8) -> u8;
    }

    #[link(name = "shell32")]
    #[expect(
        unsafe_code,
        reason = "shell32 PIDL and SHOpenFolderAndSelectItems FFI declarations"
    )]
    unsafe extern "system" {
        fn ILCreateFromPathW(psz_path: *const u16) -> *mut c_void;
        fn ILFindLastID(pidl: *const c_void) -> *const c_void;
        fn ILFree(pidl: *const c_void);
        fn SHOpenFolderAndSelectItems(
            pidl_folder: *const c_void,
            cidl: u32,
            apidl: *const *const c_void,
            dw_flags: u32,
        ) -> i32;
    }

    /// Scoped STA COM guard required by `SHOpenFolderAndSelectItems` and `ShellExecuteW`.
    struct ComStaGuard {
        should_uninit: bool,
    }

    impl ComStaGuard {
        fn enter() -> Self {
            // SAFETY: Calling CoInitializeEx on the current thread with valid STA flags is safe;
            // we only balance with CoUninitialize if the call succeeded (`hr >= 0`).
            #[expect(unsafe_code, reason = "CoInitializeEx FFI call for Shell APIs")]
            let hr = unsafe {
                CoInitializeEx(
                    ptr::null_mut(),
                    COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                )
            };
            Self {
                should_uninit: hr >= 0,
            }
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: Paired 1:1 with a successful `CoInitializeEx` on this thread.
                #[expect(unsafe_code, reason = "CoUninitialize balances CoInitializeEx")]
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct PidlGuard(*mut c_void);

    impl PidlGuard {
        fn from_wide(wide: &[u16]) -> Option<Self> {
            // SAFETY: `wide` is NUL-terminated UTF-16.
            #[expect(unsafe_code, reason = "ILCreateFromPathW FFI call")]
            let ptr = unsafe { ILCreateFromPathW(wide.as_ptr()) };
            (!ptr.is_null()).then_some(Self(ptr))
        }

        fn as_ptr(&self) -> *const c_void {
            self.0.cast_const()
        }
    }

    impl Drop for PidlGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a non-null PIDL exclusively owned by this guard.
            #[expect(unsafe_code, reason = "ILFree releases owned shell PIDL")]
            unsafe {
                ILFree(self.0);
            }
        }
    }

    fn path_to_wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn open_and_select_item(path: &Path) -> io::Result<()> {
        let _com = ComStaGuard::enter();

        let item_wide = path_to_wide(path);
        let item_pidl = PidlGuard::from_wide(&item_wide).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "ILCreateFromPathW returned null")
        })?;

        let parent_pidl = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(path_to_wide)
            .and_then(|wide| PidlGuard::from_wide(&wide));

        // Passing `(parent_pidl, 1, &child_pidl)` ensures archive files such as `.zip`
        // (which Windows Shell treats as folders) are selected in their parent directory
        // rather than opened as a compressed folder.
        // SAFETY: Both PIDLs are valid and owned by RAII guards for the duration of the call;
        // STA COM was initialized above.
        #[expect(
            unsafe_code,
            reason = "SHOpenFolderAndSelectItems Win32 Shell FFI call"
        )]
        let hr = unsafe {
            if let Some(ref parent) = parent_pidl {
                let child_pidl = ILFindLastID(item_pidl.as_ptr());
                SHOpenFolderAndSelectItems(parent.as_ptr(), 1, &raw const child_pidl, 0)
            } else {
                SHOpenFolderAndSelectItems(item_pidl.as_ptr(), 0, ptr::null(), 0)
            }
        };

        if hr >= 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(hr))
        }
    }

    pub fn shell_execute_open(path: &Path) -> io::Result<()> {
        let _com = ComStaGuard::enter();

        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let target = path_to_wide(path);

        // SAFETY: `verb` and `target` are NUL-terminated UTF-16 buffers valid for the call;
        // STA COM was initialized above.
        #[expect(unsafe_code, reason = "ShellExecuteW Win32 Shell FFI call")]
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

        let code = result as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "ShellExecuteW failed with code {code}"
            )))
        }
    }

    pub fn suspend_system() -> io::Result<()> {
        // SAFETY: Standard Win32 power API requesting non-forced sleep with wake events enabled.
        #[expect(unsafe_code, reason = "SetSuspendState Win32 power API call")]
        let ok = unsafe { SetSuspendState(0, 0, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub fn trim_process_memory() {
        // SAFETY: Valid Win32 calls on the current process handle and default process heap.
        #[expect(
            unsafe_code,
            reason = "HeapCompact and SetProcessWorkingSetSize FFI calls"
        )]
        unsafe {
            let heap = GetProcessHeap();
            if !heap.is_null() {
                HeapCompact(heap, 0);
            }
            // Passing `(usize::MAX, usize::MAX)` instructs Windows to empty unused pages from the working set.
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    pub fn show_error_dialog(title: &str, message: &str) {
        let wide_title = path_to_wide(Path::new(title));
        let wide_msg = path_to_wide(Path::new(message));
        // SAFETY: Both pointers reference null-terminated UTF-16 buffers valid for the call.
        #[expect(unsafe_code, reason = "MessageBoxW displays fatal startup errors")]
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                wide_msg.as_ptr(),
                wide_title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    pub fn system32_dir() -> std::path::PathBuf {
        if let Some(root) = std::env::var_os("SystemRoot")
            && !root.is_empty()
        {
            return std::path::PathBuf::from(root).join("System32");
        }
        std::path::PathBuf::from(r"C:\Windows\System32")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_select_raw_arg_quotes_only_path() {
        let arg = build_explorer_select_raw_arg(Path::new(r"D:\My Downloads\report, 2026.pdf"));
        assert_eq!(arg, r#"/select,"D:\My Downloads\report, 2026.pdf""#);
    }
}
