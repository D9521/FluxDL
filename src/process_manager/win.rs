//! Platform process isolation helpers (`CREATE_NO_WINDOW` and Job Object on Windows).

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// Owns a Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub struct JobHandle(HANDLE);

    // SAFETY: Kernel job handles can safely be sent across threads and closed on any thread.
    unsafe impl Send for JobHandle {}

    impl Drop for JobHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is exclusively owned by this `JobHandle`.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    pub fn apply_spawn_flags(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    pub fn create_kill_on_close_job() -> io::Result<JobHandle> {
        // SAFETY: Null security attributes and unnamed job object are valid Win32 inputs.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = JobHandle(raw);

        // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain POD C struct.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        // SAFETY: `job.0` is a valid job handle and `info` has matching size.
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    pub fn assign_child(job: &JobHandle, child: &Child) -> io::Result<()> {
        let proc_handle = child.as_raw_handle();
        // SAFETY: `job.0` and `proc_handle` are valid handles while `job` and `child` live.
        let ok = unsafe { AssignProcessToJobObject(job.0, proc_handle) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::process::{Child, Command};

    pub struct JobHandle;

    pub fn apply_spawn_flags(_cmd: &mut Command) {}

    pub fn create_kill_on_close_job() -> io::Result<JobHandle> {
        Ok(JobHandle)
    }

    pub fn assign_child(_job: &JobHandle, _child: &Child) -> io::Result<()> {
        Ok(())
    }
}

pub use imp::{JobHandle, apply_spawn_flags, assign_child, create_kill_on_close_job};
