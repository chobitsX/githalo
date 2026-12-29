//! Export committed trees only. All APIs that touch Git or disk run on a worker.
mod git_stream;
mod write;

use crate::{
    git::{is_oid, read_command},
    tr,
};
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
pub use write::{Format, Progress, Report, Request, valid_name};

const MAX_FILES: usize = 200_000;
const MAX_BYTES: usize = 32 * 1024 * 1024;
fn limit() -> String {
    tr!(ARCHIVE_LIMIT).into()
}
fn invalid() -> String {
    tr!(ARCHIVE_READ_ERROR).into()
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn text(b: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(b).map_err(|_| tr!(ARCHIVE_PATH_INVALID).to_string())
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err(tr!(ARCHIVE_CANCELLED).into());
    }
    Ok(())
}
fn validate_path(path: &str) -> Result<(), String> {
    if path.len() > 4096
        || path.contains(['\\', '\0'])
        || path.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || part.eq_ignore_ascii_case(".git")
                || part.contains(':')
        })
    {
        return Err(tr!(ARCHIVE_PATH_INVALID).into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Snapshot,
    Added,
    Modified,
    Renamed,
    Deleted,
    Excluded,
}

#[derive(Debug)]
pub struct Entry {
    pub path: String,
    pub change: Change,
    pub previous: Option<String>,
}

#[derive(Debug)]
pub struct Manifest {
    pub oid: String,
    pub base: Option<String>,
    /// Exclusions and deletions follow selectable files. Stable source indices
    /// are shared by the tree, the filtered view and the writer.
    pub files: Vec<Entry>,
    pub selectable: usize,
    pub added: usize,
    pub renamed: usize,
    pub deleted: usize,
}

#[derive(Clone, Copy)]
pub enum Scope<'a> {
    Snapshot,
    Commit,
    Between(&'a str),
}

fn first_parent(root: &Path, oid: &str, cancel: &AtomicBool) -> Result<Option<String>, String> {
    let mut cmd = read_command(root);
    cmd.args(["cat-file", "commit", oid]);
    let raw = git_stream::read(cmd, None, 8 * 1024 * 1024, cancel)?;
    let mut lines = raw.split(|b| *b == b'\n');
    if !lines.next().is_some_and(|s| s.starts_with(b"tree ")) {
        return Err(invalid());
    }
    // Read the actual object so a shallow boundary is never mistaken for a root.
    lines
        .next()
        .and_then(|l| l.strip_prefix(b"parent "))
        .map(crate::git::object_id)
        .transpose()
}

/// Build on demand. A two-tip comparison only reads changes, never both trees.
pub fn manifest(
    root: &Path,
    oid: &str,
    scope: Scope<'_>,
    cancel: &AtomicBool,
) -> Result<Manifest, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(invalid());
    }
    let base = match scope {
        Scope::Between(base) if is_oid(base.as_bytes()) => Some(base.to_owned()),
        Scope::Between(_) => return Err(invalid()),
        Scope::Commit => first_parent(root, oid, cancel)?,
        Scope::Snapshot => None,
    };
    let mut cmd = read_command(root);
    if let Some(base) = &base {
        cmd.args([
            "diff-tree",
            "-r",
            "-z",
            "--no-commit-id",
            "--no-abbrev",
            "--raw",
            "--no-ext-diff",
            "-M",
            "-l200",
            base,
            oid,
            "--",
        ]);
    } else {
        cmd.args(["ls-tree", "-rz", oid, "--"]);
    }
    let raw = git_stream::read(cmd, None, MAX_BYTES, cancel)?;
    let mut parts = raw.split(|b| *b == 0);
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut deleted = 0;
    while let Some(header) = parts.next().filter(|b| !b.is_empty()) {
        if files.len() + skipped.len() >= MAX_FILES {
            return Err(limit());
        }
        if (files.len() + skipped.len()).is_multiple_of(256) {
            check(cancel)?
        }
        let mut previous = None;
        let (mode, path, change) = if base.is_some() {
            let mut fields = text(header)?.split(' ');
            let mode = fields.nth(1).ok_or_else(invalid)?;
            let code = fields
                .nth(2)
                .and_then(|s| s.as_bytes().first())
                .ok_or_else(invalid)?;
            let mut path = text(parts.next().ok_or_else(invalid)?)?;
            let change = match code {
                b'A' => Change::Added,
                b'D' => Change::Deleted,
                b'M' | b'T' => Change::Modified,
                b'R' | b'C' => {
                    previous = Some(path.to_owned());
                    path = text(parts.next().ok_or_else(invalid)?)?;
                    Change::Renamed
                }
                _ => return Err(invalid()),
            };
            (mode, path, change)
        } else {
            let (info, path) = text(header)?.split_once('\t').ok_or_else(invalid)?;
            (
                info.split(' ').next().unwrap_or_default(),
                path,
                if matches!(scope, Scope::Commit) {
                    Change::Added
                } else {
                    Change::Snapshot
                },
            )
        };
        validate_path(path)?;
        let mut entry = Entry {
            path: path.to_owned(),
            change,
            previous,
        };
        match mode {
            "160000" => {
                entry.change = Change::Excluded;
                skipped.push(entry)
            }
            "000000" if change == Change::Deleted => {
                deleted += 1;
                skipped.push(entry)
            }
            "100644" | "100755" | "120000" => files.push(entry),
            _ => return Err(invalid()),
        }
    }
    drop(raw);
    let ignored = ignored_paths(root, oid, &files, cancel)?;
    let mut added = 0;
    let mut renamed = 0;
    let mut kept = Vec::with_capacity(files.len());
    for mut entry in files {
        let path = entry.path.as_str();
        if ignored.contains(path)
            || path
                .match_indices('/')
                .any(|(i, _)| ignored.contains(&path[..i]))
        {
            entry.change = Change::Excluded;
            skipped.push(entry);
        } else {
            added += usize::from(entry.change == Change::Added);
            renamed += usize::from(entry.change == Change::Renamed);
            kept.push(entry);
        }
    }
    let selectable = kept.len();
    kept.extend(skipped);
    Ok(Manifest {
        oid: oid.into(),
        base,
        files: kept,
        selectable,
        added,
        renamed,
        deleted,
    })
}

