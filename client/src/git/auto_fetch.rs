//! A single budget covers preflight, all remotes and the final ref lookup.
//! Automatic fetch, local summaries and remote previews opt in. Git writes on
//! other threads keep their own credentials, output and timeout policies.
use super::read_process::ReadProcess;
use std::cell::RefCell;
use std::io::{self, ErrorKind, Read};
use std::process::{Command, Output, Stdio};
use std::sync::{Weak, mpsc};
use std::time::{Duration, Instant};

const JOB_TIMEOUT: Duration = Duration::from_secs(90);
const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;

struct Budget {
    deadline: Instant,
    owner: Weak<()>,
}

thread_local! {
    static CURRENT: RefCell<Option<Budget>> = const { RefCell::new(None) };
}

pub(crate) fn with_budget<T>(owner: Weak<()>, worker: impl FnOnce() -> T) -> T {
    with_timeout(owner, JOB_TIMEOUT, worker)
}

pub(crate) fn with_timeout<T>(owner: Weak<()>, timeout: Duration, worker: impl FnOnce() -> T) -> T {
    struct Restore(Option<Budget>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.replace(self.0.take());
        }
    }
    let _restore = Restore(CURRENT.replace(Some(Budget {
        deadline: Instant::now() + timeout,
        owner,
    })));
    worker()
}

pub(super) fn configure(command: &mut Command) {
    if CURRENT.with_borrow(Option::is_some) {
        command
            .env("GCM_INTERACTIVE", "Never")
            .args(["-c", "credential.interactive=false"]);
    }
}

pub(super) fn output(command: &mut Command) -> Option<io::Result<Output>> {
    CURRENT.with_borrow(|current| {
        current
            .as_ref()
            .map(|budget| budget.run(command, OUTPUT_LIMIT))
    })
}

/// Local metadata reads also need a limit during write preflight, outside
/// the interactive preview's shared budget.
pub(crate) fn bounded_output(command: &mut Command, cap: u64) -> io::Result<Output> {
    CURRENT.with_borrow(|budget| {
        if let Some(scope) = budget {
            return scope.run(command, cap.min(OUTPUT_LIMIT));
        }
        let owner = std::sync::Arc::new(());
        Budget {
            deadline: Instant::now() + Duration::from_secs(10),
            owner: std::sync::Arc::downgrade(&owner),
        }
        .run(command, cap.min(OUTPUT_LIMIT))
    })
}

impl Budget {
    fn remaining(&self) -> io::Result<Duration> {
        if self.owner.strong_count() == 0 {
            return Err(ErrorKind::Interrupted.into());
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| ErrorKind::TimedOut.into())
    }

    fn run(&self, command: &mut Command, cap: u64) -> io::Result<Output> {
        self.remaining()?;
        // Never surface credentials or wait for an interactive child on stderr.
        let mut process = ReadProcess::spawn(
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )?;
        let result = self.collect(&mut process, cap);
        if result.is_err() {
            process.terminate();
        }
        result
    }

    fn collect(&self, process: &mut ReadProcess, cap: u64) -> io::Result<Output> {
        let pipe = process.child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("githalo-auto-stdout".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let result = pipe.take(cap + 1).read_to_end(&mut bytes).map(|_| bytes);
                let _ = tx.send(result);
            })?;
        // Block on the pipe, not a busy wait. Even a wrapper holding stdout
        // open after Git exits cannot keep the shared-directory barrier locked.
        let stdout = loop {
            match rx.recv_timeout(self.remaining()?.min(Duration::from_millis(75))) {
                Ok(result) => break result?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err(ErrorKind::BrokenPipe.into()),
            }
        };
        if stdout.len() as u64 > cap {
            return Err(ErrorKind::InvalidData.into());
        }
        loop {
            if let Some(status) = process.child.try_wait()? {
                return Ok(Output {
                    status,
                    stdout,
                    stderr: Vec::new(),
                });
            }
            std::thread::sleep(self.remaining()?.min(Duration::from_millis(5)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn auto_fetch_limits_and_auth_are_scoped_to_the_worker() {
        let owner = Arc::new(());
        with_budget(Arc::downgrade(&owner), || {
            let mut command = Command::new("git");
            configure(&mut command);
            assert!(
                command
                    .get_args()
                    .any(|arg| arg == "credential.interactive=false")
            );
            assert!(command.get_envs().any(|(key,value)| key == "GCM_INTERACTIVE" && value == Some("Never".as_ref())));
            drop(owner);
            assert_eq!(
                output(&mut command).unwrap().unwrap_err().kind(),
                ErrorKind::Interrupted
            );
        });
        let mut command = Command::new("git");
        configure(&mut command);
        assert_eq!(command.get_args().count(), 0);
        assert!(output(&mut command).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn auto_fetch_timeout_stops_wrappers_holding_pipes_or_closing_stdout() {
        let owner = Arc::new(());
        for script in ["sleep 20 & wait", "exec 1>&-; sleep 20"] {
            let start = Instant::now();
            let budget = Budget {
                deadline: start + Duration::from_millis(150),
                owner: Arc::downgrade(&owner),
            };
            let result = budget.run(Command::new("sh").args(["-c", script]), OUTPUT_LIMIT);
            assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }
}
