//! OS shell helpers: reveal file in Explorer, open files/editor, clipboard, and login auto-start.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Resolved filesystem target for revealing a download in the OS file manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevealTarget {
    /// Existing file to highlight inside its containing folder.
    SelectFile(PathBuf),
    /// Existing directory to open directly.
    OpenDir(PathBuf),
}

/// Normalizes path separators and strips Windows extended-length (`\\?\`) prefixes
/// so Win32 Shell APIs and `explorer.exe` always receive a native path.
pub fn normalize_native_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        normalize_windows_path_str(&path.to_string_lossy())
    }

    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

#[cfg(any(windows, test))]
fn normalize_windows_path_str(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }

    let replaced = trimmed.replace('/', "\\");
    let stripped = if let Some(rest) = replaced.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = replaced.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        replaced
    };

    let is_unc = stripped.starts_with(r"\\");
    let body = if is_unc {
        stripped.trim_start_matches('\\')
    } else {
        stripped.as_str()
    };

    // Collapse repeated backslashes without losing the leading `\\` of UNC paths.
    let mut cleaned = String::with_capacity(stripped.len());
    if is_unc {
        cleaned.push_str(r"\\");
    }
    let mut prev_sep = false;
    for ch in body.chars() {
        if ch == '\\' {
            if !prev_sep {
                cleaned.push('\\');
                prev_sep = true;
            }
        } else {
            cleaned.push(ch);
            prev_sep = false;
        }
    }

    // Remove trailing backslash unless it is a drive root (e.g. `C:\`) or root `\`.
    while cleaned.ends_with('\\') && cleaned.len() > 1 {
        let bytes = cleaned.as_bytes();
        if bytes.len() == 3 && bytes[1] == b':' {
            break;
        }
        if is_unc && cleaned == r"\\" {
            break;
        }
        cleaned.pop();
    }

    PathBuf::from(cleaned)
}

fn canonical_or_normalized(path: &Path) -> PathBuf {
    match std::fs::canonicalize(path) {
        Ok(canon) => normalize_native_path(&canon),
        Err(_) => normalize_native_path(path),
    }
}

