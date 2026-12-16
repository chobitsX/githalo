//! Cancellation for read-only Git jobs, including commands started via wrappers.
//! A grandchild holding a pipe must not keep an expired job alive.
use crate::wsl::GitCommandExt as _;
use std::process::{Child, Command};

pub(crate) struct ReadProcess {
    pub(crate) child: Child,
    #[cfg(windows)]
    _job: Option<Job>,
}

impl ReadProcess {
    pub(crate) fn spawn(cmd: &mut Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        let child = cmd.git_spawn()?;
        Ok(Self {
            #[cfg(windows)]
            _job: Job::attach(&child),
            child,
        })
    }

    pub(crate) fn stop(self) {
        let mut child = self.child;
        #[cfg(unix)]
        // SAFETY: process_group(0) makes the child's PID its group ID.
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
        if matches!(child.try_wait(), Ok(None)) {
            let _ = std::thread::Builder::new()
                .name("githalo-read-reap".to_owned())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

#[cfg(windows)]
struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Job {
    fn attach(child: &Child) -> Option<Self> {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::JobObjects::*;

        // SAFETY: arguments are null or point at initialized Win32 structures.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let job = Self(handle);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(handle, child.as_raw_handle().cast()) == 0
            {
                return None;
            }
            Some(job)
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: this guard owns the job handle.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}
