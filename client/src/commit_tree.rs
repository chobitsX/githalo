//! One level of a committed tree. No index, checkout, pathspec, or recursive walk.

use crate::git;
use crate::project_files::{MAX_PREVIEW_BYTES, ProjectFileContent};
use crate::tr;
use std::ffi::OsString;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ITEMS: usize = 100_000;
const MAX_NAME: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Tree,
    File,
    Executable,
    Link,
    Submodule,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    Unavailable,
    Busy,
    Limit,
    Timeout,
    Invalid,
    Cancelled,
}

// Keep names and object IDs in Git's original buffer. Evicting a wide
// directory then frees two buffers instead of thousands of individual strings.
#[derive(Debug)]
struct Record {
    kind: Kind,
    oid: u32,
    name: u32,
    end: u32,
}

#[derive(Debug)]
pub struct Directory {
    bytes: Vec<u8>,
    rows: Vec<Record>,
}

pub struct Entry<'a> {
    pub kind: Kind,
    pub oid: &'a str,
    pub name: OsString,
}

impl Directory {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn memory_usage(&self) -> usize {
        self.bytes.capacity() + self.rows.capacity() * size_of::<Record>()
    }

    /// Git sorts a tree name as if it ended in '/'. The parser keeps the
    /// relative order within each of the two groups. No lossy path keys.
    pub fn position(&self, name: &std::ffi::OsStr, directory: bool) -> Option<usize> {
        let split = self.rows.partition_point(|row| row.kind == Kind::Tree);
        let (start, rows) = if directory {
            (0, &self.rows[..split])
        } else {
            (split, &self.rows[split..])
        };
        let key = name.as_encoded_bytes();
        let slash = directory.then_some(b'/');
        rows.binary_search_by(|row| {
            let raw = &self.bytes[row.name as usize..row.end as usize];
            raw.iter()
                .copied()
                .chain(slash)
                .cmp(key.iter().copied().chain(slash))
        })
        .ok()
        .map(|index| start + index)
    }

    pub fn entry(&self, index: usize) -> Option<Entry<'_>> {
        let row = self.rows.get(index)?;
        let name = row.name as usize;
        Some(Entry {
            kind: row.kind,
            oid: std::str::from_utf8(&self.bytes[row.oid as usize..name - 1]).ok()?,
            name: git::os_string(&self.bytes[name..row.end as usize]).ok()?,
        })
    }
}

/// The root accepts a full commit ID. Children come directly from the parent
/// tree's object IDs, even for names containing tabs, newlines or colons.
pub fn read_directory(
    root: &Path,
    oid: &str,
    live: impl Fn() -> bool + Sync,
) -> Result<Directory, Failure> {
    if !git::is_oid(oid.as_bytes()) {
        return Err(Failure::Invalid);
    }
    let deadline = Instant::now() + TIMEOUT;
    let check = || {
        if !live() {
            Err(Failure::Cancelled)
        } else if Instant::now() >= deadline {
            Err(Failure::Timeout)
        } else {
            Ok(())
        }
    };
    let mut cmd = git::read_command(root);
    cmd.args(["ls-tree", "-z", "--full-tree", oid, "--"]);
    let result = git::read_process::read_bounded(cmd, None, MAX_BYTES, &|| check().is_ok());
    check()?;
    parse(result.ok_or(Failure::Unavailable)?, check)
}

/// Use the exact blob from the listing, never a disk path or a symlink target.
pub fn read_file(
    root: &Path,
    oid: &str,
    live: impl Fn() -> bool + Sync,
) -> Result<ProjectFileContent, String> {
    if !git::is_oid(oid.as_bytes()) {
        return Err(tr!(LOG_SNAPSHOT_INVALID).into());
    }
    let deadline = Instant::now() + TIMEOUT;
    let mut cmd = git::read_command(root);
    cmd.args(["cat-file", "blob", oid]);
    let bytes = git::read_process::read_bounded(cmd, None, MAX_PREVIEW_BYTES, &|| {
        live() && Instant::now() < deadline
    })
    .ok_or_else(|| tr!(LOG_SNAPSHOT_FILE_UNAVAILABLE).to_owned())?;
    preview(&bytes)
}

fn preview(bytes: &[u8]) -> Result<ProjectFileContent, String> {
    if bytes.len() > MAX_PREVIEW_BYTES {
        return Err(tr!(LOG_SNAPSHOT_FILE_LIMIT).into());
    }
    let total_bytes = bytes.len() as u64;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Ok(ProjectFileContent::Binary { total_bytes });
    }
    if bytes
        .split(|&c| c == b'\n')
        .enumerate()
        .any(|(i, line)| i >= 50_000 || line.len() > 16 * 1024)
    {
        return Err(tr!(LOG_SNAPSHOT_FILE_LIMIT).into());
    }
    Ok(ProjectFileContent::Text {
        content: String::from_utf8_lossy(bytes).into_owned(),
        total_bytes,
        truncated: false,
        encoding: crate::project_files::TextEncoding::Utf8,
    })
}

