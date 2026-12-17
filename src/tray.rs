//! Lightweight native Windows system tray icon (`Shell_NotifyIconW`) with context menu,
//! live hover tooltip, balloon notifications, and `WM_COPYDATA` single-instance payload receiver.

use fluxdl::app::prefs::Lang;

use crate::single_instance::LaunchPayload;

/// Events emitted by the system tray back to the main application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    NewTask,
    OpenPayload(LaunchPayload),
    ResumeAll,
    PauseAll,
    Quit,
}

/// Formats the localized tray hover tooltip from current download throughput and active count.
pub fn format_tray_tooltip(lang: Lang, down_speed: &str, num_active: u64) -> String {
    if num_active > 0 {
        match lang {
            Lang::ZhTw => format!("FluxDL · ↓ {down_speed} · {num_active} 個活動任務"),
            Lang::En => format!("FluxDL · ↓ {down_speed} · {num_active} active"),
        }
    } else {
        match lang {
            Lang::ZhTw => "FluxDL · 閒置".to_string(),
            Lang::En => "FluxDL · Idle".to_string(),
        }
    }
}

#[cfg(windows)]
pub use imp::SystemTray;

#[cfg(not(windows))]
pub struct SystemTray;

#[cfg(not(windows))]
impl SystemTray {
    pub fn spawn(
        _initial_lang: Lang,
        _on_action: impl Fn(TrayAction) + Send + Sync + 'static,
    ) -> Option<Self> {
        None
    }

    pub fn set_language(&self, _lang: Lang) {}

    pub fn set_tooltip(&self, _tip: &str) {}

    pub fn is_active(&self) -> bool {
        false
    }

    pub fn notify(&self, _title: &str, _body: &str, _is_error: bool) {}

    pub fn shutdown(self) {}
}

