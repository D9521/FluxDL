//! Zero-dependency Windows `ITaskbarList3` COM taskbar progress indicator.

use std::cell::RefCell;

use fluxdl::app::event::{TaskState, TaskView};

/// Overall download progress visual state projected onto the Windows taskbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskbarProgressState {
    #[default]
    NoProgress,
    Normal {
        completed: u64,
        total: u64,
    },
    Paused {
        completed: u64,
        total: u64,
    },
    Error {
        completed: u64,
        total: u64,
    },
}

/// Computes the aggregate taskbar progress state from the current non-completed task list.
#[must_use]
pub fn compute_taskbar_progress(tasks: &[TaskView]) -> TaskbarProgressState {
    if tasks.is_empty() {
        return TaskbarProgressState::NoProgress;
    }

    let has_active = tasks
        .iter()
        .any(|t| matches!(t.state, TaskState::Active | TaskState::Waiting));
    let has_error = tasks.iter().any(|t| t.state == TaskState::Error);
    let has_paused = tasks.iter().any(|t| t.state == TaskState::Paused);

    if !has_active && !has_error && !has_paused {
        return TaskbarProgressState::NoProgress;
    }

    let (completed, total) = aggregate_progress(tasks);

    if has_active {
        TaskbarProgressState::Normal { completed, total }
    } else if has_error {
        TaskbarProgressState::Error {
            completed: completed.max(1),
            total: total.max(1),
        }
    } else {
        TaskbarProgressState::Paused {
            completed: completed.max(1),
            total: total.max(1),
        }
    }
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "average progress is bounded to [0.0, 1.0] and scaled to [0, 1000] permille"
)]
fn aggregate_progress(tasks: &[TaskView]) -> (u64, u64) {
    let mut sum_completed: u64 = 0;
    let mut sum_total: u64 = 0;
    for t in tasks {
        if t.total_bytes > 0 {
            sum_completed = sum_completed.saturating_add(t.completed_bytes.min(t.total_bytes));
            sum_total = sum_total.saturating_add(t.total_bytes);
        }
    }
    if sum_total > 0 {
        return (sum_completed, sum_total);
    }

    // Fall back to average normalized progress when aria2 hasn't learned total lengths yet.
    // Guard against non-finite values so a single NaN cannot poison the taskbar bar.
    let sum: f64 = tasks
        .iter()
        .map(|t| {
            if t.progress.is_finite() {
                f64::from(t.progress.clamp(0.0, 1.0))
            } else {
                0.0
            }
        })
        .sum();
    let avg = (sum / (tasks.len() as f64)).clamp(0.0, 1.0);
    let completed = (avg * 1000.0).round() as u64;
    (completed, 1000)
}

#[cfg(windows)]
pub use imp::TaskbarProgress;

thread_local! {
    static UI_TASKBAR: RefCell<TaskbarProgress> = RefCell::new(TaskbarProgress::new());
}

/// Attaches the UI-thread taskbar progress controller to the active `MainWindow`.
pub fn attach_ui_thread_window() {
    UI_TASKBAR.with(|tb| {
        // Use `try_borrow_mut` because STA COM calls can pump the Windows message loop re-entrantly.
        if let Ok(mut guard) = tb.try_borrow_mut() {
            guard.attach_current_thread_window();
        }
    });
}

/// Updates the taskbar progress indicator from the UI thread.
pub fn update_ui_thread(state: TaskbarProgressState) {
    UI_TASKBAR.with(|tb| {
        if let Ok(mut guard) = tb.try_borrow_mut() {
            guard.update(state);
        }
    });
}

/// Clears taskbar progress and detaches the current HWND before hiding/tearing down the window.
pub fn clear_ui_thread() {
    UI_TASKBAR.with(|tb| {
        if let Ok(mut guard) = tb.try_borrow_mut() {
            guard.clear();
        }
    });
}

