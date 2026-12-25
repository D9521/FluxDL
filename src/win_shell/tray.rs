//! Lightweight native Windows system tray icon (`Shell_NotifyIconW`) with context menu,
//! live hover tooltip, balloon notifications, and `WM_COPYDATA` single-instance payload receiver.

use fluxdl::app::prefs::Lang;

use super::single_instance::LaunchPayload;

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
#[must_use]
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
    #[must_use]
    pub fn spawn(
        _initial_lang: Lang,
        _on_action: impl Fn(TrayAction) + Send + Sync + 'static,
    ) -> Option<Self> {
        None
    }

    pub fn set_language(&self, _lang: Lang) {}

    pub fn set_tooltip(&self, _tip: &str) {}

    #[must_use]
    pub fn is_active(&self) -> bool {
        false
    }

    pub fn notify(&self, _title: &str, _body: &str, _is_error: bool) {}

    pub fn shutdown(self) {}
}

#[cfg(windows)]
mod imp {
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, Ordering};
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
        DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, IsWindow, LoadIconW,
        MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_COMMAND, WM_COPYDATA,
        WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW,
        WS_OVERLAPPED,
    };

    use super::{TrayAction, format_tray_tooltip};
    use crate::win_shell::single_instance::{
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

    const MAX_QUEUED_NOTIFS: usize = 16;

    struct PendingNotification {
        title: String,
        body: String,
        is_error: bool,
    }

    struct SharedTrayState {
        hwnd: AtomicPtr<c_void>,
        icon_active: AtomicBool,
        lang: AtomicU8,
        pending_notifs: Mutex<VecDeque<PendingNotification>>,
        last_tip: Mutex<String>,
        pending_tip: Mutex<Option<String>>,
        callback: Box<dyn Fn(TrayAction) + Send + Sync + 'static>,
        wake_msg: u32,
        taskbar_created_msg: u32,
        closed: AtomicBool,
    }

    static ACTIVE_STATE: Mutex<Option<Arc<SharedTrayState>>> = Mutex::new(None);

    fn clear_active_state() {
        if let Ok(mut slot) = ACTIVE_STATE.lock() {
            *slot = None;
        }
    }

    /// Owns the hidden Windows message-loop thread driving the notification area icon.
    pub struct SystemTray {
        state: Arc<SharedTrayState>,
        thread: Option<JoinHandle<()>>,
    }

    impl SystemTray {
        #[must_use]
        pub fn spawn(
            initial_lang: Lang,
            on_action: impl Fn(TrayAction) + Send + Sync + 'static,
        ) -> Option<Self> {
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<bool>(1);

            let wake_msg = register_msg(WAKE_MESSAGE_NAME);
            let taskbar_created_msg = register_msg("TaskbarCreated");
            let initial_tip = format_tray_tooltip(initial_lang, "0 B/s", 0);

            let state = Arc::new(SharedTrayState {
                hwnd: AtomicPtr::new(ptr::null_mut()),
                icon_active: AtomicBool::new(false),
                lang: AtomicU8::new(encode_lang(initial_lang)),
                pending_notifs: Mutex::new(VecDeque::new()),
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
            let Ok(handle) = thread::Builder::new()
                .name("fluxdl-tray".into())
                .stack_size(512 * 1024)
                .spawn(move || run_tray_loop(&thread_state, &ready_tx))
            else {
                clear_active_state();
                return None;
            };

            let ok = ready_rx.recv().unwrap_or(false);
            if !ok {
                if let Err(err) = handle.join() {
                    fluxdl::logging::error(&format!("tray thread failed during startup: {err:?}"));
                }
                clear_active_state();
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
            let hwnd: HWND = self.state.hwnd.load(Ordering::Acquire);
            if hwnd.is_null() {
                return;
            }
            if let Ok(mut guard) = self.state.pending_tip.lock() {
                *guard = Some(tip.to_string());
            }
            // SAFETY: Posting custom WM_APP message to our own hidden tray window.
            #[expect(unsafe_code, reason = "PostMessageW schedules tray tooltip update")]
            unsafe {
                PostMessageW(hwnd, WM_TRAY_UPDATE_TIP, 0, 0);
            }
        }

        /// Returns `true` when the tray icon is actively registered with the Windows taskbar.
        #[must_use]
        pub fn is_active(&self) -> bool {
            self.state.icon_active.load(Ordering::Acquire)
        }

        pub fn notify(&self, title: &str, body: &str, is_error: bool) {
            if !self.is_active() {
                return;
            }
            let hwnd: HWND = self.state.hwnd.load(Ordering::Acquire);
            if hwnd.is_null() {
                return;
            }
            if let Ok(mut queue) = self.state.pending_notifs.lock() {
                if queue.len() >= MAX_QUEUED_NOTIFS {
                    queue.pop_front();
                }
                queue.push_back(PendingNotification {
                    title: title.to_string(),
                    body: body.to_string(),
                    is_error,
                });
            }
            // SAFETY: Posting custom WM_APP message to our own hidden tray window.
            #[expect(
                unsafe_code,
                reason = "PostMessageW schedules tray balloon notification"
            )]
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
            let hwnd: HWND = self.state.hwnd.load(Ordering::Acquire);
            let posted = if hwnd.is_null() {
                false
            } else {
                // SAFETY: Ask tray thread to remove the icon and exit its message loop cleanly.
                #[expect(unsafe_code, reason = "PostMessageW requests tray shutdown")]
                let ok = unsafe { PostMessageW(hwnd, WM_TRAY_SHUTDOWN, 0, 0) };
                ok != 0
            };

            // Never self-join or block forever if the tray thread could not be signalled.
            if let Some(handle) = self.thread.take()
                && posted
                && thread::current().id() != handle.thread().id()
                && let Err(err) = handle.join()
            {
                fluxdl::logging::error(&format!("tray thread panicked during shutdown: {err:?}"));
            }
            clear_active_state();
        }
    }

    impl Drop for SystemTray {
        fn drop(&mut self) {
            self.shutdown_inner();
        }
    }

    fn run_tray_loop(state: &Arc<SharedTrayState>, ready_tx: &std::sync::mpsc::SyncSender<bool>) {
        let Some(hwnd) = create_hidden_tray_window() else {
            if ready_tx.send(false).is_err() {
                // Caller already dropped receiver.
            }
            return;
        };

        state.hwnd.store(hwnd, Ordering::Release);
        let initial_tip = state
            .last_tip
            .lock()
            .map_or_else(|_| "FluxDL".to_string(), |g| g.clone());
        // SAFETY: `hwnd` is a valid hidden window created on this thread.
        #[expect(
            unsafe_code,
            reason = "register tray icon on newly created hidden HWND"
        )]
        let added = unsafe { add_tray_icon(hwnd, &initial_tip) };
        state.icon_active.store(added, Ordering::Release);

        // Keep the message window running even if Shell_TrayWnd isn't ready yet (e.g. during
        // Windows login auto-start): TaskbarCreated will register the icon once Explorer starts,
        // and the window also handles single-instance wake-up & WM_COPYDATA forwarding.
        if ready_tx.send(true).is_err() {
            // Caller dropped receiver before loop started.
        }

        // SAFETY: Standard Win32 message loop for this thread's hidden window.
        #[expect(unsafe_code, reason = "Win32 message loop and post-exit HWND cleanup")]
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&raw mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }

            if IsWindow(hwnd) != 0 {
                if state.icon_active.swap(false, Ordering::AcqRel) {
                    remove_tray_icon(hwnd);
                }
                DestroyWindow(hwnd);
            }
            state.hwnd.store(ptr::null_mut(), Ordering::Release);
        }
    }

    fn create_hidden_tray_window() -> Option<HWND> {
        let class_name = to_wide(TRAY_WINDOW_CLASS);
        let title = to_wide("FluxDL Tray");

        // SAFETY: Registers a window class and creates a hidden message-only top-level window
        // owned by the current thread.
        #[expect(
            unsafe_code,
            reason = "RegisterClassW and CreateWindowExW for hidden tray HWND"
        )]
        let hwnd = unsafe {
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

            CreateWindowExW(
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
            )
        };
        (!hwnd.is_null()).then_some(hwnd)
    }

    #[expect(unsafe_code, reason = "Win32 WNDPROC extern system callback")]
    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // Never allow a Rust panic to unwind across the `extern "system"` Win32 FFI boundary.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            dispatch_tray_message(hwnd, msg, wparam, lparam)
        }));
        result.unwrap_or(0)
    }

    fn dispatch_tray_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let state = ACTIVE_STATE.lock().ok().and_then(|g| g.clone());

        if let Some(ref st) = state {
            if st.wake_msg != 0 && msg == st.wake_msg {
                (st.callback)(TrayAction::ShowWindow);
                return 0;
            }
            if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
                handle_taskbar_created(hwnd, st);
                return 0;
            }
        }

        match msg {
            WM_COPYDATA => handle_copydata(state.as_deref(), lparam),
            WM_TRAY_CALLBACK => {
                handle_tray_callback(hwnd, state.as_deref(), lparam);
                0
            }
            WM_COMMAND => {
                handle_tray_command(state.as_deref(), wparam);
                0
            }
            WM_TRAY_NOTIFY => {
                handle_tray_notify(hwnd, state.as_deref());
                0
            }
            WM_TRAY_UPDATE_TIP => {
                handle_update_tip(hwnd, state.as_deref());
                0
            }
            WM_TRAY_SHUTDOWN => {
                handle_tray_shutdown(hwnd, state.as_deref());
                0
            }
            WM_DESTROY => {
                // SAFETY: Exiting the tray thread's GetMessageW loop on window destruction.
                #[expect(unsafe_code, reason = "PostQuitMessage terminates tray message loop")]
                unsafe {
                    PostQuitMessage(0);
                }
                0
            }
            _ => {
                // SAFETY: Standard Win32 default window procedure delegation.
                #[expect(unsafe_code, reason = "DefWindowProcW default Win32 message handling")]
                unsafe {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
        }
    }

    fn handle_taskbar_created(hwnd: HWND, st: &SharedTrayState) {
        let tip = st
            .last_tip
            .lock()
            .map_or_else(|_| "FluxDL".to_string(), |g| g.clone());
        // SAFETY: `hwnd` is our active tray window on the tray thread.
        #[expect(unsafe_code, reason = "re-register tray icon after Explorer restarts")]
        let added = unsafe { add_tray_icon(hwnd, &tip) };
        st.icon_active.store(added, Ordering::Release);
    }

    fn handle_copydata(state: Option<&SharedTrayState>, lparam: LPARAM) -> LRESULT {
        let (Some(st), true) = (state, lparam != 0) else {
            return 0;
        };
        // SAFETY: Windows guarantees `lparam` points to a valid `COPYDATASTRUCT` for the
        // synchronous duration of `WM_COPYDATA`, and `lpData` is readable for `cbData` bytes.
        #[expect(unsafe_code, reason = "read COPYDATASTRUCT payload from WM_COPYDATA")]
        let payload = unsafe {
            let cds = &*(lparam as *const COPYDATASTRUCT);
            let len = cds.cbData as usize;
            if cds.dwData != COPYDATA_MAGIC
                || cds.lpData.is_null()
                || len == 0
                || len > MAX_COPYDATA_BYTES
            {
                return 0;
            }
            let bytes = std::slice::from_raw_parts(cds.lpData.cast::<u8>(), len);
            LaunchPayload::decode(bytes)
        };
        let Some(payload) = payload else {
            return 0;
        };
        (st.callback)(TrayAction::OpenPayload(payload));
        1
    }

    fn handle_tray_callback(hwnd: HWND, state: Option<&SharedTrayState>, lparam: LPARAM) {
        let Some(st) = state else {
            return;
        };
        let Ok(mouse_msg) = u32::try_from(lparam & 0xFFFF) else {
            return;
        };
        match mouse_msg {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => (st.callback)(TrayAction::ShowWindow),
            WM_RBUTTONUP => {
                let lang = decode_lang(st.lang.load(Ordering::Relaxed));
                // SAFETY: `hwnd` is our active tray window on the tray thread.
                #[expect(unsafe_code, reason = "display Win32 tray context menu")]
                unsafe {
                    show_context_menu(hwnd, lang);
                }
            }
            _ => {}
        }
    }

    fn handle_tray_command(state: Option<&SharedTrayState>, wparam: WPARAM) {
        let Some(st) = state else {
            return;
        };
        match wparam & 0xFFFF {
            CMD_SHOW => (st.callback)(TrayAction::ShowWindow),
            CMD_NEW_TASK => (st.callback)(TrayAction::NewTask),
            CMD_RESUME_ALL => (st.callback)(TrayAction::ResumeAll),
            CMD_PAUSE_ALL => (st.callback)(TrayAction::PauseAll),
            CMD_QUIT => (st.callback)(TrayAction::Quit),
            _ => {}
        }
    }

    fn handle_tray_notify(hwnd: HWND, state: Option<&SharedTrayState>) {
        let Some(st) = state else {
            return;
        };
        // Drain notifications into a local Vec and drop the lock BEFORE blocking Shell IPC.
        let batch: Vec<PendingNotification> = st
            .pending_notifs
            .lock()
            .map_or_else(|_| Vec::new(), |mut q| q.drain(..).collect());
        for notif in batch {
            // SAFETY: `hwnd` is our active tray window on the tray thread.
            #[expect(unsafe_code, reason = "display Win32 tray balloon notification")]
            unsafe {
                show_balloon(hwnd, &notif.title, &notif.body, notif.is_error);
            }
        }
    }

    fn handle_update_tip(hwnd: HWND, state: Option<&SharedTrayState>) {
        let Some(st) = state else {
            return;
        };
        // Release the mutex BEFORE calling blocking `Shell_NotifyIconW`.
        let tip = st.pending_tip.lock().ok().and_then(|mut g| g.take());
        if let Some(tip) = tip {
            // SAFETY: `hwnd` is our active tray window on the tray thread.
            #[expect(unsafe_code, reason = "update Win32 tray icon hover tooltip")]
            unsafe {
                update_tray_tooltip(hwnd, &tip);
            }
        }
    }

    fn handle_tray_shutdown(hwnd: HWND, state: Option<&SharedTrayState>) {
        if let Some(st) = state {
            st.icon_active.store(false, Ordering::Release);
            st.hwnd.store(ptr::null_mut(), Ordering::Release);
        }
        // SAFETY: `hwnd` is our tray window on the tray thread; remove icon before destroying it.
        #[expect(unsafe_code, reason = "remove tray icon and destroy hidden tray HWND")]
        unsafe {
            remove_tray_icon(hwnd);
            DestroyWindow(hwnd);
        }
    }

    /// # Safety
    /// `hwnd` must be a valid window handle owned by the calling thread.
    #[expect(
        unsafe_code,
        reason = "zero-initialize Win32 NOTIFYICONDATAW POD struct"
    )]
    unsafe fn base_nid(hwnd: HWND) -> NOTIFYICONDATAW {
        // SAFETY: `NOTIFYICONDATAW` is a plain POD C struct.
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = u32::try_from(size_of::<NOTIFYICONDATAW>()).unwrap_or(0);
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid
    }

    /// # Safety
    /// `hwnd` must be a valid window handle owned by the calling thread.
    #[expect(unsafe_code, reason = "register tray icon via Shell_NotifyIconW")]
    unsafe fn add_tray_icon(hwnd: HWND, tip: &str) -> bool {
        // SAFETY: Caller guarantees `hwnd` is a valid window owned by this thread.
        unsafe {
            let mut nid = base_nid(hwnd);
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_CALLBACK;
            let hinst = GetModuleHandleW(ptr::null());
            // Load embedded Swiss icon resource ID 1 (MAKEINTRESOURCEW(1) from assets/fluxdl.rc).
            let icon = LoadIconW(hinst, ptr::without_provenance::<u16>(1));
            nid.hIcon = if icon.is_null() {
                LoadIconW(ptr::null_mut(), IDI_APPLICATION)
            } else {
                icon
            };
            write_wide_buf(&mut nid.szTip, tip);
            Shell_NotifyIconW(NIM_ADD, &raw const nid) != 0
        }
    }

    /// # Safety
    /// `hwnd` must be a valid window handle owned by the calling thread.
    #[expect(unsafe_code, reason = "update tray tooltip via Shell_NotifyIconW")]
    unsafe fn update_tray_tooltip(hwnd: HWND, tip: &str) {
        // SAFETY: Caller guarantees `hwnd` is valid.
        unsafe {
            let mut nid = base_nid(hwnd);
            nid.uFlags = NIF_TIP;
            write_wide_buf(&mut nid.szTip, tip);
            Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
        }
    }

    /// # Safety
    /// `hwnd` must be a valid window handle owned by the calling thread.
    #[expect(unsafe_code, reason = "remove tray icon via Shell_NotifyIconW")]
    unsafe fn remove_tray_icon(hwnd: HWND) {
        // SAFETY: Caller guarantees `hwnd` is valid.
        unsafe {
            let nid = base_nid(hwnd);
            Shell_NotifyIconW(NIM_DELETE, &raw const nid);
        }
    }

    /// # Safety
    /// `hwnd` must be a valid window handle owned by the calling thread.
    #[expect(unsafe_code, reason = "show tray balloon via Shell_NotifyIconW")]
    unsafe fn show_balloon(hwnd: HWND, title: &str, body: &str, is_error: bool) {
        // SAFETY: Caller guarantees `hwnd` is valid.
        unsafe {
            let mut nid = base_nid(hwnd);
            nid.uFlags = NIF_INFO;
            nid.dwInfoFlags = if is_error { NIIF_ERROR } else { NIIF_INFO };
            write_wide_buf(&mut nid.szInfoTitle, title);
            write_wide_buf(&mut nid.szInfo, body);
            Shell_NotifyIconW(NIM_MODIFY, &raw const nid);
        }
    }

    /// # Safety
    /// `hwnd` must be a valid window handle owned by the calling thread.
    #[expect(
        unsafe_code,
        reason = "create and track native Win32 popup context menu"
    )]
    unsafe fn show_context_menu(hwnd: HWND, lang: Lang) {
        // SAFETY: Caller guarantees `hwnd` is valid on the calling thread.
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

        // SAFETY: All label buffers are NUL-terminated UTF-16 and live across `AppendMenuW`;
        // `hmenu` is destroyed unconditionally after `TrackPopupMenu`.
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
            // Required by Microsoft Shell docs so future tray context menus dismiss cleanly.
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(hmenu);
        }
    }

    fn register_msg(name: &str) -> u32 {
        let wide = to_wide(name);
        // SAFETY: Valid NUL-terminated UTF-16 message name.
        #[expect(unsafe_code, reason = "RegisterWindowMessageW Win32 FFI call")]
        unsafe {
            RegisterWindowMessageW(wide.as_ptr())
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn write_wide_buf(buf: &mut [u16], text: &str) {
        buf.fill(0);
        let max_len = buf.len().saturating_sub(1);
        if max_len == 0 {
            return;
        }
        let mut pos = 0usize;
        let mut units = [0u16; 2];
        for ch in text.chars() {
            let encoded = ch.encode_utf16(&mut units);
            if pos + encoded.len() > max_len {
                break;
            }
            if let Some(dst) = buf.get_mut(pos..pos + encoded.len()) {
                dst.copy_from_slice(encoded);
                pos += encoded.len();
            }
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

    #[cfg(windows)]
    #[test]
    fn write_wide_buf_never_splits_surrogate_pairs() {
        let mut buf = [0u16; 4]; // max 3 UTF-16 units + NUL
        // 'a' (1 unit) + 'b' (1 unit) + '🚀' (2 units) -> must stop before '🚀' instead of writing lone high surrogate.
        imp::write_wide_buf(&mut buf, "ab🚀");
        assert_eq!(buf, [u16::from(b'a'), u16::from(b'b'), 0, 0]);
    }
}
