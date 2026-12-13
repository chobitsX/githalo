//! Repository-wide stashes and operations bound to the selected checkout.

use crate::i18n::LocalizedText;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    path::PathBuf,
    process::{Command, Output},
    sync::Arc,
};

use crate::{
    git::{self, WorktreeIdentity, checked, failure, line_content, object_id, os_string, run},
    staging::ChangesHead,
    worktree::WorktreeTarget,
};

mod content;
mod obstructions;
mod removal;
mod save;

pub use content::{StashFile, StashPart, diff, diff_with_context, diff_with_options, files};
pub use save::save_stash;

const STASH_REF: &str = "refs/stash";
const STALE_WORKTREE: LocalizedText = msg::STASH_WORKTREE_CURRENT_BRANCH_OR_HEAD_CHANGED_REFRESH;
const STALE_ENTRY: LocalizedText = msg::STASH_SELECTED_STASH_WAS_REMOVED_OR_SAVED_AGAIN;
const AMBIGUOUS_ENTRY: LocalizedText =
    msg::STASH_DUPLICATE_OBJECT_IDS_STASH_LIST_PREVENT_IDENTIFYING;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StashSnapshot {
    identity: Arc<CheckoutIdentity>,
    head: ChangesHead,
    entries: Vec<StashEntry>,
}