/// Returns the active top-level `MainWindow` HWND created on the current UI thread.
#[cfg(windows)]
pub fn current_thread_main_hwnd() -> windows_sys::Win32::Foundation::HWND {
    imp::find_current_thread_main_hwnd()
}

#[cfg(not(windows))]
#[derive(Default)]
pub struct TaskbarProgress;

#[cfg(not(windows))]
impl TaskbarProgress {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    pub fn attach_current_thread_window(&mut self) {}

    pub fn update(&mut self, _state: TaskbarProgressState) {}

    pub fn clear(&mut self) {}
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::ptr;

    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GetParent, GetWindowTextW, IsWindow,
    };

    use super::TaskbarProgressState;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;

    const TBPF_NOPROGRESS: u32 = 0x0;
    const TBPF_NORMAL: u32 = 0x2;
    const TBPF_ERROR: u32 = 0x4;
    const TBPF_PAUSED: u32 = 0x8;

    const WINDOW_TITLE_UTF16: [u16; 6] = [
        b'F' as u16,
        b'l' as u16,
        b'u' as u16,
        b'x' as u16,
        b'D' as u16,
        b'L' as u16,
    ];

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    static CLSID_TASKBAR_LIST: Guid = Guid {
        data1: 0x56FD_F344,
        data2: 0xFD6D,
        data3: 0x11D0,
        data4: [0x95, 0x8A, 0x00, 0x60, 0x97, 0xC9, 0xA0, 0x90],
    };

    static IID_ITASKBAR_LIST3: Guid = Guid {
        data1: 0xEA1A_FB91,
        data2: 0x9E28,
        data3: 0x4B86,
        data4: [0x90, 0xE9, 0x9E, 0x9F, 0x8A, 0x5E, 0xEF, 0xAF],
    };

    #[repr(C)]
    struct ITaskbarList3Vtbl {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        hr_init: unsafe extern "system" fn(*mut c_void) -> i32,
        add_tab: usize,
        delete_tab: usize,
        activate_tab: usize,
        set_active_alt: usize,
        mark_fullscreen_window: usize,
        set_progress_value: unsafe extern "system" fn(*mut c_void, HWND, u64, u64) -> i32,
        set_progress_state: unsafe extern "system" fn(*mut c_void, HWND, u32) -> i32,
    }

    #[repr(C)]
    struct ITaskbarList3 {
        lp_vtbl: *const ITaskbarList3Vtbl,
    }

    #[link(name = "ole32")]
    #[expect(unsafe_code, reason = "ole32 COM FFI declarations for ITaskbarList3")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoUninitialize();
    }

    /// UI-thread-bound wrapper around Win32 `ITaskbarList3`.
    pub struct TaskbarProgress {
        com_obj: *mut ITaskbarList3,
        com_initialized_here: bool,
        hwnd: HWND,
        last_state: TaskbarProgressState,
    }

    impl Default for TaskbarProgress {
        fn default() -> Self {
            Self::new()
        }
    }

    impl TaskbarProgress {
        #[must_use]
        pub fn new() -> Self {
            Self {
                com_obj: ptr::null_mut(),
                com_initialized_here: false,
                hwnd: ptr::null_mut(),
                last_state: TaskbarProgressState::NoProgress,
            }
        }

        fn ensure_com(&mut self) -> bool {
            if !self.com_obj.is_null() {
                return true;
            }
            // SAFETY: Standard STA COM initialization and `ITaskbarList3` creation on UI thread.
            // Guard `CoInitializeEx` behind `!self.com_initialized_here` so repeated failures
            // never leak COM initialization refcounts.
            #[expect(
                unsafe_code,
                reason = "STA COM initialization and ITaskbarList3 creation"
            )]
            unsafe {
                if !self.com_initialized_here {
                    let hr_init = CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED);
                    if hr_init >= 0 {
                        self.com_initialized_here = true;
                    }
                }
                let mut raw: *mut c_void = ptr::null_mut();
                let hr = CoCreateInstance(
                    &raw const CLSID_TASKBAR_LIST,
                    ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &raw const IID_ITASKBAR_LIST3,
                    &raw mut raw,
                );
                if hr < 0 || raw.is_null() {
                    return false;
                }
                let iface = raw.cast::<ITaskbarList3>();
                let vtbl = (*iface).lp_vtbl;
                if ((*vtbl).hr_init)(raw) < 0 {
                    ((*vtbl).release)(raw);
                    return false;
                }
                self.com_obj = iface;
                true
            }
        }

        /// Locates the top-level `FluxDL` `MainWindow` HWND created on the current UI thread.
        pub fn attach_current_thread_window(&mut self) {
            self.hwnd = find_current_thread_main_hwnd();
            self.last_state = TaskbarProgressState::NoProgress;
        }

        /// Updates taskbar icon progress only when state or value changes.
        pub fn update(&mut self, state: TaskbarProgressState) {
            // SAFETY: `IsWindow` safely validates any HWND value.
            #[expect(
                unsafe_code,
                reason = "IsWindow checks whether cached HWND is still alive"
            )]
            let hwnd_valid = !self.hwnd.is_null() && unsafe { IsWindow(self.hwnd) != 0 };
            if !hwnd_valid {
                self.hwnd = find_current_thread_main_hwnd();
                if self.hwnd.is_null() {
                    return;
                }
            }
            if state == self.last_state || !self.ensure_com() {
                return;
            }

            // Set value before state (per Microsoft ITaskbarList3 guidance) so setting value
            // never implicitly resets Paused/Error back to Normal.
            // SAFETY: `self.com_obj` is a valid initialized `ITaskbarList3` and `self.hwnd` is verified.
            #[expect(
                unsafe_code,
                reason = "ITaskbarList3 vtable calls for taskbar progress"
            )]
            let ok = unsafe {
                let raw = self.com_obj.cast::<c_void>();
                let vtbl = (*self.com_obj).lp_vtbl;
                match state {
                    TaskbarProgressState::NoProgress => {
                        ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_NOPROGRESS) >= 0
                    }
                    TaskbarProgressState::Normal { completed, total } => {
                        let hr_val =
                            ((*vtbl).set_progress_value)(raw, self.hwnd, completed, total.max(1));
                        let hr_st = ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_NORMAL);
                        hr_val >= 0 && hr_st >= 0
                    }
                    TaskbarProgressState::Paused { completed, total } => {
                        let hr_val =
                            ((*vtbl).set_progress_value)(raw, self.hwnd, completed, total.max(1));
                        let hr_st = ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_PAUSED);
                        hr_val >= 0 && hr_st >= 0
                    }
                    TaskbarProgressState::Error { completed, total } => {
                        let hr_val =
                            ((*vtbl).set_progress_value)(raw, self.hwnd, completed, total.max(1));
                        let hr_st = ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_ERROR);
                        hr_val >= 0 && hr_st >= 0
                    }
                }
            };
            if ok {
                self.last_state = state;
            }
        }

        /// Clears taskbar progress and detaches the current HWND (called before tearing down the window).
        pub fn clear(&mut self) {
            if !self.hwnd.is_null() && !self.com_obj.is_null() {
                // SAFETY: Valid COM pointer and HWND verified via `IsWindow`.
                #[expect(unsafe_code, reason = "clear taskbar progress via ITaskbarList3")]
                unsafe {
                    if IsWindow(self.hwnd) != 0 {
                        let raw = self.com_obj.cast::<c_void>();
                        let vtbl = (*self.com_obj).lp_vtbl;
                        ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_NOPROGRESS);
                    }
                }
            }
            self.hwnd = ptr::null_mut();
            self.last_state = TaskbarProgressState::NoProgress;
        }
    }

    impl Drop for TaskbarProgress {
        fn drop(&mut self) {
            self.clear();
            if !self.com_obj.is_null() {
                // SAFETY: Releases our single COM reference to `ITaskbarList3`.
                #[expect(unsafe_code, reason = "release owned ITaskbarList3 COM interface")]
                unsafe {
                    let raw = self.com_obj.cast::<c_void>();
                    let vtbl = (*self.com_obj).lp_vtbl;
                    ((*vtbl).release)(raw);
                }
                self.com_obj = ptr::null_mut();
            }
            if self.com_initialized_here {
                // SAFETY: Matches the single successful `CoInitializeEx` call on this thread.
                #[expect(unsafe_code, reason = "CoUninitialize balances CoInitializeEx")]
                unsafe {
                    CoUninitialize();
                }
                self.com_initialized_here = false;
            }
        }
    }

    pub fn find_current_thread_main_hwnd() -> HWND {
        let mut found: HWND = ptr::null_mut();
        // SAFETY: Enumerates windows created on the calling UI thread with a pointer to `found`.
        #[expect(
            unsafe_code,
            reason = "EnumThreadWindows locates current thread MainWindow"
        )]
        unsafe {
            let tid = GetCurrentThreadId();
            EnumThreadWindows(tid, Some(enum_thread_proc), (&raw mut found) as LPARAM);
        }
        found
    }

    #[expect(unsafe_code, reason = "Win32 EnumThreadWindows callback signature")]
    unsafe extern "system" fn enum_thread_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` points to `HWND` on the caller stack for the synchronous enumeration.
        unsafe {
            if !GetParent(hwnd).is_null() {
                return 1;
            }
            let mut buf = [0u16; 32];
            let Ok(buf_len) = i32::try_from(buf.len()) else {
                return 1;
            };
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf_len);
            if let Ok(len_usize) = usize::try_from(len)
                && buf.get(..len_usize) == Some(WINDOW_TITLE_UTF16.as_slice())
            {
                *(lparam as *mut HWND) = hwnd;
                return 0;
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxdl::app::event::TaskKind;

    fn sample_task(state: TaskState, completed_bytes: u64, total_bytes: u64) -> TaskView {
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "test fixture progress ratio"
        )]
        let progress = if total_bytes > 0 {
            (completed_bytes as f64 / total_bytes as f64) as f32
        } else {
            0.0
        };
        TaskView {
            gid: "g".into(),
            name: "f".into(),
            state,
            progress,
            percent: String::new(),
            completed: String::new(),
            total: String::new(),
            speed: String::new(),
            eta: String::new(),
            kind: TaskKind::Http,
            path: String::new(),
            dir: String::new(),
            error_code: String::new(),
            error_message: String::new(),
            primary_uri: String::new(),
            completed_bytes,
            total_bytes,
            speed_bytes: 0,
        }
    }

    #[test]
    fn compute_taskbar_progress_prioritizes_active_then_error_then_paused() {
        assert_eq!(
            compute_taskbar_progress(&[]),
            TaskbarProgressState::NoProgress
        );

        let active_and_error = vec![
            sample_task(TaskState::Active, 250, 1000),
            sample_task(TaskState::Error, 100, 1000),
        ];
        assert_eq!(
            compute_taskbar_progress(&active_and_error),
            TaskbarProgressState::Normal {
                completed: 350,
                total: 2000
            }
        );

        let error_and_paused = vec![
            sample_task(TaskState::Paused, 400, 1000),
            sample_task(TaskState::Error, 0, 1000),
        ];
        assert_eq!(
            compute_taskbar_progress(&error_and_paused),
            TaskbarProgressState::Error {
                completed: 400,
                total: 2000
            }
        );

        let paused_only = vec![sample_task(TaskState::Paused, 500, 1000)];
        assert_eq!(
            compute_taskbar_progress(&paused_only),
            TaskbarProgressState::Paused {
                completed: 500,
                total: 1000
            }
        );
    }

    #[test]
    fn compute_taskbar_progress_handles_nan_progress_safely() {
        let mut t = sample_task(TaskState::Active, 0, 0);
        t.progress = f32::NAN;
        assert_eq!(
            compute_taskbar_progress(&[t]),
            TaskbarProgressState::Normal {
                completed: 0,
                total: 1000
            }
        );
    }
}
