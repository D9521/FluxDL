//! Native Windows drag-and-drop (`WM_DROPFILES`) hook for `.torrent`, `.url`, and `.txt` files.

use std::fs;
use std::path::{Path, PathBuf};

use fluxdl::platform::is_download_url;

use crate::single_instance::LaunchPayload;

/// Converts OS-dropped file paths into a [`LaunchPayload`] containing `.torrent` files and/or
/// download URLs extracted from `.url` / `.txt` files.
#[must_use]
pub fn extract_payload_from_dropped_paths(paths: &[PathBuf]) -> (LaunchPayload, Vec<PathBuf>) {
    let mut payload = LaunchPayload::default();
    let mut extra_torrents = Vec::new();

    for path in paths {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext.eq_ignore_ascii_case("torrent") {
            if payload.torrent_path.is_none() {
                payload.torrent_path = Some(path.clone());
            } else {
                extra_torrents.push(path.clone());
            }
        } else if ext.eq_ignore_ascii_case("url") {
            if let Some(url) = parse_internet_shortcut_url(path) {
                payload.urls.push(url);
            }
        } else if ext.eq_ignore_ascii_case("txt") {
            collect_urls_from_text_file(path, &mut payload.urls);
        }
    }

    (payload, extra_torrents)
}

fn parse_internet_shortcut_url(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.len() > 4
            && trimmed.as_bytes()[..4].eq_ignore_ascii_case(b"url=")
            && let Some(val) = trimmed.get(4..).map(str::trim)
            && is_download_url(val)
        {
            return Some(val.to_string());
        }
    }
    None
}

fn collect_urls_from_text_file(path: &Path, out: &mut Vec<String>) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    // Cap text file reads at 1 MiB so dropping huge logs never stalls the UI thread.
    if meta.len() > 1024 * 1024 {
        return;
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    for line in raw.lines().take(200) {
        let trimmed = line.trim();
        if is_download_url(trimmed) {
            out.push(trimmed.to_string());
        }
    }
}

#[cfg(windows)]
mod win_drop {
    use std::cell::{Cell, RefCell};
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::sync::Arc;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, GWLP_WNDPROC, SIZE_MAXIMIZED, SIZE_MINIMIZED, SIZE_RESTORED,
        SetWindowLongPtrW, WM_DROPFILES, WM_NCDESTROY, WM_SIZE, WNDPROC,
    };

    #[link(name = "ole32")]
    #[expect(unsafe_code, reason = "ole32 RevokeDragDrop FFI declaration")]
    unsafe extern "system" {
        fn RevokeDragDrop(hwnd: HWND) -> i32;
    }

    type DropCallback = Arc<dyn Fn(Vec<PathBuf>) + 'static>;
    type MinimizeCallback = Arc<dyn Fn(bool) + 'static>;

    struct InstalledHook {
        hwnd: HWND,
        orig_proc: WNDPROC,
        on_drop: DropCallback,
        on_minimized: MinimizeCallback,
        last_minimized: Cell<bool>,
    }

    thread_local! {
        static DROP_HOOK: RefCell<Option<InstalledHook>> = const { RefCell::new(None) };
    }

    /// Installs a `WM_DROPFILES` + `WM_SIZE` hook on `hwnd` (UI thread only), revoking winit's
    /// default OLE drop target if registered so Windows Explorer drops reach `on_drop`.
    pub fn attach(hwnd: HWND, on_drop: DropCallback, on_minimized: MinimizeCallback) {
        if hwnd.is_null() {
            return;
        }
        let already_attached =
            DROP_HOOK.with(|cell| cell.borrow().as_ref().is_some_and(|hook| hook.hwnd == hwnd));
        if already_attached {
            return;
        }
        detach();

        // SAFETY: `hwnd` is a valid top-level window on the current UI thread.
        #[expect(
            unsafe_code,
            reason = "RevokeDragDrop, DragAcceptFiles, and GWLP_WNDPROC subclassing for file drop"
        )]
        let prev = unsafe {
            let _revoked = RevokeDragDrop(hwnd);
            DragAcceptFiles(hwnd, 1);
            SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                (drop_wnd_proc as *const () as usize).cast_signed(),
            )
        };
        if prev == 0 {
            return;
        }

        // SAFETY: `prev` was returned by `SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ...)`.
        #[expect(
            unsafe_code,
            reason = "reconstructing previous WNDPROC function pointer from SetWindowLongPtrW"
        )]
        let orig_proc: WNDPROC = unsafe { std::mem::transmute(prev) };
        DROP_HOOK.with(|cell| {
            *cell.borrow_mut() = Some(InstalledHook {
                hwnd,
                orig_proc,
                on_drop,
                on_minimized,
                last_minimized: Cell::new(false),
            });
        });
    }

    /// Restores the original window procedure if a drop hook is currently installed.
    pub fn detach() {
        let existing = DROP_HOOK.with(|cell| cell.borrow_mut().take());
        if let Some(hook) = existing
            && let Some(orig) = hook.orig_proc
        {
            // SAFETY: Restores the original WndProc saved during `attach`.
            #[expect(unsafe_code, reason = "restore original GWLP_WNDPROC on detach")]
            unsafe {
                DragAcceptFiles(hook.hwnd, 0);
                SetWindowLongPtrW(hook.hwnd, GWLP_WNDPROC, (orig as usize).cast_signed());
            }
        }
    }

    #[expect(unsafe_code, reason = "Win32 WNDPROC callback for WM_DROPFILES")]
    unsafe extern "system" fn drop_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let (orig_proc, drop_cb, min_cb) = DROP_HOOK.with(|cell| {
            let borrowed = cell.borrow();
            match borrowed.as_ref() {
                Some(hook) if hook.hwnd == hwnd => {
                    let min_event = if msg == WM_SIZE {
                        let size_type = u32::try_from(wparam).unwrap_or(u32::MAX);
                        let next_min = match size_type {
                            SIZE_MINIMIZED => Some(true),
                            SIZE_RESTORED | SIZE_MAXIMIZED => Some(false),
                            _ => None,
                        };
                        next_min.and_then(|next| {
                            (hook.last_minimized.replace(next) != next)
                                .then(|| (Arc::clone(&hook.on_minimized), next))
                        })
                    } else {
                        None
                    };
                    (hook.orig_proc, Some(Arc::clone(&hook.on_drop)), min_event)
                }
                _ => (None, None, None),
            }
        });

        if msg == WM_DROPFILES {
            let hdrop = wparam as *mut c_void as HDROP;
            let paths = read_dropped_paths(hdrop);
            if !paths.is_empty()
                && let Some(cb) = drop_cb
            {
                let _res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(paths)));
            }
            return 0;
        }

        if let Some((cb, minimized)) = min_cb {
            let _res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(minimized)));
        }

        if msg == WM_NCDESTROY {
            DROP_HOOK.with(|cell| {
                if cell.borrow().as_ref().is_some_and(|h| h.hwnd == hwnd) {
                    *cell.borrow_mut() = None;
                }
            });
            if let Some(orig) = orig_proc {
                // SAFETY: Restoring original WndProc before delegating WM_NCDESTROY.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_WNDPROC, (orig as usize).cast_signed());
                }
            }
        }

        // SAFETY: Delegates all unhandled messages to the original window procedure.
        unsafe { CallWindowProcW(orig_proc, hwnd, msg, wparam, lparam) }
    }

    fn read_dropped_paths(hdrop: HDROP) -> Vec<PathBuf> {
        // SAFETY: `hdrop` is a valid `HDROP` handle provided by `WM_DROPFILES`.
        #[expect(unsafe_code, reason = "DragQueryFileW and DragFinish Win32 Shell FFI")]
        unsafe {
            let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
            let capped = count.min(64);
            let mut paths = Vec::with_capacity(capped as usize);
            for i in 0..capped {
                let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                if len == 0 || len > 32_767 {
                    continue;
                }
                let mut buf = vec![0u16; (len as usize) + 1];
                let copied = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
                if copied > 0 {
                    buf.truncate(copied as usize);
                    paths.push(PathBuf::from(OsString::from_wide(&buf)));
                }
            }
            DragFinish(hdrop);
            paths
        }
    }
}

