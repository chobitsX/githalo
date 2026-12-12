//! Only commit diagnostics are text. Other staging commands can return binary
//! data, so their input/output helpers must not truncate the response.

use crate::{git::redact_urls_in_text, i18n::tr, wsl::GitCommandExt as _};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    process::{Command, Stdio},
};

const HEAD_BYTES: usize = 4 * 1024;
const TAIL_BYTES: usize = 12 * 1024;

// Drain both streams even after reaching the limit. Closing a pipe early can
// interrupt the hook, and the actual lint error is usually at the very end.
fn diagnostics(mut input: impl Read) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    input
        .by_ref()
        .take(HEAD_BYTES as u64)
        .read_to_end(&mut output)?;
    if output.len() < HEAD_BYTES {
        return Ok(output);
    }
    let mut tail = VecDeque::<u8>::with_capacity(TAIL_BYTES);
    let mut buf = [0; 4096];
    let mut truncated = false;
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let excess = (tail.len() + n).saturating_sub(TAIL_BYTES);
        if excess > 0 {
            tail.drain(..excess);
            truncated = true;
        }
        tail.extend(&buf[..n]);
    }
    if truncated {
        output
            .extend_from_slice(tr("\n… 已省略部分输出 …\n", "\n… Output truncated …\n").as_bytes());
    }
    output.extend(tail);
    Ok(output)
}

pub(super) fn run_commit(mut command: Command, message: &[u8], task: &str) -> Result<(), String> {
    // A single pipe keeps stdout and stderr in order and needs no additional
    // reader threads. The workspace's write worker owns the child.
    let io_error = |e: io::Error| format!("{task} ({e})");
    let (reader, writer) = io::pipe().map_err(io_error)?;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(writer.try_clone().map_err(io_error)?)
        .stderr(writer)
        .git_spawn()
        .map_err(io_error)?;
    drop(command);
    let mut stdin = child.stdin.take().expect("piped Git stdin");
    let (write, log) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(message));
        let log = diagnostics(reader);
        (writer.join().expect("Git stdin writer"), log)
    });
    let status = child.wait().map_err(io_error)?;
    if !status.success() {
        let log = log.map_err(io_error)?;
        let text = String::from_utf8_lossy(&log);
        return if text.trim().is_empty() {
            Err(format!("{task} ({status})"))
        } else {
            Err(format!("{task}\n{}", redact_urls_in_text(text.trim())))
        };
    }
    write.map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_logs_remain_intact_and_large_logs_keep_the_first_and_last_errors() {
        let limit = HEAD_BYTES + TAIL_BYTES;
        for len in [0, 15, HEAD_BYTES, HEAD_BYTES + 1, limit] {
            let input = vec![b'x'; len];
            assert_eq!(diagnostics(&input[..]).unwrap(), input);
        }
        let noisy = io::repeat(b'x').take(4 * 1024 * 1024);
        let stream = b"pre-commit\n"
            .as_slice()
            .chain(noisy)
            .chain(b"\nfailed lint".as_slice());
        let output = diagnostics(stream).unwrap();
        assert!(output.starts_with(b"pre-commit\n"));
        assert!(output.ends_with(b"\nfailed lint"));
        assert!(output.len() <= limit + 64);
    }
}