fn parse(bytes: Vec<u8>, check: impl Fn() -> Result<(), Failure>) -> Result<Directory, Failure> {
    if bytes.len() > MAX_BYTES {
        return Err(Failure::Limit);
    }
    let mut trees = Vec::new();
    let mut files = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let count = trees.len() + files.len();
        if count == MAX_ITEMS {
            return Err(Failure::Limit);
        }
        if count % 256 == 0 {
            check()?;
        }
        let start = offset;
        let len = bytes[start..]
            .iter()
            .position(|&b| b == 0)
            .ok_or(Failure::Invalid)?;
        offset += len + 1;
        let (header, name) =
            git::split_at_byte(&bytes[start..start + len], b'\t').ok_or(Failure::Invalid)?;
        let (mode, rest) = git::split_at_byte(header, b' ').ok_or(Failure::Invalid)?;
        let (ty, oid) = git::split_at_byte(rest, b' ').ok_or(Failure::Invalid)?;
        let kind = match (mode, ty) {
            (b"040000", b"tree") => Kind::Tree,
            (b"100644", b"blob") => Kind::File,
            (b"100755", b"blob") => Kind::Executable,
            (b"120000", b"blob") => Kind::Link,
            (b"160000", b"commit") => Kind::Submodule,
            _ => return Err(Failure::Invalid),
        };
        if !git::is_oid(oid) || name.is_empty() || name.len() > MAX_NAME || name.contains(&b'/') {
            return Err(Failure::Invalid);
        }
        let native = git::os_string(name).map_err(|_| Failure::Invalid)?;
        if !matches!(Path::new(&native).components().next(), Some(Component::Normal(part)) if part == native)
        {
            return Err(Failure::Invalid);
        }
        let entry = Record {
            kind,
            oid: (start + header.len() - oid.len()) as u32,
            name: (start + header.len() + 1) as u32,
            end: (start + len) as u32,
        };
        if kind == Kind::Tree {
            trees.push(entry);
        } else {
            files.push(entry);
        }
    }
    trees.append(&mut files);
    Ok(Directory { bytes, rows: trees })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_respects_git_order_and_preserves_literal_names() {
        let oid = "a".repeat(40);
        let mut bytes = Vec::new();
        for name in ["foo.bar", "foo", "foo0", "目录"] {
            bytes.extend(format!("040000 tree {oid}\t{name}\0").as_bytes());
        }
        for name in ["a", "a.b", "a0", "b\tc", "脚本"] {
            bytes.extend(format!("100644 blob {oid}\t{name}\0").as_bytes());
        }
        let dir = parse(bytes, || Ok(())).unwrap();
        for i in 0..dir.len() {
            let entry = dir.entry(i).unwrap();
            assert_eq!(dir.position(&entry.name, entry.kind == Kind::Tree), Some(i));
            assert_eq!(dir.position(&entry.name, entry.kind != Kind::Tree), None);
        }
        assert_eq!(dir.position("missing".as_ref(), false), None);
    }

    #[test]
    fn locate_last_file_in_wide_directory() {
        let oid = "b".repeat(40);
        let mut bytes = Vec::new();
        for index in 0..MAX_ITEMS {
            bytes.extend(format!("100644 blob {oid}\tfile-{index:06}\0").as_bytes());
        }
        let dir = parse(bytes, || Ok(())).unwrap();
        assert_eq!(dir.position("file-099999".as_ref(), false), Some(99_999));
    }

    #[test]
    fn folders_first_preserves_raw_names_and_special_modes() {
        for oid in ["f".repeat(40), "a".repeat(64)] {
            let raw = format!(
                "100755 blob {oid}\t1-file\0\
                               040000 tree {oid}\t目录\0\
                               120000 blob {oid}\ta\tb\nc\0\
                               160000 commit {oid}\tmodule\0"
            );
            let dir = parse(raw.into_bytes(), || Ok(())).unwrap();
            assert_eq!(dir.len(), 4);
            assert_eq!(dir.entry(0).unwrap().kind, Kind::Tree);
            assert_eq!(dir.entry(0).unwrap().name, "目录");
            assert_eq!(dir.entry(1).unwrap().kind, Kind::Executable);
            assert_eq!(dir.entry(2).unwrap().kind, Kind::Link);
            assert_eq!(dir.entry(2).unwrap().name, "a\tb\nc");
            assert_eq!(dir.entry(3).unwrap().kind, Kind::Submodule);
            assert_eq!(dir.entry(3).unwrap().oid, oid);
        }
    }

    #[test]
    fn rejects_partial_records_traversal_invalid_ids_and_overflow() {
        let oid = "a".repeat(40);
        for name in ["..\0", "a/b\0", "missing-nul", "\0"] {
            assert_eq!(
                parse(format!("100644 blob {oid}\t{name}").into_bytes(), || Ok(())).unwrap_err(),
                Failure::Invalid
            );
        }
        assert!(parse(vec![], || Ok(())).unwrap().is_empty());
        assert_eq!(
            read_directory(Path::new("."), "HEAD", || true).unwrap_err(),
            Failure::Invalid
        );
        assert_eq!(
            read_directory(Path::new("."), &oid, || false).unwrap_err(),
            Failure::Cancelled
        );
        assert_eq!(
            parse(vec![0; MAX_BYTES + 1], || Ok(())).unwrap_err(),
            Failure::Limit
        );
    }

    #[test]
    fn preview_limits_bytes_lines_and_pathological_single_lines() {
        assert!(preview(&vec![0; MAX_PREVIEW_BYTES + 1]).is_err());
        assert!(preview(&vec![b'\n'; 50_001]).is_err());
        assert!(preview(&vec![b'x'; 16 * 1024 + 1]).is_err());
        assert!(matches!(
            preview(b"a\0").unwrap(),
            ProjectFileContent::Binary { total_bytes: 2 }
        ));
        assert!(matches!(
            preview(b"").unwrap(),
            ProjectFileContent::Text { total_bytes: 0, .. }
        ));
    }
}