/// Attaches native drag-and-drop and minimize/restore hooks to the active top-level window.
pub fn attach_to_ui_window(
    on_drop: impl Fn(Vec<PathBuf>) + 'static,
    on_minimized: impl Fn(bool) + 'static,
) {
    #[cfg(windows)]
    {
        let hwnd = crate::taskbar::current_thread_main_hwnd();
        win_drop::attach(
            hwnd,
            std::sync::Arc::new(on_drop),
            std::sync::Arc::new(on_minimized),
        );
    }
    #[cfg(not(windows))]
    {
        let _ = (on_drop, on_minimized);
    }
}

/// Detaches the native drag-and-drop hook before window teardown.
pub fn detach_from_ui_window() {
    #[cfg(windows)]
    {
        win_drop::detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_payload_from_dropped_paths_handles_torrents_url_and_txt() {
        let tmp = tempfile::tempdir().unwrap();
        let t1 = tmp.path().join("ubuntu.torrent");
        let t2 = tmp.path().join("debian.torrent");
        let url_file = tmp.path().join("link.url");
        let txt_file = tmp.path().join("batch.txt");

        fs::write(&t1, b"d8:announce0:e").unwrap();
        fs::write(&t2, b"d8:announce0:e").unwrap();
        fs::write(
            &url_file,
            "[InternetShortcut]\r\nURL=https://example.com/archive.zip\r\n",
        )
        .unwrap();
        fs::write(
            &txt_file,
            "# comment\nhttps://example.com/a.iso\nnot-a-url\nmagnet:?xt=urn:btih:0123456789abcdef\n",
        )
        .unwrap();

        let (payload, extras) =
            extract_payload_from_dropped_paths(&[t1.clone(), t2.clone(), url_file, txt_file]);
        assert_eq!(payload.torrent_path, Some(t1));
        assert_eq!(extras, vec![t2]);
        assert_eq!(
            payload.urls,
            vec![
                "https://example.com/archive.zip",
                "https://example.com/a.iso",
                "magnet:?xt=urn:btih:0123456789abcdef",
            ]
        );
    }
}
