//! Zero-dependency Windows `ITaskbarList3` COM taskbar progress indicator.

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
    let avg = tasks
        .iter()
        .map(|t| f64::from(t.progress.clamp(0.0, 1.0)))
        .sum::<f64>()
        / (tasks.len() as f64);
    let completed = (avg * 1000.0).round() as u64;
    (completed, 1000)
}

#[cfg(windows)]
pub use imp::TaskbarProgress;

use std::cell::RefCell;

thread_local! {
    static UI_TASKBAR: RefCell<TaskbarProgress> = RefCell::new(TaskbarProgress::new());
}

/// Attaches the UI-thread taskbar progress controller to the active `MainWindow`.
pub fn attach_ui_thread_window() {
    UI_TASKBAR.with(|tb| tb.borrow_mut().attach_current_thread_window());
}

/// Updates the taskbar progress indicator from the UI thread.
pub fn update_ui_thread(state: TaskbarProgressState) {
    UI_TASKBAR.with(|tb| tb.borrow_mut().update(state));
}

/// Clears taskbar progress and detaches the current HWND before hiding/tearing down the window.
pub fn clear_ui_thread() {
    UI_TASKBAR.with(|tb| tb.borrow_mut().clear());
}

#[cfg(not(windows))]
pub struct TaskbarProgress;

#[cfg(not(windows))]
impl TaskbarProgress {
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

    impl TaskbarProgress {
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
            unsafe {
                let hr_init = CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED);
                if hr_init >= 0 {
                    self.com_initialized_here = true;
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

        /// Locates the top-level FluxDL `MainWindow` HWND created on the current UI thread.
        pub fn attach_current_thread_window(&mut self) {
            self.hwnd = find_current_thread_main_hwnd();
            self.last_state = TaskbarProgressState::NoProgress;
        }

        /// Updates taskbar icon progress only when state or value changes.
        pub fn update(&mut self, state: TaskbarProgressState) {
            if self.hwnd.is_null() || unsafe { IsWindow(self.hwnd) == 0 } {
                self.hwnd = find_current_thread_main_hwnd();
                if self.hwnd.is_null() {
                    return;
                }
            }
            if state == self.last_state {
                return;
            }
            if !self.ensure_com() {
                return;
            }

            // SAFETY: `self.com_obj` is a valid initialized `ITaskbarList3` and `self.hwnd` is verified.
            unsafe {
                let raw = self.com_obj.cast::<c_void>();
                let vtbl = (*self.com_obj).lp_vtbl;
                match state {
                    TaskbarProgressState::NoProgress => {
                        ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_NOPROGRESS);
                    }
                    TaskbarProgressState::Normal { completed, total } => {
                        ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_NORMAL);
                        ((*vtbl).set_progress_value)(raw, self.hwnd, completed, total.max(1));
                    }
                    TaskbarProgressState::Paused { completed, total } => {
                        ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_PAUSED);
                        ((*vtbl).set_progress_value)(raw, self.hwnd, completed, total.max(1));
                    }
                    TaskbarProgressState::Error { completed, total } => {
                        ((*vtbl).set_progress_state)(raw, self.hwnd, TBPF_ERROR);
                        ((*vtbl).set_progress_value)(raw, self.hwnd, completed, total.max(1));
                    }
                }
            }
            self.last_state = state;
        }

        /// Clears taskbar progress and detaches the current HWND (called before tearing down the window).
        pub fn clear(&mut self) {
            if !self.hwnd.is_null() && !self.com_obj.is_null() {
                // SAFETY: Valid COM pointer and HWND still alive before hide/teardown.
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
                unsafe {
                    let raw = self.com_obj.cast::<c_void>();
                    let vtbl = (*self.com_obj).lp_vtbl;
                    ((*vtbl).release)(raw);
                }
                self.com_obj = ptr::null_mut();
            }
            if self.com_initialized_here {
                // SAFETY: Matches the successful `CoInitializeEx` call on this thread.
                unsafe {
                    CoUninitialize();
                }
                self.com_initialized_here = false;
            }
        }
    }

    fn find_current_thread_main_hwnd() -> HWND {
        let mut found: HWND = ptr::null_mut();
        // SAFETY: Enumerates windows created on the calling UI thread with a pointer to `found`.
        unsafe {
            let tid = GetCurrentThreadId();
            EnumThreadWindows(tid, Some(enum_thread_proc), (&raw mut found) as LPARAM);
        }
        found
    }

    unsafe extern "system" fn enum_thread_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: `lparam` points to `HWND` on the caller stack.
        unsafe {
            if !GetParent(hwnd).is_null() {
                return 1;
            }
            let mut buf = [0u16; 32];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title == "FluxDL" {
                    *(lparam as *mut HWND) = hwnd;
                    return 0;
                }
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
}