/// Resolves the best existing file or ancestor directory to reveal for `path`,
/// falling back to `fallback_dir` when `path` or its ancestors do not exist yet.
pub fn resolve_reveal_target(path: &Path, fallback_dir: Option<&Path>) -> Option<RevealTarget> {
    let norm_fallback = fallback_dir
        .filter(|d| !d.as_os_str().is_empty())
        .map(normalize_native_path);

    let norm_path = normalize_native_path(path);
    let candidate = if norm_path.as_os_str().is_empty() {
        norm_fallback.clone()?
    } else if !norm_path.is_absolute() {
        if let Some(ref dir) = norm_fallback {
            normalize_native_path(&dir.join(&norm_path))
        } else {
            norm_path
        }
    } else {
        norm_path
    };

    if candidate.is_file() {
        return Some(RevealTarget::SelectFile(canonical_or_normalized(
            &candidate,
        )));
    }
    if candidate.is_dir() {
        return Some(RevealTarget::OpenDir(canonical_or_normalized(&candidate)));
    }

    for ancestor in candidate.ancestors().skip(1) {
        if !ancestor.as_os_str().is_empty() && ancestor.is_dir() {
            return Some(RevealTarget::OpenDir(canonical_or_normalized(ancestor)));
        }
    }

    if let Some(fallback) = norm_fallback {
        if fallback.is_dir() {
            return Some(RevealTarget::OpenDir(canonical_or_normalized(&fallback)));
        }
        for ancestor in fallback.ancestors().skip(1) {
            if !ancestor.as_os_str().is_empty() && ancestor.is_dir() {
                return Some(RevealTarget::OpenDir(canonical_or_normalized(ancestor)));
            }
        }
    }

    None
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

/// Opens the containing folder and selects `path` when it exists as a file.
pub fn reveal_in_folder(path: &Path) -> io::Result<()> {
    reveal_in_folder_with_fallback(path, None)
}

/// Opens the containing folder and selects `path` when it exists as a file,
/// falling back to `fallback_dir` or the nearest existing ancestor directory.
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
                if shell_open_and_select_item(&file_path).is_ok() {
                    return Ok(());
                }
                use std::os::windows::process::CommandExt;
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
pub fn open_in_editor(conf: &Path) -> io::Result<()> {
    let normalized = normalize_native_path(conf);

    #[cfg(windows)]
    {
        if shell_execute_open(&normalized).is_ok() {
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
pub fn open_path(path: &Path) -> io::Result<()> {
    let normalized = canonical_or_normalized(path);

    #[cfg(windows)]
    {
        shell_execute_open(&normalized)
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

/// Puts the host system into sleep (suspend) state.
pub fn suspend_system() -> io::Result<()> {
    #[cfg(windows)]
    {
        #[link(name = "powrprof")]
        unsafe extern "system" {
            fn SetSuspendState(hibernate: u8, force: u8, wakeup_events_disabled: u8) -> u8;
        }
        // SAFETY: Standard Win32 power API requesting non-forced sleep with wake events enabled.
        let ok = unsafe { SetSuspendState(0, 0, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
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
pub fn schedule_shutdown(delay_secs: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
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
pub fn cancel_scheduled_shutdown() -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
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
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

        // SAFETY: Valid Win32 calls on the current process handle and default process heap.
        unsafe {
            let heap = GetProcessHeap();
            if !heap.is_null() {
                HeapCompact(heap, 0);
            }
            // Passing `(usize::MAX, usize::MAX)` instructs Windows to empty unused pages from the working set.
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
}

#[cfg(windows)]
fn shell_open_and_select_item(path: &Path) -> io::Result<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    #[link(name = "shell32")]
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

    let item_wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let parent_wide: Option<Vec<u16>> =
        path.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| {
                p.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            });

    // SAFETY: All path buffers are NUL-terminated UTF-16; every non-null PIDL from
    // `ILCreateFromPathW` is freed via `ILFree` before returning.
    unsafe {
        let item_pidl = ILCreateFromPathW(item_wide.as_ptr());
        if item_pidl.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "ILCreateFromPathW returned null",
            ));
        }

        // Passing `(parent_pidl, 1, &child_pidl)` ensures archive files such as `.zip`
        // (which Windows Shell treats as folders) are selected in their parent directory
        // rather than opened as a compressed folder.
        let hr = if let Some(ref p_wide) = parent_wide {
            let parent_pidl = ILCreateFromPathW(p_wide.as_ptr());
            if !parent_pidl.is_null() {
                let child_pidl = ILFindLastID(item_pidl);
                let res = SHOpenFolderAndSelectItems(parent_pidl, 1, &raw const child_pidl, 0);
                ILFree(parent_pidl);
                res
            } else {
                SHOpenFolderAndSelectItems(item_pidl, 0, ptr::null(), 0)
            }
        } else {
            SHOpenFolderAndSelectItems(item_pidl, 0, ptr::null(), 0)
        };

        ILFree(item_pidl);
        if hr >= 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(hr))
        }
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

    #[test]
    fn normalize_windows_path_fixes_mixed_slashes_and_verbatim_prefix() {
        assert_eq!(
            normalize_windows_path_str("D:/Downloads/sub/my file.zip"),
            PathBuf::from(r"D:\Downloads\sub\my file.zip")
        );
        assert_eq!(
            normalize_windows_path_str(r"C:\Users\demo\Downloads/archive.iso"),
            PathBuf::from(r"C:\Users\demo\Downloads\archive.iso")
        );
        assert_eq!(
            normalize_windows_path_str(r"\\?\D:\Downloads\\file.bin"),
            PathBuf::from(r"D:\Downloads\file.bin")
        );
        assert_eq!(
            normalize_windows_path_str(r"\\?\UNC\server\share\dir/file.bin"),
            PathBuf::from(r"\\server\share\dir\file.bin")
        );
        assert_eq!(normalize_windows_path_str("C:/"), PathBuf::from(r"C:\"));
    }

    #[test]
    fn explorer_select_raw_arg_quotes_only_path() {
        let arg = build_explorer_select_raw_arg(Path::new(r"D:\My Downloads\report, 2026.pdf"));
        assert_eq!(arg, r#"/select,"D:\My Downloads\report, 2026.pdf""#);
    }

    #[test]
    fn resolve_reveal_target_selects_existing_file_and_falls_back_to_existing_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let dl_dir = tmp.path().join("My Downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();
        let file = dl_dir.join("hello world.bin");
        std::fs::write(&file, b"ok").unwrap();

        // Simulate aria2 returning mixed forward/backward slashes.
        let mixed = format!("{}/hello world.bin", dl_dir.display());
        let target = resolve_reveal_target(Path::new(&mixed), Some(&dl_dir)).unwrap();
        assert!(matches!(target, RevealTarget::SelectFile(ref p) if p.is_file()));
        #[cfg(windows)]
        if let RevealTarget::SelectFile(p) = target {
            assert!(!p.to_string_lossy().contains('/'));
            assert!(!p.to_string_lossy().starts_with(r"\\?\"));
        }

        // Missing file inside missing nested subdir falls back to the nearest existing ancestor dir.
        let missing = dl_dir.join("Album").join("Disc1").join("track.flac");
        let fallback_target = resolve_reveal_target(&missing, Some(&dl_dir)).unwrap();
        assert_eq!(
            fallback_target,
            RevealTarget::OpenDir(canonical_or_normalized(&dl_dir))
        );

        // Relative filename resolves against fallback_dir.
        let rel_target =
            resolve_reveal_target(Path::new("hello world.bin"), Some(&dl_dir)).unwrap();
        assert!(matches!(rel_target, RevealTarget::SelectFile(ref p) if p.is_file()));
    }
}
