//! Read-only expansion of a single commit patch. The compact patch used by
//! Git operations is never modified. Blob indexing and expansion run on a worker.
use super::{git_path_spec_arg, read_blob_bounded};
use crate::git::is_oid;
use crate::tr;
use std::{fmt::Write, ops::Range, path::Path};

pub const STEP: usize = 20;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_LINES: usize = 250_000;
const MAX_DISPLAY: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;

#[derive(Debug)]
pub struct ContextLines {
    bytes: Vec<u8>,
    pub encoding: crate::project_files::TextEncoding,
    offsets: Vec<u32>,
}

impl ContextLines {
    pub fn read(root: &Path, oid: &str, path: &Path) -> Result<Self, String> {
        if !is_oid(oid.as_bytes()) {
            return Err(tr!(INVALID_COMMIT_ID).into());
        }
        let spec = git_path_spec_arg(oid, path)?;
        Self::index(read_blob_bounded(root, &spec, MAX_BYTES + 1)?)
    }

    fn index(bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES || bytes.contains(&0) {
            return Err(tr!(LOG_CONTEXT_LIMIT).into());
        }
        let mut offsets = vec![0];
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == b'\n' {
                offsets.push((i + 1) as u32);
                if offsets.len() > MAX_LINES + 1 {
                    return Err(tr!(LOG_CONTEXT_LIMIT).into());
                }
            }
        }
        if offsets.last().copied() != Some(bytes.len() as u32) {
            offsets.push(bytes.len() as u32);
        }
        if offsets.len() > MAX_LINES + 1 {
            return Err(tr!(LOG_CONTEXT_LIMIT).into());
        }
        let encoding = if std::str::from_utf8(&bytes).is_ok() {
            crate::project_files::TextEncoding::Utf8
        } else {
            crate::project_files::TextEncoding::Gb18030
        };
        Ok(Self {
            bytes,
            offsets,
            encoding,
        })
    }

    pub fn line_count(&self) -> usize {
        self.offsets.len() - 1
    }

    fn append(&self, out: &mut String, range: Range<usize>) -> Result<(), String> {
        for index in range {
            let from = self.offsets[index] as usize;
            let to = self.offsets[index + 1] as usize;
            if to - from > MAX_LINE || out.len() + to - from > MAX_DISPLAY {
                return Err(tr!(LOG_CONTEXT_LIMIT).into());
            }
            let line = &self.bytes[from..to];
            out.push(' ');
            let decoded = crate::diff_encoding::context_line(line, self.encoding)
                .ok_or(tr!(LOG_CONTEXT_LIMIT))?;
            if out.len() + decoded.len() > MAX_DISPLAY {
                return Err(tr!(LOG_CONTEXT_LIMIT).into());
            }
            out.push_str(&decoded);
            if !line.ends_with(b"\n") {
                out.push('\n');
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

#[derive(Clone, Debug)]
struct Hunk {
    // Zero-based half-open spans, including Git's zero-length insert/delete spans.
    old: Range<usize>,
    new: Range<usize>,
    header: Range<usize>,
}

fn span(value: &str, prefix: char) -> Option<Range<usize>> {
    let value = value.strip_prefix(prefix)?;
    let (start, len) = value.split_once(',').unwrap_or((value, "1"));
    let len = len.parse::<usize>().ok()?;
    let start = start
        .parse::<usize>()
        .ok()?
        .checked_sub(usize::from(len != 0))?;
    let end = start.checked_add(len)?;
    (end <= u32::MAX as usize).then_some(start..end)
}

impl Hunk {
    fn write_header(&self, out: &mut String, patch: &str) {
        let start = |r: &Range<usize>| r.start + usize::from(!r.is_empty());
        let suffix = patch[self.header.clone()]
            .split_once(" @@")
            .map_or("\n", |(_, s)| s);
        write!(
            out,
            "@@ -{},{} +{},{} @@{}",
            start(&self.old),
            self.old.len(),
            start(&self.new),
            self.new.len(),
            suffix
        )
        .unwrap();
    }
}

/// A gap is identified by the index of the hunk following it. The last gap
/// has no following hunk, and is resolved against the snapshot on demand.
#[derive(Debug)]
pub struct Gaps {
    patch: Box<str>,
    hunks: Vec<Hunk>,
    may_have_tail: bool,
}

impl Gaps {
    pub fn parse(patch: &str) -> Option<Self> {
        if patch.len() > MAX_DISPLAY {
            return None;
        }
        let mut hunks: Vec<Hunk> = Vec::new();
        let (mut old, mut new) = (0usize, 0usize);
        let (mut at, mut context) = (0usize, 0usize);
        for line in patch.split_inclusive('\n') {
            let header = at..at + line.len();
            at += line.len();
            if line.starts_with("@@ ") {
                if let Some(previous) = hunks.last()
                    && (previous.old.end != old || previous.new.end != new)
                {
                    return None;
                }
                let mut parts = line.split_whitespace().skip(1);
                let hunk = Hunk {
                    old: span(parts.next()?, '-')?,
                    new: span(parts.next()?, '+')?,
                    header,
                };
                if parts.next()? != "@@"
                    || hunk.old.start.checked_sub(old)? != hunk.new.start.checked_sub(new)?
                {
                    return None;
                }
                old = hunk.old.start;
                new = hunk.new.start;
                hunks.push(hunk);
                context = 0;
            } else if let Some(last) = hunks.last() {
                match line.as_bytes()[0] {
                    b' ' => {
                        old += 1;
                        new += 1;
                        context += 1;
                    }
                    b'+' => {
                        new += 1;
                        context = 0;
                    }
                    b'-' => {
                        old += 1;
                        context = 0;
                    }
                    b'\\' => context = 0,
                    _ => return None,
                }
                if old > last.old.end || new > last.new.end {
                    return None;
                }
            }
        }
        let last = hunks.last()?;
        if hunks.len() == 1 && last.new.start == 0 && context < 3 {
            return None;
        }
        if old != last.old.end || new != last.new.end {
            return None;
        }
        Some(Self {
            patch: patch.into(),
            hunks,
            may_have_tail: context >= 3,
        })
    }

    pub fn target_line(&self, index: usize) -> usize {
        self.hunks.get(index).map_or_else(
            || self.hunks.last().unwrap().new.end.max(1),
            |h| h.new.start + 1,
        )
    }

    pub fn gap(&self, index: usize, total: Option<usize>) -> Option<usize> {
        let start = if index == 0 {
            0
        } else {
            self.hunks.get(index - 1)?.new.end
        };
        let end = self.hunks.get(index).map(|h| h.new.start).or(total)?;
        end.checked_sub(start).filter(|n| *n > 0)
    }

    pub fn tail(&self, total: Option<usize>) -> Option<usize> {
        if total.is_none() && self.may_have_tail {
            Some(STEP)
        } else {
            self.gap(self.hunks.len(), total)
        }
    }

    pub fn count(&self) -> usize {
        self.hunks.len()
    }

    /// Rebuild only the affected headers and the newly visible context. When
    /// both sides meet the redundant hunk banner disappears.
    pub fn expand(
        &self,
        source: &ContextLines,
        index: usize,
        direction: Direction,
    ) -> Result<Option<String>, String> {
        let patch = &self.patch;
        if self
            .hunks
            .last()
            .is_some_and(|h| h.new.end > source.line_count())
        {
            return Err(tr!(LOG_CONTEXT_UNAVAILABLE).into());
        }
        let Some(gap) = self.gap(index, Some(source.line_count())) else {
            return Ok(None);
        };
        let n = gap.min(STEP);
        let mut out = String::with_capacity(patch.len());
        let before = index.checked_sub(1).and_then(|i| self.hunks.get(i));
        let after = self.hunks.get(index);
        if let (Some(left), Some(right)) = (before, after)
            && n == gap
        {
            let mut merged = left.clone();
            merged.old.end = right.old.end;
            merged.new.end = right.new.end;
            out.push_str(&patch[..left.header.start]);
            merged.write_header(&mut out, patch);
            out.push_str(&patch[left.header.end..right.header.start]);
            source.append(&mut out, left.new.end..right.new.start)?;
            out.push_str(&patch[right.header.end..]);
        } else if direction == Direction::Up
            && let Some(right) = after
        {
            let mut h = right.clone();
            h.old.start -= n;
            h.new.start -= n;
            out.push_str(&patch[..right.header.start]);
            h.write_header(&mut out, patch);
            source.append(&mut out, h.new.start..right.new.start)?;
            out.push_str(&patch[right.header.end..]);
        } else if let Some(left) = before {
            let mut h = left.clone();
            h.old.end += n;
            h.new.end += n;
            out.push_str(&patch[..left.header.start]);
            h.write_header(&mut out, patch);
            let at = after.map_or(patch.len(), |r| r.header.start);
            out.push_str(&patch[left.header.end..at]);
            if !out.ends_with('\n') {
                out.push('\n');
            }
            source.append(&mut out, left.new.end..h.new.end)?;
            out.push_str(&patch[at..]);
        } else {
            return Ok(None);
        }
        if out.len() > MAX_DISPLAY || out.match_indices('\n').nth(120_000).is_some() {
            return Err(tr!(LOG_CONTEXT_LIMIT).into());
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn numbered(n: usize) -> ContextLines {
        ContextLines::index(
            (1..=n)
                .map(|i| format!("L{i}\n"))
                .collect::<String>()
                .into_bytes(),
        )
        .unwrap()
    }
    fn step(patch: &str, contents: &ContextLines, index: usize, direction: Direction) -> String {
        Gaps::parse(patch)
            .unwrap()
            .expand(contents, index, direction)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn both_edges_meet_once_preserving_old_and_new_line_numbers() {
        let source = numbered(90);
        let original = "@@ -2 +2,2 @@ header\n L2\n+L3\n@@ -53,2 +54 @@ next\n-old\n L54\n";
        let down = step(original, &source, 1, Direction::Down);
        assert!(down.starts_with("@@ -2,21 +2,22 @@ header\n L2\n+L3\n L4\n"));
        assert!(down.contains(" L23\n@@ -53,2 +54 @@ next"));
        let up = step(&down, &source, 1, Direction::Up);
        assert!(up.contains("@@ -33,22 +34,21 @@ next\n L34\n"));
        let gaps = Gaps::parse(&up).unwrap();
        assert_eq!(gaps.gap(1, None), Some(10));
        let both = step(&up, &source, 1, Direction::Up);
        assert!(both.starts_with("@@ -2,53 +2,53 @@ header\n"));
        assert!(both.ends_with(" L53\n-old\n L54\n"));
        let rows: Vec<_> = both
            .lines()
            .filter_map(|l| l.strip_prefix(" L"))
            .map(|s| s.parse::<usize>().unwrap())
            .collect();
        assert_eq!(rows, (2..=54).filter(|i| *i != 3).collect::<Vec<_>>());
        let rest = step(&both, &source, 1, Direction::Down);
        assert!(rest.ends_with(" L74\n"));
        assert_eq!(
            Gaps::parse(&rest).unwrap().tail(Some(source.line_count())),
            Some(16)
        );
    }

    #[test]
    fn expand_handles_insertions_deletions_missing_newline_and_file_edges() {
        let c = ContextLines::index(b"one\r\ntwo\r\nthree".to_vec()).unwrap();
        let added = step("@@ -1,0 +2 @@\n+two\r\n", &c, 0, Direction::Up);
        assert_eq!(added, "@@ -1,1 +1,2 @@\n one\r\n+two\r\n");
        let deleted = step("@@ -2 +1,0 @@\n-removed\n", &c, 0, Direction::Up);
        assert_eq!(deleted, "@@ -1,2 +1,1 @@\n one\r\n-removed\n");
        let tail = step("@@ -2 +2 @@\n-before\n+two\r\n", &c, 1, Direction::Down);
        assert!(tail.ends_with(" three\n"));
        let gaps = Gaps::parse(&tail).unwrap();
        assert_eq!(gaps.tail(Some(3)), None);
        assert!(gaps.expand(&c, 1, Direction::Down).unwrap().is_none());
    }

    #[test]
    fn refuses_partial_hunks_mismatched_ranges_and_pathological_input() {
        for bad in [
            "",
            "@@ -2,4 +2,4 @@\n partial\n",
            "@@ -2 +3 @@\n-old\n+new\n",
            "@@ -2 +2 @@\n one\ndiff --git a/x b/x\n",
            "@@ -1 +2 @@\n-old\n+new\n",
        ] {
            assert!(Gaps::parse(bad).is_none());
        }
        assert!(ContextLines::index(vec![0; 8]).is_err());
        assert!(ContextLines::index(vec![b'\n'; MAX_LINES + 1]).is_err());
        let gaps = Gaps::parse("@@ -2 +2 @@\n-old\n+new\n").unwrap();
        let mut long = vec![b'x'; MAX_LINE + 1];
        long.extend_from_slice(b"\nnew\n");
        let source = ContextLines::index(long).unwrap();
        assert!(gaps.expand(&source, 0, Direction::Up).is_err());
        assert!(gaps.expand(&numbered(1), 0, Direction::Up).is_err());
    }
}
