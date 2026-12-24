//! Cancellation for read-only Git jobs, including commands started via wrappers.
//! A grandchild holding a pipe must not keep an expired job alive.
use crate::wsl::GitCommandExt as _;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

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

    /// Give Git a chance to clean up lock files before forcing a hung
    /// automatic fetch (including children of remote helpers) to exit.
    pub(super) fn terminate(self) {
        #[cfg(unix)]
        {
            // SAFETY: spawn created an isolated process group for this job.
            unsafe {
                libc::kill(-(self.child.id() as libc::pid_t), libc::SIGTERM);
            }
            thread::sleep(Duration::from_millis(75));
        }
        self.stop();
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

/// Read at most cap + 1 bytes. A search may display a partial list, but
/// check-ignore must reject truncated input or output. Drain both pipes
/// concurrently and stop the whole process group on cancellation.
pub(crate) fn read_bounded(
    cmd: Command,
    input: Option<&[u8]>,
    cap: usize,
    live: &(impl Fn() -> bool + Sync),
) -> Option<Vec<u8>> {
    let mut output = Vec::new();
    read_output(cmd, input, cap, live, |mut pipe| {
        pipe.read_to_end(&mut output)
    })?;
    Some(output)
}

/// Stream large objects to a temporary file under the same cancellation and
/// process-group rules. A successful return can still mean cap + 1 (overflow).
pub(crate) fn copy_bounded(
    cmd: Command,
    file: &mut std::fs::File,
    cap: usize,
    live: &(impl Fn() -> bool + Sync),
) -> Option<usize> {
    read_output(cmd, None, cap, live, |mut pipe| {
        std::io::copy(&mut pipe, file).map(|n| n as usize)
    })
}

fn read_output(
    mut cmd: Command,
    input: Option<&[u8]>,
    cap: usize,
    live: &(impl Fn() -> bool + Sync),
    drain: impl FnOnce(std::io::Take<std::process::ChildStdout>) -> std::io::Result<usize> + Send,
) -> Option<usize> {
    if !live() {
        return None;
    }
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut process = ReadProcess::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::null())).ok()?;
    let stdout = process.child.stdout.take()?;
    let stdin = process.child.stdin.take();
    thread::scope(|scope| {
        let writer = input
            .zip(stdin)
            .map(|(data, mut pipe)| scope.spawn(move || pipe.write_all(data)));
        let reader = scope.spawn(move || drain(stdout.take(cap as u64 + 1)));
        while !reader.is_finished() {
            if !live() {
                process.stop();
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let size = reader.join().ok().and_then(Result::ok);
        if size.is_none_or(|n| n > cap) {
            process.stop();
            return size;
        }
        let status = loop {
            if !live() {
                process.stop();
                return None;
            }
            if writer.as_ref().is_none_or(|job| job.is_finished()) {
                match process.child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {}
                    Err(_) => {
                        process.stop();
                        return None;
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        };
        if let Some(writer) = writer {
            writer.join().ok()?.ok()?;
        }
        // check-ignore returns 1 when none of the input paths match.
        size.filter(|&n| {
            status.success() || (input.is_some() && n == 0 && status.code() == Some(1))
        })
    })
}
