//! OS clipboard access and download URL extraction helpers.

/// Copies UTF-8 text to the OS clipboard.
#[must_use]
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
#[must_use]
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

/// Returns the OS clipboard change sequence counter without opening/locking the clipboard.
#[must_use]
pub fn clipboard_sequence_number() -> Option<u32> {
    #[cfg(windows)]
    {
        Some(win_clipboard::sequence_number())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Extracts downloadable URLs (`http://`, `https://`, `ftp://`, `magnet:?`) from raw clipboard text.
///
/// Returns `Some(joined)` only when every non-empty line is a supported link so random prose is ignored.
#[must_use]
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
    (!urls.is_empty()).then(|| urls.join("\n"))
}

/// Returns `true` if `s` is a single supported download URL (`http://`, `https://`, `ftp://`, `magnet:?`)
/// without embedded whitespace or control characters.
#[must_use]
pub fn is_download_url(s: &str) -> bool {
    const PREFIXES: [(&str, usize); 4] = [
        ("http://", 7),
        ("https://", 8),
        ("ftp://", 6),
        ("magnet:?", 10),
    ];
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    PREFIXES.iter().any(|&(prefix, min_len)| {
        s.len() > min_len
            && s.as_bytes()
                .get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
    })
}

#[cfg(windows)]
mod win_clipboard {
    use std::ffi::c_void;
    use std::ptr;

    use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };

    const CF_UNICODETEXT: u32 = 13;
    const MAX_CLIPBOARD_UNITS: usize = 65_536;

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Option<Self> {
            // SAFETY: Passing NULL opens the clipboard associated with the current task.
            #[expect(unsafe_code, reason = "OpenClipboard Win32 FFI call")]
            let ok = unsafe { OpenClipboard(ptr::null_mut()) };
            (ok != 0).then_some(Self)
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Paired 1:1 with a successful `OpenClipboard` on this thread.
            #[expect(unsafe_code, reason = "CloseClipboard balances OpenClipboard")]
            unsafe {
                CloseClipboard();
            }
        }
    }

    struct GlobalMemGuard {
        handle: HGLOBAL,
        owned: bool,
    }

    impl GlobalMemGuard {
        fn alloc(byte_len: usize) -> Option<Self> {
            // SAFETY: Standard Win32 GMEM_MOVEABLE allocation.
            #[expect(unsafe_code, reason = "GlobalAlloc Win32 FFI call")]
            let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
            (!handle.is_null()).then_some(Self {
                handle,
                owned: true,
            })
        }

        fn into_os_ownership(mut self) {
            self.owned = false;
        }
    }

    impl Drop for GlobalMemGuard {
        fn drop(&mut self) {
            if self.owned {
                // SAFETY: `self.handle` was allocated by `GlobalAlloc` and not transferred to the OS.
                #[expect(unsafe_code, reason = "GlobalFree releases unowned clipboard buffer")]
                unsafe {
                    GlobalFree(self.handle);
                }
            }
        }
    }

    struct GlobalLockGuard {
        handle: HGLOBAL,
        ptr: *mut c_void,
    }

    impl GlobalLockGuard {
        fn lock(handle: HGLOBAL) -> Option<Self> {
            // SAFETY: `handle` is a valid HGLOBAL obtained from `GlobalAlloc` or `GetClipboardData`.
            #[expect(unsafe_code, reason = "GlobalLock Win32 FFI call")]
            let ptr = unsafe { GlobalLock(handle) };
            (!ptr.is_null()).then_some(Self { handle, ptr })
        }
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: Paired 1:1 with a successful `GlobalLock` on `self.handle`.
            #[expect(unsafe_code, reason = "GlobalUnlock balances GlobalLock")]
            unsafe {
                GlobalUnlock(self.handle);
            }
        }
    }

    pub fn sequence_number() -> u32 {
        // SAFETY: Read-only Win32 query returning the monotonic clipboard sequence number.
        #[expect(
            unsafe_code,
            reason = "GetClipboardSequenceNumber avoids locking clipboard when unchanged"
        )]
        unsafe {
            GetClipboardSequenceNumber()
        }
    }

    pub fn set_text(text: &str) -> bool {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let Some(byte_len) = wide.len().checked_mul(size_of::<u16>()) else {
            return false;
        };

        let Some(_clip) = ClipboardGuard::open() else {
            return false;
        };

        // SAFETY: Clipboard is currently open on this thread.
        #[expect(unsafe_code, reason = "EmptyClipboard Win32 FFI call")]
        if unsafe { EmptyClipboard() } == 0 {
            return false;
        }

        let Some(mem) = GlobalMemGuard::alloc(byte_len) else {
            return false;
        };

        {
            let Some(locked) = GlobalLockGuard::lock(mem.handle) else {
                return false;
            };
            // SAFETY: `locked.ptr` points to at least `byte_len == wide.len() * 2` writable bytes
            // and does not overlap `wide`.
            #[expect(
                unsafe_code,
                reason = "copy UTF-16 text into locked Win32 global memory buffer"
            )]
            unsafe {
                ptr::copy_nonoverlapping(wide.as_ptr(), locked.ptr.cast::<u16>(), wide.len());
            }
            // `locked` drops here, calling `GlobalUnlock` before `SetClipboardData`.
        }

        // SAFETY: Clipboard is open and `mem.handle` is unlocked `GMEM_MOVEABLE` memory.
        #[expect(unsafe_code, reason = "SetClipboardData Win32 FFI call")]
        let res = unsafe { SetClipboardData(CF_UNICODETEXT, mem.handle) };
        if res.is_null() {
            return false;
        }
        // Ownership of `mem.handle` transfers to Windows once `SetClipboardData` succeeds.
        mem.into_os_ownership();
        true
    }

    pub fn get_text() -> Option<String> {
        let _clip = ClipboardGuard::open()?;

        // SAFETY: Clipboard is open on this thread.
        #[expect(unsafe_code, reason = "GetClipboardData Win32 FFI call")]
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return None;
        }

        // Query actual allocated byte size first so malformed / non-NUL-terminated blocks
        // can never be read past their allocation boundary.
        // SAFETY: `handle` is a valid non-null clipboard HGLOBAL while the clipboard is open.
        #[expect(unsafe_code, reason = "GlobalSize bounds clipboard UTF-16 read")]
        let byte_size = unsafe { GlobalSize(handle) };
        let max_units = (byte_size / size_of::<u16>()).min(MAX_CLIPBOARD_UNITS);
        if max_units == 0 {
            return Some(String::new());
        }

        let locked = GlobalLockGuard::lock(handle)?;

        // SAFETY: `locked.ptr` is locked for at least `max_units * 2` bytes (`GlobalSize` bound),
        // and `GlobalAlloc` guarantees at least 8-byte alignment (>= align_of::<u16>()).
        #[expect(
            unsafe_code,
            reason = "create bounded slice over locked CF_UNICODETEXT clipboard buffer"
        )]
        let bounded = unsafe { std::slice::from_raw_parts(locked.ptr.cast::<u16>(), max_units) };
        let len = bounded
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(max_units);
        let text = String::from_utf16_lossy(bounded.get(..len).unwrap_or(&[]));
        Some(text)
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
        assert!(!is_download_url("https://example.com/a\nb"));
        assert!(!is_download_url("https://example.com/a\0b"));
    }
}
