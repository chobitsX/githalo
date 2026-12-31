use crate::tr;
use std::{path::Path, process::Command};

use super::StashEntry;
use crate::{
    git::{checked, is_oid, object_id, read_command},
    history::{self, ChangedFile},
    worktree::WorktreeTarget,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StashPart {
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StashFile {
    pub part: StashPart,
    pub change: ChangedFile,
}

struct StashParents {
    base: String,
    index: String,
    untracked: Option<String>,
}

/// Read each part of a stash by object ID, independent of its current reflog position.
pub fn files(target: &WorktreeTarget, entry: &StashEntry) -> Result<Vec<StashFile>, String> {
    let parents = StashParents::read(target, entry)?;
    let parts = [StashPart::Staged, StashPart::Unstaged]
        .into_iter()
        .chain(parents.untracked.as_ref().map(|_| StashPart::Untracked));
    let mut files = Vec::new();
    for part in parts {
        let mut command = parents.comparison(&target.root, &entry.oid, part)?;
        let changes = history::changed_files_from(&mut command)?;
        files.extend(changes.into_iter().map(|change| StashFile { part, change }));
    }
    Ok(files)
}

pub fn diff(
    target: &WorktreeTarget,
    entry: &StashEntry,
    file: &StashFile,
) -> Result<String, String> {
    diff_with_context(target, entry, file, false)
}

pub fn diff_with_context(
    target: &WorktreeTarget,
    entry: &StashEntry,
    file: &StashFile,
    full_context: bool,
) -> Result<String, String> {
    diff_with_options(
        target,
        entry,
        file,
        history::DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
    .map(|s| s.to_string())
}

pub fn diff_with_options(
    target: &WorktreeTarget,
    entry: &StashEntry,
    file: &StashFile,
    options: history::DiffQueryOptions,
) -> Result<crate::diff_encoding::DiffText, String> {
    let parents = StashParents::read(target, entry)?;
    let mut command = parents.comparison(&target.root, &entry.oid, file.part)?;
    history::file_diff_from_with_options(&mut command, &file.change, options)
}

impl StashParents {
    fn read(target: &WorktreeTarget, entry: &StashEntry) -> Result<Self, String> {
        entry.verify_target(target)?;
        let mut parents = parent_oids(&target.root, &entry.oid)?.into_iter();
        let (Some(base), Some(index), untracked, None) = (
            parents.next(),
            parents.next(),
            parents.next(),
            parents.next(),
        ) else {
            return Err(tr!(STASH_CONTENT_STASH_COMMIT_HAS_INVALID_PARENTS).into());
        };
        if base != entry.base_oid {
            return Err(tr!(STASH_CONTENT_STASH_BASE_COMMIT_DOES_NOT_MATCH_SELECTED_ENTRY).into());
        }
        Ok(Self {
            base,
            index,
            untracked,
        })
    }

    fn comparison(&self, root: &Path, oid: &str, part: StashPart) -> Result<Command, String> {
        // Git stores the original HEAD, the saved index, and optionally an untracked root commit.
        let (old, new) = match part {
            StashPart::Staged => (Some(self.base.as_str()), self.index.as_str()),
            StashPart::Unstaged => (Some(self.index.as_str()), oid),
            StashPart::Untracked => {
                let untracked = self
                    .untracked
                    .as_deref()
                    .ok_or(tr!(STASH_CONTENT_STASH_DOES_NOT_CONTAIN_UNTRACKED_FILES))?;
                if !parent_oids(root, untracked)?.is_empty() {
                    return Err(tr!(
                        STASH_CONTENT_UNTRACKED_FILES_COMMIT_STASH_MUST_BE_ROOT_COMMIT
                    )
                    .into());
                }
                (None, untracked)
            }
        };
        let mut command = history::diff_tree(root);
        command
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_ATTR_SOURCE", new)
            .arg("--submodule=short")
            .args(old)
            .arg(new);
        Ok(command)
    }
}

fn parent_oids(root: &Path, oid: &str) -> Result<Vec<String>, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(STASH_CONTENT_INVALID_STASH_COMMIT_ID).into());
    }
    let raw = checked(
        read_command(root)
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args(["cat-file", "commit", oid]),
        tr!(STASH_CONTENT_FAILED_READ_STASH_COMMIT),
    )?;
    raw.split(|&byte| byte == b'\n')
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix(b"parent "))
        .map(object_id)
        .collect()
}
