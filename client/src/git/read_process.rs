//! Cancellation for read-only Git jobs, including commands started via wrappers.
//! A grandchild holding a pipe must not keep an expired job alive.
use crate::wsl::GitCommandExt as _;
use std::io::{Read, Write};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::Duration;

// Only worker jobs explicitly submitted as disposable local reads enter this
// scope. Never register writes, fetches or their hooks with a read deadline.
thread_local! {
    static LOCAL: std::cell::RefCell<Option<ReadScope>> = const { std::cell::RefCell::new(None) };
}

struct ReadState {
    groups: Mutex<Option<Vec<Weak<Group>>>>,
    #[cfg(target_os = "macos")]
    system_git: std::sync::OnceLock<crate::git_env::SystemGit>,
}

#[derive(Clone)]
pub(crate) struct ReadScope(Arc<ReadState>);

impl ReadScope {
    pub(crate) fn new() -> Self {
        Self(Arc::new(ReadState {
            groups: Mutex::new(Some(Vec::new())),
            #[cfg(target_os = "macos")]
            system_git: std::sync::OnceLock::new(),
        }))
    }

    pub(crate) fn enter<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Reset(Option<ReadScope>);
        impl Drop for Reset {
            fn drop(&mut self) {
                LOCAL.replace(self.0.take());
            }
        }
        let _reset = Reset(LOCAL.replace(Some(self.clone())));
        f()
    }

    pub(crate) fn cancel(&self) {
        let groups = self.0.groups.lock().unwrap().take().unwrap_or_default();
        for group in groups.into_iter().filter_map(|g| g.upgrade()) {
            group.stop();
        }
    }

    fn register(&self, group: &Arc<Group>) -> bool {
        let mut state = self.0.groups.lock().unwrap();
        let Some(groups) = state.as_mut() else {
            return false;
        };
        groups.retain(|g| g.strong_count() > 0);
        groups.push(Arc::downgrade(group));
        true
    }
}

/// Share PATH lookup with parallel subreads of this request only. A slow
/// lookup must never hold the process cancellation lock or block other roots.
#[cfg(target_os = "macos")]
pub(crate) fn system_git_command() -> Option<Command> {
    LOCAL.with_borrow(|scope| {
        let state = &scope.as_ref()?.0;
        Some(
            state
                .system_git
                .get_or_init(crate::git_env::SystemGit::resolve)
                .command(),
        )
    })
}

pub(crate) fn inherit_scope<T>(f: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let scope = LOCAL.with_borrow(Clone::clone);
    move || match scope {
        Some(scope) => scope.enter(f),
        None => f(),
    }
}

struct Group {
    #[cfg(unix)]
    pid: u32,
    #[cfg(windows)]
    job: Option<Job>,
    #[cfg(windows)]
    direct: Option<std::os::windows::io::OwnedHandle>,
}

impl Group {
    fn stop(&self) {
        #[cfg(unix)]
        // SAFETY: spawn creates a separate group for this read and its helpers.
        unsafe {
            libc::kill(-(self.pid as libc::pid_t), libc::SIGKILL);
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            use std::os::windows::io::AsRawHandle as _;
            // SAFETY: the group owns this handle for the duration of this call.
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(
                    job.0.as_raw_handle(),
                    1,
                );
            }
        } else if let Some(handle) = &self.direct {
            use std::os::windows::io::AsRawHandle as _;
            // SAFETY: the duplicate handle refers only to this read child.
            unsafe {
                windows_sys::Win32::System::Threading::TerminateProcess(handle.as_raw_handle(), 1);
            }
        }
    }
}

pub(crate) struct ReadProcess {
    pub(crate) child: Child,
    group: Option<Arc<Group>>,
}

impl std::ops::Deref for ReadProcess {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.child
    }
}
impl std::ops::DerefMut for ReadProcess {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

/// Drain both pipes on the same worker. A checkout refresh can run hundreds of
/// short commands, so avoid starting an extra thread for every diagnostic pipe.
#[cfg(unix)]
fn collect_pipes(
    mut stdout: std::process::ChildStdout,
    mut stderr: std::process::ChildStderr,
    out_cap: u64,
    err_cap: u64,
) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    use std::io::ErrorKind;
    use std::os::fd::AsRawFd;

    let mut fds = [stdout.as_raw_fd(), stderr.as_raw_fd()].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    let pipes: [&mut dyn Read; 2] = [&mut stdout, &mut stderr];
    let mut data = [Vec::new(), Vec::new()];
    let caps = [out_cap, err_cap];
    let mut buf = [0; 8192];
    while fds.iter().any(|p| p.fd >= 0) {
        // SAFETY: fds is writable and both pipe owners outlive poll. Only
        // this thread reads them. Cancellation stops the child's process group.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        for (i, fd) in fds.iter_mut().enumerate() {
            if fd.fd < 0 || fd.revents == 0 {
                continue;
            }
            // A hangup can still have buffered data. Retire only on EOF.
            match pipes[i].read(&mut buf) {
                Ok(0) => fd.fd = -1,
                Ok(n) if data[i].len() as u64 + n as u64 <= caps[i] => {
                    data[i].extend_from_slice(&buf[..n]);
                }
                Ok(_) => return Err(ErrorKind::InvalidData.into()),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }
    let [output, errors] = data;
    Ok((output, errors))
}

impl ReadProcess {
    pub(crate) fn scoped(cmd: &mut Command) -> std::io::Result<Self> {
        if LOCAL.with_borrow(Option::is_some) {
            Self::spawn(cmd)
        } else {
            Ok(Self {
                child: cmd.git_spawn()?,
                group: None,
            })
        }
    }

