//! Bounded Git reads. Keep cancellation effective even while the first byte is
//! pending or the reader has stopped early (bad input or a full disk).
use super::*;
use crate::wsl::GitCommandExt;
use std::{
    io::BufReader,
    process::{ChildStdout, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub(super) fn stream<T>(
    mut cmd: Command,
    input: Option<&[u8]>,
    cancel: &AtomicBool,
    timeout: Duration,
    consume: impl FnOnce(BufReader<ChildStdout>) -> Result<T, String>,
) -> Result<T, String> {
    check(cancel)?;
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .map_err(err)?;
    let out = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut msg = Vec::new();
    let abort = AtomicBool::new(false);
    let start = Instant::now();
    let (result, status) = thread::scope(|s| {
        if let (Some(bytes), Some(mut pipe)) = (input, child.stdin.take()) {
            s.spawn(move || {
                let _ = pipe.write_all(bytes);
            });
        }
        s.spawn(|| {
            let _ = (&mut stderr).take(4096).read_to_end(&mut msg);
            let _ = io::copy(&mut stderr, &mut io::sink());
        });
        let stop = &abort;
        let monitor = s.spawn(move || {
            loop {
                if stop.load(Ordering::Acquire)
                    || cancel.load(Ordering::Acquire)
                    || start.elapsed() > timeout
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(tr!(ARCHIVE_TIMEOUT).to_string());
                }
                match child.try_wait() {
                    Ok(Some(status)) => return Ok(status),
                    Ok(None) => thread::park_timeout(Duration::from_millis(24)),
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err(e));
                    }
                }
            }
        });
        let r = consume(BufReader::with_capacity(128 * 1024, out));
        abort.store(r.is_err(), Ordering::Release);
        monitor.thread().unpark();
        (r, monitor.join().unwrap())
    });
    check(cancel)?;
    let value = result?;
    if !status?.success() {
        let reason = String::from_utf8_lossy(&msg);
        return Err(if reason.trim().is_empty() {
            tr!(ARCHIVE_READ_ERROR).to_string()
        } else {
            reason.trim().to_owned()
        });
    }
    Ok(value)
}

pub(super) fn read(
    cmd: Command,
    input: Option<&[u8]>,
    max: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    stream(cmd, input, cancel, Duration::from_secs(60), |out| {
        let mut v = vec![];
        out.take(max as u64 + 1).read_to_end(&mut v).map_err(err)?;
        if v.len() > max {
            return Err(limit());
        }
        Ok(v)
    })
}

// A version can name smudge drivers via .gitattributes. Never run them, or
// resolve LFS pointers on the network, just to produce an offline archive.
pub(super) fn archive_command(root: &Path, cancel: &AtomicBool) -> Result<Command, String> {
    let mut config = read_command(root);
    config.args(["config", "--null", "--name-only", "--list"]);
    let names = read(config, None, 1024 * 1024, cancel)?;
    let mut cmd = read_command(root);
    cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
    let mut drivers = HashSet::new();
    let mut bytes = 0;
    for name in names
        .split(|b| *b == 0)
        .filter(|k| k.starts_with(b"filter."))
    {
        let name = text(name)?;
        if let Some((driver, _)) = name.rsplit_once('.')
            && drivers.insert(driver)
        {
            bytes += driver.len() * 3 + 60;
            if bytes > 4096 {
                return Err(limit());
            }
            for setting in [".smudge=", ".process=", ".required=false"] {
                cmd.arg("-c").arg(format!("{driver}{setting}"));
            }
        }
    }
    cmd.args(["archive", "--format=tar"]);
    Ok(cmd)
}