#[cfg(windows)]
mod imp {
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use fluxdl::app::prefs::Lang;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIIF_INFO, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, LoadIconW, MF_SEPARATOR,
        MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
        SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu,
        TranslateMessage, WM_APP, WM_COMMAND, WM_COPYDATA, WM_DESTROY, WM_LBUTTONDBLCLK,
        WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
    };

    use super::{TrayAction, format_tray_tooltip};
    use crate::single_instance::{
        COPYDATA_MAGIC, LaunchPayload, MAX_COPYDATA_BYTES, TRAY_WINDOW_CLASS, WAKE_MESSAGE_NAME,
    };

    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_NOTIFY: u32 = WM_APP + 2;
    const WM_TRAY_SHUTDOWN: u32 = WM_APP + 3;
    const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 4;

    const CMD_SHOW: usize = 1001;
    const CMD_NEW_TASK: usize = 1002;
    const CMD_RESUME_ALL: usize = 1003;
    const CMD_PAUSE_ALL: usize = 1004;
    const CMD_QUIT: usize = 1005;

    struct PendingNotification {
        title: String,
        body: String,
        is_error: bool,
    }

    struct SharedTrayState {
        hwnd: AtomicIsize,
        icon_active: AtomicBool,
        lang: AtomicU8,
        pending_notif: Mutex<Option<PendingNotification>>,
        last_tip: Mutex<String>,
        pending_tip: Mutex<Option<String>>,
        callback: Box<dyn Fn(TrayAction) + Send + Sync + 'static>,
        wake_msg: u32,
        taskbar_created_msg: u32,
        closed: AtomicBool,
    }

    static ACTIVE_STATE: Mutex<Option<Arc<SharedTrayState>>> = Mutex::new(None);

    /// Owns the hidden Windows message-loop thread driving the notification area icon.
    pub struct SystemTray {
        state: Arc<SharedTrayState>,
        thread: Option<JoinHandle<()>>,
    }

    impl SystemTray {
        pub fn spawn(
            initial_lang: Lang,
            on_action: impl Fn(TrayAction) + Send + Sync + 'static,
        ) -> Option<Self> {
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<bool>(1);

            let wake_msg = register_msg(WAKE_MESSAGE_NAME);
            let taskbar_created_msg = register_msg("TaskbarCreated");
            let initial_tip = format_tray_tooltip(initial_lang, "0 B/s", 0);

            let state = Arc::new(SharedTrayState {
                hwnd: AtomicIsize::new(0),
                icon_active: AtomicBool::new(false),
                lang: AtomicU8::new(encode_lang(initial_lang)),
                pending_notif: Mutex::new(None),
                last_tip: Mutex::new(initial_tip),
                pending_tip: Mutex::new(None),
                callback: Box::new(on_action),
                wake_msg,
                taskbar_created_msg,
                closed: AtomicBool::new(false),
            });

            if let Ok(mut slot) = ACTIVE_STATE.lock() {
                *slot = Some(Arc::clone(&state));
            }

            let thread_state = Arc::clone(&state);
            let handle = thread::Builder::new()
                .name("fluxdl-tray".into())
                .stack_size(512 * 1024)
                .spawn(move || run_tray_loop(thread_state, ready_tx))
                .ok()?;

            let ok = ready_rx.recv().unwrap_or(false);
            if !ok {
                let _ = handle.join();
                return None;
            }

            Some(Self {
                state,
                thread: Some(handle),
            })
        }

        pub fn set_language(&self, lang: Lang) {
            self.state.lang.store(encode_lang(lang), Ordering::Relaxed);
        }

        /// Updates the tray icon hover tooltip only when `tip` differs from the last applied text.
        pub fn set_tooltip(&self, tip: &str) {
            let changed = match self.state.last_tip.lock() {
                Ok(mut guard) => {
                    if guard.as_str() == tip {
                        false
                    } else {
                        guard.clear();
                        guard.push_str(tip);
                        true
                    }
                }
                Err(_) => false,
            };
            if !changed || !self.is_active() {
                return;
            }
            let hwnd = self.state.hwnd.load(Ordering::Acquire) as HWND;
            if hwnd.is_null() {
                return;
            }
            if let Ok(mut guard) = self.state.pending_tip.lock() {
                *guard = Some(tip.to_string());
            }
            // SAFETY: Posting custom WM_APP message to our own hidden tray window.
            unsafe {
                PostMessageW(hwnd, WM_TRAY_UPDATE_TIP, 0, 0);
            }
        }

        /// Returns `true` when the tray icon is actively registered with the Windows taskbar.
        pub fn is_active(&self) -> bool {
            self.state.icon_active.load(Ordering::Acquire)
        }

        pub fn notify(&self, title: &str, body: &str, is_error: bool) {
            if !self.is_active() {
                return;
            }
            let hwnd = self.state.hwnd.load(Ordering::Acquire) as HWND;
            if hwnd.is_null() {
                return;
            }
            if let Ok(mut guard) = self.state.pending_notif.lock() {
                *guard = Some(PendingNotification {
                    title: title.to_string(),
                    body: body.to_string(),
                    is_error,
                });
            }
            // SAFETY: Posting custom WM_APP message to our own hidden tray window.
            unsafe {
                PostMessageW(hwnd, WM_TRAY_NOTIFY, 0, 0);
            }
        }

        pub fn shutdown(mut self) {
            self.shutdown_inner();
        }

        fn shutdown_inner(&mut self) {
            if self.state.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            let hwnd = self.state.hwnd.load(Ordering::Acquire) as HWND;
            if !hwnd.is_null() {
                // SAFETY: Ask tray thread to remove the icon and exit its message loop cleanly.
                unsafe {
                    PostMessageW(hwnd, WM_TRAY_SHUTDOWN, 0, 0);
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
            if let Ok(mut slot) = ACTIVE_STATE.lock() {
                *slot = None;
            }
        }
    }

    impl Drop for SystemTray {
        fn drop(&mut self) {
            self.shutdown_inner();
        }
    }

    fn run_tray_loop(state: Arc<SharedTrayState>, ready_tx: std::sync::mpsc::SyncSender<bool>) {
        let class_name = to_wide(TRAY_WINDOW_CLASS);
        let title = to_wide("FluxDL Tray");

        // SAFETY: Standard Win32 hidden window registration and message loop.
        unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&raw const wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            );
            if hwnd.is_null() {
                let _ = ready_tx.send(false);
                return;
            }

            state.hwnd.store(hwnd as isize, Ordering::Release);
            let initial_tip = state
                .last_tip
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| "FluxDL".to_string());
            let added = add_tray_icon(hwnd, &initial_tip);
            state.icon_active.store(added, Ordering::Release);
            // Keep the message window running even if Shell_TrayWnd isn't ready yet (e.g. during
            // Windows login auto-start): TaskbarCreated will register the icon once Explorer starts,
            // and the window also handles single-instance wake-up & WM_COPYDATA forwarding.
            let _ = ready_tx.send(true);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }

            if state.icon_active.swap(false, Ordering::AcqRel) {
                remove_tray_icon(hwnd);
            }
            state.hwnd.store(0, Ordering::Release);
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state = ACTIVE_STATE.lock().ok().and_then(|g| g.clone());

        if let Some(ref st) = state {
            if st.wake_msg != 0 && msg == st.wake_msg {
                (st.callback)(TrayAction::ShowWindow);
                return 0;
            }
            if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
                let tip = st
                    .last_tip
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| "FluxDL".to_string());
                let added = unsafe { add_tray_icon(hwnd, &tip) };
                st.icon_active.store(added, Ordering::Release);
                return 0;
            }
        }

        match msg {
            WM_COPYDATA => {
                if lparam != 0
                    && let Some(ref st) = state
                {
                    // SAFETY: Windows guarantees `lparam` points to a valid `COPYDATASTRUCT`
                    // for the synchronous duration of `WM_COPYDATA`.
                    let cds = unsafe { &*(lparam as *const COPYDATASTRUCT) };
                    let len = cds.cbData as usize;
                    if cds.dwData == COPYDATA_MAGIC
                        && !cds.lpData.is_null()
                        && len > 0
                        && len <= MAX_COPYDATA_BYTES
                    {
                        let bytes =
                            unsafe { std::slice::from_raw_parts(cds.lpData.cast::<u8>(), len) };
                        if let Some(payload) = LaunchPayload::decode(bytes) {
                            (st.callback)(TrayAction::OpenPayload(payload));
                            return 1;
                        }
                    }
                }
                0
            }
            WM_TRAY_CALLBACK => {
                let mouse_msg = (lparam & 0xFFFF) as u32;
                match mouse_msg {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        if let Some(ref st) = state {
                            (st.callback)(TrayAction::ShowWindow);
                        }
                    }
                    WM_RBUTTONUP => {
                        if let Some(ref st) = state {
                            let lang = decode_lang(st.lang.load(Ordering::Relaxed));
                            unsafe {
                                show_context_menu(hwnd, lang);
                            }
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_COMMAND => {
                let cmd = wparam & 0xFFFF;
                if let Some(ref st) = state {
                    match cmd {
                        CMD_SHOW => (st.callback)(TrayAction::ShowWindow),
                        CMD_NEW_TASK => (st.callback)(TrayAction::NewTask),
                        CMD_RESUME_ALL => (st.callback)(TrayAction::ResumeAll),
                        CMD_PAUSE_ALL => (st.callback)(TrayAction::PauseAll),
                        CMD_QUIT => (st.callback)(TrayAction::Quit),
                        _ => {}
                    }
                }
                0
            }
            WM_TRAY_NOTIFY => {
                if let Some(ref st) = state
                    && let Ok(mut guard) = st.pending_notif.lock()
                    && let Some(notif) = guard.take()
                {
                    unsafe {
                        show_balloon(hwnd, &notif.title, &notif.body, notif.is_error);
                    }
                }
                0
            }
            WM_TRAY_UPDATE_TIP => {
                if let Some(ref st) = state
                    && let Ok(mut guard) = st.pending_tip.lock()
                    && let Some(tip) = guard.take()
                {
                    unsafe {
                        update_tray_tooltip(hwnd, &tip);
                    }
                }
                0
            }
            WM_TRAY_SHUTDOWN => {
                unsafe {
                    remove_tray_icon(hwnd);
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_DESTROY => {
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid
    }

    unsafe fn add_tray_icon(hwnd: HWND, tip: &str) -> bool {
        let mut nid = unsafe { base_nid(hwnd) };
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        let hinst = unsafe { GetModuleHandleW(ptr::null()) };
        // Load embedded Swiss icon resource ID 1 (MAKEINTRESOURCEW(1) from assets/fluxdl.rc).
        let icon = unsafe { LoadIconW(hinst, ptr::without_provenance::<u16>(1)) };
        nid.hIcon = if icon.is_null() {
            unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) }
        } else {
            icon
        };
        write_wide_buf(&mut nid.szTip, tip);
        unsafe { Shell_NotifyIconW(NIM_ADD, &raw const nid) != 0 }
    }

    unsafe fn update_tray_tooltip(hwnd: HWND, tip: &str) {
        let mut nid = unsafe { base_nid(hwnd) };
        nid.uFlags = NIF_TIP;
        write_wide_buf(&mut nid.szTip, tip);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
        }
    }

    unsafe fn remove_tray_icon(hwnd: HWND) {
        let nid = unsafe { base_nid(hwnd) };
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &raw const nid);
        }
    }

    unsafe fn show_balloon(hwnd: HWND, title: &str, body: &str, is_error: bool) {
        let mut nid = unsafe { base_nid(hwnd) };
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = if is_error { NIIF_ERROR } else { NIIF_INFO };
        write_wide_buf(&mut nid.szInfoTitle, title);
        write_wide_buf(&mut nid.szInfo, body);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
        }
    }

    unsafe fn show_context_menu(hwnd: HWND, lang: Lang) {
        let hmenu = unsafe { CreatePopupMenu() };
        if hmenu.is_null() {
            return;
        }

        let (lbl_show, lbl_new, lbl_resume, lbl_pause, lbl_quit) = match lang {
            Lang::ZhTw => (
                "顯示 FluxDL",
                "新建任務…",
                "全部開始",
                "全部暫停",
                "退出 FluxDL",
            ),
            Lang::En => (
                "Show FluxDL",
                "New Task…",
                "Resume All",
                "Pause All",
                "Quit FluxDL",
            ),
        };

        let w_show = to_wide(lbl_show);
        let w_new = to_wide(lbl_new);
        let w_resume = to_wide(lbl_resume);
        let w_pause = to_wide(lbl_pause);
        let w_quit = to_wide(lbl_quit);

        unsafe {
            AppendMenuW(hmenu, MF_STRING, CMD_SHOW, w_show.as_ptr());
            AppendMenuW(hmenu, MF_STRING, CMD_NEW_TASK, w_new.as_ptr());
            AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(hmenu, MF_STRING, CMD_RESUME_ALL, w_resume.as_ptr());
            AppendMenuW(hmenu, MF_STRING, CMD_PAUSE_ALL, w_pause.as_ptr());
            AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(hmenu, MF_STRING, CMD_QUIT, w_quit.as_ptr());

            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&raw mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(
                hmenu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                ptr::null(),
            );
            DestroyMenu(hmenu);
        }
    }

    fn register_msg(name: &str) -> u32 {
        let wide = to_wide(name);
        // SAFETY: Valid NUL-terminated UTF-16 message name.
        unsafe { RegisterWindowMessageW(wide.as_ptr()) }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn write_wide_buf(buf: &mut [u16], text: &str) {
        buf.fill(0);
        if buf.is_empty() {
            return;
        }
        let max_len = buf.len() - 1;
        for (dst, ch) in buf.iter_mut().take(max_len).zip(text.encode_utf16()) {
            *dst = ch;
        }
    }

    fn encode_lang(lang: Lang) -> u8 {
        match lang {
            Lang::ZhTw => 0,
            Lang::En => 1,
        }
    }

    fn decode_lang(v: u8) -> Lang {
        if v == 1 { Lang::En } else { Lang::ZhTw }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_tooltip_formats_active_and_idle_in_both_languages() {
        assert_eq!(
            format_tray_tooltip(Lang::ZhTw, "12.4 MB/s", 2),
            "FluxDL · ↓ 12.4 MB/s · 2 個活動任務"
        );
        assert_eq!(format_tray_tooltip(Lang::ZhTw, "0 B/s", 0), "FluxDL · 閒置");
        assert_eq!(
            format_tray_tooltip(Lang::En, "5.2 MB/s", 1),
            "FluxDL · ↓ 5.2 MB/s · 1 active"
        );
        assert_eq!(format_tray_tooltip(Lang::En, "0 B/s", 0), "FluxDL · Idle");
    }
}
