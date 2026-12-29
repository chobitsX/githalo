//! Git validates the complete patch and supplies paths and counts. Match its
//! records to byte ranges without decoding paths or spawning Git per file.
use super::{FileChange, invalid, tr};

/// Only skip the indented table, totals and blank separator of a diffstat.
/// Searching arbitrary input for a diff would also accept mail as a raw patch.
pub(super) fn plain(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.starts_with(b"diff --git ")
        || bytes.starts_with(b"--- ")
        || bytes.starts_with(b"Index: ")
    {
        return Ok(bytes);
    }
    let mut rows = false;
    let mut summary = false;
    let mut pos = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        pos += line.len();
        if summary {
            if line.trim_ascii().is_empty() && bytes[pos..].starts_with(b"diff --git ") {
                return Ok(&bytes[pos..]);
            }
            break;
        }
        if !line.starts_with(b" ") {
            break;
        }
        if line.windows(3).any(|s| s == b" | ") {
            rows = true;
        } else if rows
            && line
                .trim_ascii_start()
                .first()
                .is_some_and(u8::is_ascii_digit)
        {
            summary = true;
        } else {
            break;
        }
    }
    Err(invalid())
}

fn unmatched() -> String {
    tr!(PATCH_FILE_BOUNDARIES).to_owned()
}

// Parse only the ASCII ranges. The optional function name can be non-UTF-8.
fn counts(header: &[u8]) -> Option<(usize, usize)> {
    let mut parts = header.strip_prefix(b"@@ -")?.split(|b| *b == b' ');
    let count = |span: &[u8]| {
        let span = std::str::from_utf8(span).ok()?;
        span.split_once(',')
            .map_or(Some(1), |(_, n)| n.parse().ok())
    };
    Some((
        count(parts.next()?)?,
        count(parts.next()?.strip_prefix(b"+")?)?,
    ))
}

pub(super) fn assign_ranges(
    diff: &[u8],
    offset: usize,
    files: &mut [FileChange],
) -> Result<(), String> {
    let mut pos = offset;
    let mut lines = diff.split_inclusive(|b| *b == b'\n').peekable();
    let mut next = 0;
    let mut git_header = false;
    let (mut old, mut new) = (0usize, 0usize);
    while let Some(line) = lines.next() {
        let start = pos;
        pos += line.len();
        // Removed "-- ..." followed by added "++ ..." looks exactly like
        // file headers, even when immediately followed by another hunk.
        if old != 0 || new != 0 {
            if line[0] == b'\\' {
                continue;
            }
            if line[0] != b'+' {
                old = old.checked_sub(1).ok_or_else(unmatched)?;
            }
            if line[0] != b'-' {
                new = new.checked_sub(1).ok_or_else(unmatched)?;
            }
            continue;
        }
        if line.starts_with(b"@@ ") {
            (old, new) = counts(line).ok_or_else(unmatched)?;
            git_header = false;
            continue;
        } else if line.starts_with(b"diff --git ") {
            git_header = true;
        } else if line.starts_with(b"--- ") && lines.peek().is_some_and(|l| l.starts_with(b"+++ "))
        {
            if git_header {
                git_header = false;
                continue;
            }
        } else {
            if line.starts_with(b"GIT binary patch") || line.starts_with(b"Index: ") {
                git_header = false;
            }
            continue;
        }
        if next != 0 {
            files[next - 1].range.end = start;
        }
        files.get_mut(next).ok_or_else(unmatched)?.range.start = start;
        next += 1;
    }
    if next != files.len() || old != 0 || new != 0 {
        return Err(unmatched());
    }
    Ok(())
}