fn ignored_paths(
    root: &Path,
    oid: &str,
    files: &[Entry],
    cancel: &AtomicBool,
) -> Result<HashSet<String>, String> {
    if files.is_empty() {
        return Ok(HashSet::new());
    }
    let mut input = Vec::new();
    let mut dirs = HashSet::new();
    let mut add = |p: &str| -> Result<(), String> {
        if input.len() + p.len() + 1 > MAX_BYTES {
            return Err(limit());
        }
        input.extend_from_slice(p.as_bytes());
        input.push(0);
        Ok(())
    };
    for file in files {
        add(&file.path)?;
        for (i, _) in file.path.rmatch_indices('/') {
            let d = &file.path[..i];
            if !dirs.insert(d) {
                break;
            }
            add(d)?;
            add(&file.path[..=i])?;
        }
    }
    let mut cmd = read_command(root);
    cmd.args([
        "check-attr",
        "--source",
        oid,
        "--stdin",
        "-z",
        "export-ignore",
    ]);
    let raw = git_stream::read(cmd, Some(&input), MAX_BYTES * 2, cancel)?;
    let mut fields = raw.split(|b| *b == 0);
    let mut ignored = HashSet::new();
    for expected in input.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        if fields.next() != Some(expected) || fields.next() != Some(b"export-ignore") {
            return Err(invalid());
        }
        if fields.next().ok_or_else(invalid)? == b"set" {
            ignored.insert(text(expected)?.trim_end_matches('/').to_owned());
        }
    }
    Ok(ignored)
}

#[cfg(test)]
mod tests;