    pub(crate) fn output(cmd: &mut Command) -> std::io::Result<Output> {
        if !LOCAL.with_borrow(Option::is_some) {
            return cmd.output();
        }
        Self::capture(cmd, 64 * 1024 * 1024, 512 * 1024)
    }

    fn capture(cmd: &mut Command, out_cap: u64, err_cap: u64) -> std::io::Result<Output> {
        let mut process = Self::spawn(
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )?;
        let stdout = process.child.stdout.take().expect("piped stdout");
        let stderr = process.child.stderr.take().expect("piped stderr");
        #[cfg(unix)]
        let result = collect_pipes(stdout, stderr, out_cap, err_cap);
        #[cfg(not(unix))]
        let result = thread::scope(|scope| {
            fn collect(pipe: impl Read, cap: u64) -> std::io::Result<Vec<u8>> {
                let mut bytes = Vec::new();
                pipe.take(cap + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > cap {
                    return Err(std::io::ErrorKind::InvalidData.into());
                }
                Ok(bytes)
            }
            let errors =
                thread::Builder::new().spawn_scoped(scope, move || collect(stderr, err_cap))?;
            let output = collect(stdout, out_cap)?;
            let diagnostic = errors
                .join()
                .map_err(|_| std::io::ErrorKind::BrokenPipe)??;
            Ok::<_, std::io::Error>((output, diagnostic))
        });
        match result {
            Ok((stdout, stderr)) => Ok(Output {
                status: process.child.wait()?,
                stdout,
                stderr,
            }),
            Err(e) => {
                process.stop();
                Err(e)
            }
        }
    }

    pub(crate) fn spawn(cmd: &mut Command) -> std::io::Result<Self> {
        let scope = LOCAL.with_borrow(Clone::clone);
        if scope
            .as_ref()
            .is_some_and(|s| s.0.groups.lock().unwrap().is_none())
        {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            cmd.process_group(0);
        }
        let child = cmd.git_spawn()?;
        #[cfg(windows)]
        let job = Job::attach(&child);
        let group = Arc::new(Group {
            #[cfg(unix)]
            pid: child.id(),
            #[cfg(windows)]
            direct: if job.is_none() {
                use std::os::windows::io::AsHandle as _;
                child.as_handle().try_clone_to_owned().ok()
            } else {
                None
            },
            #[cfg(windows)]
            job,
        });
        if scope.is_some_and(|s| !s.register(&group)) {
            Self {
                child,
                group: Some(group),
            }
            .stop();
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        Ok(Self {
            child,
            group: Some(group),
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
        if let Some(group) = self.group {
            group.stop();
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
struct Job(std::os::windows::io::OwnedHandle);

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
            use std::os::windows::io::FromRawHandle as _;
            let job = Self(std::os::windows::io::OwnedHandle::from_raw_handle(handle));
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn system_git_read_is_lazy_shared_and_scoped_to_the_request() {
        assert!(system_git_command().is_none());
        let scope = ReadScope::new();
        scope.enter(|| {
            assert!(scope.0.system_git.get().is_none());
            thread::scope(|s| {
                s.spawn(inherit_scope(|| {
                    assert!(system_git_command().is_some());
                }));
            });
            assert!(scope.0.system_git.get().is_some());
            let other = ReadScope::new();
            other.enter(|| assert!(other.0.system_git.get().is_none()));
            assert!(system_git_command().is_some());
        });
        assert!(system_git_command().is_none());
    }

    #[test]
    fn drain_large_diagnostics_before_output_and_handle_early_eof() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "head -c 262144 /dev/zero >&2; exec 2>&-; head -c 262144 /dev/zero",
        ]);
        let result = ReadProcess::capture(&mut cmd, 262144, 262144).unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout.len(), 262144);
        assert_eq!(result.stderr.len(), 262144);
    }

    #[test]
    fn local_reads_preserve_diagnostics_and_reject_truncated_output() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf abc; printf why >&2; exit 3"]);
        let result = ReadProcess::capture(&mut cmd, 3, 3).unwrap();
        assert_eq!(result.status.code(), Some(3));
        assert_eq!(result.stdout, b"abc");
        assert_eq!(result.stderr, b"why");
        assert_eq!(
            ReadProcess::capture(&mut cmd, 2, 3).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(
            ReadProcess::capture(&mut cmd, 3, 2).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn cancelled_scope_is_confined_to_the_read_and_its_helpers() {
        let scope = ReadScope::new();
        scope.cancel();
        scope.enter(|| {
            assert_eq!(
                Command::new("git")
                    .arg("--version")
                    .git_output()
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::Interrupted
            );
            std::thread::scope(|s| {
                s.spawn(inherit_scope(|| {
                    assert_eq!(
                        Command::new("git")
                            .arg("--version")
                            .git_read_spawn()
                            .err()
                            .unwrap()
                            .kind(),
                        std::io::ErrorKind::Interrupted
                    );
                }));
            });
        });
        assert!(
            Command::new("git")
                .arg("--version")
                .git_output()
                .unwrap()
                .status
                .success()
        );
    }
}