impl StashSnapshot {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.identity.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn entries(&self) -> &[StashEntry] {
        &self.entries
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StashEntry {
    pub index: usize,
    pub oid: String,
    pub base_oid: String,
    pub message: String,
    identity: Arc<CheckoutIdentity>,
    log: ReflogEntry,
    parent_count: usize,
}

impl StashEntry {
    pub fn saved_at_secs(&self) -> Option<i64> {
        std::str::from_utf8(&self.log.date)
            .ok()?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    pub(crate) fn verify_target(&self, target: &WorktreeTarget) -> Result<(), String> {
        if &self.identity.worktree != target
            || self.identity.as_ref() != &CheckoutIdentity::read(target)?
        {
            return Err(tr!(STASH_WORKTREE_OR_PATH_SELECTED_STASH_CHANGED).into());
        }
        Ok(())
    }

    pub(crate) fn same_log_entry(&self, other: &Self) -> bool {
        self.oid == other.oid && self.base_oid == other.base_oid && self.log == other.log
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StashSaveOptions {
    pub message: String,
    pub include_untracked: bool,
    pub keep_index: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StashSaveOutcome {
    Saved { oid: String },
    NoChanges,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StashRestoreMode {
    Apply { restore_index: bool },
    Pop { restore_index: bool },
    Branch { name: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StashRestoreOutcome {
    Applied,
    Popped,
    Branched { name: String },
}

pub fn read_stashes(target: &WorktreeTarget) -> Result<StashSnapshot, String> {
    let identity = Arc::new(CheckoutIdentity::read(target)?);
    let head = identity.head()?;
    let entries = read_entries(&identity)?;
    identity.verify_head(&head)?;
    Ok(StashSnapshot {
        identity,
        head,
        entries,
    })
}

/// Apply by object ID. Pop and branch restoration remove the original entry
/// only after Git successfully applies it.
pub fn restore_stash(
    snapshot: &StashSnapshot,
    entry: &StashEntry,
    mode: &StashRestoreMode,
) -> Result<StashRestoreOutcome, String> {
    verify_selection(snapshot, entry)?;
    let identity = &snapshot.identity;
    let entries = read_entries(identity)?;
    if !entries.iter().any(|item| item.same_log_entry(entry)) {
        return Err(STALE_ENTRY.get().into());
    }
    if !matches!(entry.parent_count, 2 | 3) {
        return Err(tr!(STASH_CANNOT_RESTORE_GIT_OBJECT_BECAUSE_STASH_PARENTS).into());
    }
    if !matches!(mode, StashRestoreMode::Apply { .. }) {
        find_entry(&snapshot.entries, entry)
            .and_then(|_| find_entry(&entries, entry))
            .and_then(|_| removal::preflight(identity, &entries))
            .map_err(|error| tr_format!(StashChooseApplyKeepEntry, error))?;
    }
    if !conflicts(identity)?.is_empty() {
        return Err(with_conflicts(
            identity,
            tr!(STASH_RESOLVE_CONFLICTS_CURRENT_WORKTREE_BEFORE_RESTORING_STASH).into(),
        ));
    }
    match mode {
        StashRestoreMode::Apply { restore_index } => {
            apply_stash(identity, &snapshot.head, entry, *restore_index)?;
            Ok(StashRestoreOutcome::Applied)
        }
        StashRestoreMode::Pop { restore_index } => {
            apply_stash(identity, &snapshot.head, entry, *restore_index)?;
            removal::remove(identity, &snapshot.head, entry).map_err(|error| {
                tr_format!(StashAppliedStashFailedRemoveEntry, oid = entry.oid, error)
            })?;
            Ok(StashRestoreOutcome::Popped)
        }
        StashRestoreMode::Branch { name } => {
            obstructions::check(identity, entry, true)?;
            restore_branch(snapshot, entry, name)
        }
    }
}

/// Call after the user confirms removing this single entry.
pub fn drop_stash(snapshot: &StashSnapshot, entry: &StashEntry) -> Result<(), String> {
    verify_selection(snapshot, entry)?;
    find_entry(&snapshot.entries, entry)?;
    removal::remove(&snapshot.identity, &snapshot.head, entry)
}

fn apply_stash(
    identity: &Arc<CheckoutIdentity>,
    head: &ChangesHead,
    entry: &StashEntry,
    restore_index: bool,
) -> Result<(), String> {
    obstructions::check(identity, entry, restore_index)?;
    identity.verify_head(head)?;
    let index = if restore_index {
        "--index"
    } else {
        "--no-index"
    };
    let output = run(identity
        .command()
        .args(["stash", "apply", index, "--", &entry.oid]))?;
    if !output.status.success() {
        return Err(apply_failure(identity, entry, &output));
    }
    identity
        .verify_head(head)
        .map_err(|error| tr_format!(StashGitAppliedStashCheckWorkingTree, oid = entry.oid, error))
}

fn restore_branch(
    snapshot: &StashSnapshot,
    entry: &StashEntry,
    name: &str,
) -> Result<StashRestoreOutcome, String> {
    let identity = &snapshot.identity;
    if name.starts_with('-') || name == "@" {
        return Err(tr!(COMMON_ENTER_VALID_NEW_BRANCH_NAME).into());
    }
    let checked_name = checked(
        identity
            .command()
            .args(["check-ref-format", "--branch", name]),
        tr!(COMMON_INVALID_BRANCH_NAME),
    )?;
    if line_content(&checked_name)? != name.as_bytes() {
        return Err(tr!(COMMON_ENTER_VALID_NEW_BRANCH_NAME).into());
    }
    identity.verify_head(&snapshot.head)?;
    let expected = ChangesHead {
        branch_ref: Some(format!("refs/heads/{name}").into()),
        oid: Some(entry.base_oid.clone()),
    };
    let output = run(identity.command().args([
        "switch",
        "--no-guess",
        "--no-overwrite-ignore",
        "--no-recurse-submodules",
        "--no-track",
        "--create",
        name,
        "--",
        &entry.base_oid,
    ]))?;
    if !output.status.success() {
        let message = operation_failure(tr!(STASH_FAILED_SWITCH_NEW_BRANCH_STASH_BASE), &output);
        if identity.verify_head(&expected).is_ok() {
            return Err(tr_format!(
                StashCreatedSwitchedBranchGitThenReportedError,
                name,
                message
            ));
        }
        return Err(message);
    }
    let prefix = || tr_format!(StashCreatedSwitchedBranch, name);
    find_entry(
        &read_entries(identity)
            .map_err(|error| tr_format!(StashValueError, value = prefix(), error))?,
        entry,
    )
    .map_err(|error| tr_format!(StashValueError, value = prefix(), error))?;
    apply_stash(identity, &expected, entry, true)
        .map_err(|error| format!("{error}\n{}", prefix()))?;
    removal::remove(identity, &expected, entry).map_err(|error| {
        tr_format!(
            StashRestoredStashFailedRemoveEntry,
            value = prefix(),
            oid = entry.oid,
            error
        )
    })?;
    Ok(StashRestoreOutcome::Branched { name: name.into() })
}

fn conflicts(identity: &CheckoutIdentity) -> Result<BTreeSet<OsString>, String> {
    let output = checked(
        identity
            .command()
            .args(["ls-files", "--unmerged", "-z", "--"]),
        tr!(COMMON_FAILED_CHECK_WORKTREE_CONFLICTS),
    )?;
    output
        .split(|&byte| byte == 0)
        .filter(|row| !row.is_empty())
        .map(|row| {
            let (_, path) = git::split_at_byte(row, b'\t')
                .ok_or(tr!(COMMON_GIT_RETURNED_INVALID_CONFLICT_PATH))?;
            os_string(path)
        })
        .collect()
}

fn with_conflicts(identity: &CheckoutIdentity, message: String) -> String {
    match conflicts(identity) {
        Ok(paths) if !paths.is_empty() => {
            let paths: Vec<_> = paths.iter().map(|path| format!("{path:?}")).collect();
            tr_format!(
                StashConflictedFiles,
                message,
                value = paths.join(tr!(LIST_SEPARATOR))
            )
        }
        _ => message,
    }
}

fn apply_failure(identity: &Arc<CheckoutIdentity>, entry: &StashEntry, output: &Output) -> String {
    let short_oid = &entry.oid[..12];
    let stash_state = match read_entries(identity) {
        Ok(entries)
            if entries
                .iter()
                .any(|candidate| candidate.same_log_entry(entry)) =>
        {
            tr!(STASH_WAS_KEPT)
        }
        Ok(_) => tr!(STASH_NO_LONGER_LISTED),
        Err(_) => tr!(STASH_MAY_OR_MAY_NOT_HAVE_BEEN_KEPT),
    };
    let retention = tr_format!(StashOriginalStash, short_oid, stash_state);
    let details = operation_failure(tr!(STASH_GIT_COULD_NOT_APPLY_STASH), output);
    let heading = match conflicts(identity) {
        Ok(paths) if !paths.is_empty() => {
            let paths: Vec<_> = paths.iter().map(|path| format!("{path:?}")).collect();
            tr_format!(
                StashConflictsDuringRestoreConflictedFiles,
                retention,
                value = paths.join(tr!(LIST_SEPARATOR))
            )
        }
        _ => {
            let git_headline = String::from_utf8_lossy(&output.stderr);
            let git_headline = git_headline
                .trim()
                .lines()
                .next()
                .unwrap_or(tr!(STASH_GIT_COULD_NOT_APPLY_STASH));
            format!("{git_headline} · {retention}")
        }
    };
    format!("{heading}\n{details}\nStash {}", entry.oid)
}

fn operation_failure(task: &str, output: &Output) -> String {
    if output.stderr.iter().all(u8::is_ascii_whitespace) {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stdout = stdout.trim();
        if !stdout.is_empty() {
            return tr_format!(CommonTaskStdout, task, stdout);
        }
    }
    failure(task, output)
}

fn ensure_direct_stash(identity: &CheckoutIdentity) -> Result<(), String> {
    let output =
        run(identity
            .command()
            .args(["symbolic-ref", "--quiet", "--no-recurse", STASH_REF]))?;
    match output.status.code() {
        Some(1) => Ok(()),
        Some(0) => Err(tr!(STASH_REFS_STASH_SYMBOLIC_REFERENCE_CANNOT_SAFELY_MODIFY).into()),
        _ => Err(failure(tr!(STASH_FAILED_VERIFY_STASH_REFERENCE), &output)),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CheckoutIdentity {
    worktree: WorktreeTarget,
    git: WorktreeIdentity,
    common_dir: PathBuf,
    #[cfg(unix)]
    common_filesystem_id: (u64, u64),
}

impl CheckoutIdentity {
    fn read(target: &WorktreeTarget) -> Result<Self, String> {
        let (git, common_dir) = git::worktree_and_common(&target.root)?;
        #[cfg(unix)]
        let common_filesystem_id = {
            use std::os::unix::fs::MetadataExt;
            let stat = common_dir
                .metadata()
                .map_err(|e| tr_format!(StashFailedIdentifyCommonGitDirectory, e))?;
            (stat.dev(), stat.ino())
        };
        Ok(Self {
            worktree: target.clone(),
            git,
            common_dir,
            #[cfg(unix)]
            common_filesystem_id,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = git::worktree_command(&self.worktree.root, &self.git.git_dir);
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").env("LC_ALL", "C");
        cmd
    }

    fn head(&self) -> Result<ChangesHead, String> {
        if let Some((branch_ref, oid)) =
            git::try_read_head_and_oid(&self.git.git_dir, &self.common_dir)
        {
            return Ok(ChangesHead {
                branch_ref,
                oid: Some(oid),
            });
        }
        let head = run(self.command().args(["symbolic-ref", "--quiet", "HEAD"]))?;
        let branch_ref = match head.status.code() {
            Some(0) => Some(os_string(line_content(&head.stdout)?)?),
            Some(1) => None,
            _ => {
                return Err(failure(tr!(COMMON_FAILED_READ_CURRENT_BRANCH), &head));
            }
        };
        let oid = run(self
            .command()
            .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]))?;
        let oid = match oid.status.code() {
            Some(0) => Some(object_id(line_content(&oid.stdout)?)?),
            Some(1) if branch_ref.is_some() => None,
            _ => {
                return Err(failure(tr!(COMMON_FAILED_READ_CURRENT_COMMIT), &oid));
            }
        };
        Ok(ChangesHead { branch_ref, oid })
    }

    fn verify_head(&self, expected: &ChangesHead) -> Result<(), String> {
        if &Self::read(&self.worktree)? != self || &self.head()? != expected {
            return Err(STALE_WORKTREE.get().into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ReflogEntry {
    date: Vec<u8>,
    name: Vec<u8>,
    email: Vec<u8>,
    message: Vec<u8>,
}

fn read_entries(identity: &Arc<CheckoutIdentity>) -> Result<Vec<StashEntry>, String> {
    // 非 reftable 仓库快速判空：当 loose `refs/stash` 与 `packed-refs` 均不含 stash 引用时零子进程直接返回空列表。
    if !identity.common_dir.join("reftable").exists()
        && !identity.common_dir.join(STASH_REF).exists()
    {
        let packed_path = identity.common_dir.join("packed-refs");
        let absent_in_packed = match std::fs::metadata(&packed_path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Ok(meta) if meta.len() <= 4 * 1024 * 1024 => {
                std::fs::read(&packed_path).ok().is_some_and(|bytes| {
                    !bytes
                        .windows(STASH_REF.len())
                        .any(|w| w == STASH_REF.as_bytes())
                })
            }
            _ => false,
        };
        if absent_in_packed {
            return Ok(Vec::new());
        }
    }

    let data = checked(
        identity.command().args([
            "stash",
            "list",
            "-z",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--no-decorate",
            "--date=raw",
            "--format=tformat:%H%x00%P%x00%gD%x00%gn%x00%ge%x00%gs",
        ]),
        tr!(STASH_FAILED_READ_STASH_LIST),
    )?;
    let mut entries = Vec::new();
    let mut data = data.as_slice();
    while !data.is_empty() {
        let mut take = || {
            let (field, remaining) = git::split_at_byte(data, 0)
                .ok_or(tr!(STASH_GIT_RETURNED_INCOMPLETE_STASH_RECORD))?;
            data = remaining;
            Ok::<_, String>(field)
        };
        let oid = object_id(take()?)?;
        let parent_ids = take()?;
        let mut parents = parent_ids.split(|&b| b == b' ').filter(|p| !p.is_empty());
        let base_oid = parents
            .next()
            .map(object_id)
            .transpose()?
            .unwrap_or_default();
        let parent_count = usize::from(!base_oid.is_empty()) + parents.count();
        let raw_date = take()?;
        let date = raw_date
            .strip_prefix(b"refs/stash@{")
            .and_then(|s| s.strip_suffix(b"}"))
            .ok_or(tr!(STASH_GIT_RETURNED_INVALID_STASH_TIMESTAMP))?;
        let log = ReflogEntry {
            date: date.to_vec(),
            name: take()?.to_vec(),
            email: take()?.to_vec(),
            message: take()?.to_vec(),
        };
        entries.push(StashEntry {
            index: entries.len(),
            oid,
            base_oid,
            message: String::from_utf8_lossy(&log.message).into_owned(),
            identity: identity.clone(),
            log,
            parent_count,
        });
    }
    Ok(entries)
}

fn find_entry<'a>(
    entries: &'a [StashEntry],
    selected: &StashEntry,
) -> Result<&'a StashEntry, String> {
    let mut matches = entries.iter().filter(|entry| entry.oid == selected.oid);
    let matched = matches.next().ok_or(STALE_ENTRY.get())?;
    if matches.next().is_some() {
        return Err(AMBIGUOUS_ENTRY.get().into());
    }
    if !matched.same_log_entry(selected) {
        return Err(STALE_ENTRY.get().into());
    }
    Ok(matched)
}

fn verify_selection(snapshot: &StashSnapshot, entry: &StashEntry) -> Result<(), String> {
    if snapshot.entries.get(entry.index) != Some(entry) {
        return Err(STALE_ENTRY.get().into());
    }
    snapshot.identity.verify_head(&snapshot.head)
}
