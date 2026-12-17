//! Bounded, cancellable reads for project path lists.
use crate::git::read_process::ReadProcess;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

/// Read at most cap + 1 bytes. A search may display a partial list, but
/// check-ignore must reject truncated input or output. Drain both pipes
/// concurrently and stop the whole process group on cancellation.
pub(super) fn read(
    mut cmd: Command,
    input: Option<&[u8]>,
    cap: usize,
    live: &(impl Fn() -> bool + Sync),
) -> Option<Vec<u8>> {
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
    let mut output = Vec::new();
    thread::scope(|scope| {
        let writer = input
            .zip(stdin)
            .map(|(data, mut pipe)| scope.spawn(move || pipe.write_all(data)));
        let reader = scope.spawn(|| stdout.take(cap as u64 + 1).read_to_end(&mut output));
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
    })?;
    Some(output)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn file_search_stops_at_byte_limit_without_waiting_for_the_writer_to_exit() {
        let mut command = Command::new("sh");
        command.args(["-c", "printf '0123456789'; sleep 10"]);
        let start = std::time::Instant::now();
        let out = read(command, None, 6, &|| {
            start.elapsed() < Duration::from_secs(3)
        })
        .unwrap();
        assert_eq!(out, b"0123456");
    }
}
