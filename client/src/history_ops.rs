//! History write operations: Undo Commit, Reset (Soft/Mixed/Hard/Keep), Revert with recovery, and Tags.

mod file_version;
pub use file_version::{FileVersion, RestoreReview, RestoreState};

use crate::i18n::LocalizedText;
use crate::i18n::WORKTREE_CHANGED;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
};

use crate::{
    git::{
        self, WorktreeIdentity, checked, failure, is_oid, line_content, object_id, os_string,
        ref_exists, run, worktree_identity,
    },
    history::{self, ChangedFile, Commit},
    rebase_ops::{self, RebaseStatus},
    staging::ChangesHead,
    worktree::WorktreeTarget,
};

const STALE_REVERT: LocalizedText = msg::HISTORY_REVERT_STATE_CHANGED_REFRESH_TRY_AGAIN;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResetMode {
    Soft,
    Mixed,
    Hard,
    Keep,
}

impl ResetMode {
    pub fn flag(self) -> &'static str {
        match self {
            Self::Soft => "--soft",
            Self::Mixed => "--mixed",
            Self::Hard => "--hard",
            Self::Keep => "--keep",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Soft => tr!(HISTORY_SOFT_KEEP_INDEX_WORKING_TREE),
            Self::Mixed => tr!(HISTORY_MIXED_RESET_INDEX_KEEP_WORKING_TREE),
            Self::Hard => tr!(HISTORY_HARD_DISCARD_ALL_STAGED_UNSTAGED_CHANGES),
            Self::Keep => tr!(HISTORY_KEEP_PRESERVE_NON_CONFLICTING_LOCAL_CHANGES),
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Soft => "Soft",
            Self::Mixed => "Mixed",
            Self::Hard => "Hard",
            Self::Keep => "Keep",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResetPreview {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    target: Commit,
    dirty_files: usize,
}

impl ResetPreview {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn target(&self) -> &Commit {
        &self.target
    }

    pub fn dirty_files(&self) -> usize {
        self.dirty_files
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UndoCommitOutcome {
    pub undone_oid: String,
    pub new_head_oid: String,
    pub undone_subject: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevertStatus {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    revert_head: String,
    commit_subject: String,
    commit_author: String,
    commit_date: String,
    conflicts: Vec<PathBuf>,
    empty_commit: bool,
}

impl RevertStatus {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn revert_head(&self) -> &str {
        &self.revert_head
    }

    pub fn commit_subject(&self) -> &str {
        &self.commit_subject
    }

    pub fn commit_author(&self) -> &str {
        &self.commit_author
    }

    pub fn commit_date(&self) -> &str {
        &self.commit_date
    }

    pub fn conflicts(&self) -> &[PathBuf] {
        &self.conflicts
    }

    pub fn is_empty_commit(&self) -> bool {
        self.empty_commit
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RevertPreview {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    commit: Commit,
    files: Vec<ChangedFile>,
}

impl RevertPreview {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn commit(&self) -> &Commit {
        &self.commit
    }

    pub fn files(&self) -> &[ChangedFile] {
        &self.files
    }

    pub fn is_merge_commit(&self) -> bool {
        self.commit.parents.len() > 1
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RevertOptions {
    /// 1-based parent number for reverting merge commits (`-m <n>`).
    pub mainline: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RevertOutcome {
    Reverted {
        new_head_oid: String,
    },
    Stopped {
        status: Box<RevertStatus>,
        details: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RevertAbortOutcome {
    Aborted { head_oid: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagInfo {
    pub name: String,
    pub oid: String,
    pub annotated: bool,
    pub subject: String,
}

/// Undo the most recent commit on the current branch (`git reset --soft HEAD^`), keeping its changes staged.
pub fn undo_last_commit(
    target: &WorktreeTarget,
    expected_head_oid: &str,
) -> Result<UndoCommitOutcome, String> {
    if !is_oid(expected_head_oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let head = checkout.head()?;
    if head.oid.as_deref() != Some(expected_head_oid) {
        return Err(tr!(HISTORY_ONLY_LATEST_COMMIT_BRANCH_CAN_BE_UNDONE).into());
    }
    let commit = checkout.commit_metadata(expected_head_oid)?;
    let Some(parent_oid) = commit.parents.first().cloned() else {
        return Err(tr!(HISTORY_CANNOT_UNDO_ROOT_COMMIT_BECAUSE_HAS_NO_PARENT).into());
    };
    checkout.verify_head(&head)?;
    let output = run(checkout
        .write_command()
        .args(["reset", "--soft", &parent_oid]))?;
    if !output.status.success() {
        return Err(operation_failure(
            tr!(HISTORY_FAILED_UNDO_LAST_COMMIT),
            &output,
        ));
    }
    let new_head = checkout.head()?;
    let new_head_oid = new_head
        .oid
        .ok_or(tr!(HISTORY_FAILED_READ_HEAD_AFTER_UNDOING_COMMIT))?;
    Ok(UndoCommitOutcome {
        undone_oid: commit.oid,
        new_head_oid,
        undone_subject: commit.subject,
    })
}

/// Build a confirmation preview for resetting the current checkout to `commit_oid`.
pub fn preview_reset(target: &WorktreeTarget, commit_oid: &str) -> Result<ResetPreview, String> {
    if !is_oid(commit_oid.as_bytes()) {
        return Err(tr!(HISTORY_INVALID_TARGET_COMMIT_ID).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let head = checkout.head()?;
    if head.oid.is_none() {
        return Err(tr!(HISTORY_CANNOT_RESET_BRANCH_NO_COMMITS).into());
    }
    let commit = checkout.commit_metadata(commit_oid)?;
    let dirty_files = checkout.dirty_file_count()?;
    checkout.verify_head(&head)?;
    Ok(ResetPreview {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        target: commit,
        dirty_files,
    })
}

/// Execute a previously previewed reset using `mode`.
pub fn execute_reset(preview: &ResetPreview, mode: ResetMode) -> Result<String, String> {
    let checkout = Checkout::read(&preview.worktree)?;
    if checkout.identity != preview.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&preview.head)?;
    checkout.ensure_idle()?;
    let output = run(checkout
        .write_command()
        .args(["reset", mode.flag(), &preview.target.oid]))?;
    if !output.status.success() {
        return Err(operation_failure(tr!(HISTORY_RESET_FAILED), &output));
    }
    let head = checkout.head()?;
    head.oid
        .ok_or_else(|| tr!(HISTORY_FAILED_READ_HEAD_AFTER_RESET).into())
}

/// Inspect whether the worktree currently has an in-progress revert (`REVERT_HEAD`).
pub fn read_revert_state(target: &WorktreeTarget) -> Result<Option<RevertStatus>, String> {
    let checkout = Checkout::read(target)?;
    let Some(revert_head) = checkout.pseudo_ref_oid("REVERT_HEAD")? else {
        return Ok(None);
    };
    let head = checkout.head()?;
    let commit = checkout.commit_metadata(&revert_head)?;
    let conflicts = checkout.unmerged_paths()?;
    let empty_commit = conflicts.is_empty() && checkout.is_cached_empty(&head)?;
    checkout.verify_head(&head)?;
    Ok(Some(RevertStatus {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        revert_head,
        commit_subject: commit.subject,
        commit_author: commit.author,
        commit_date: commit.date,
        conflicts,
        empty_commit,
    }))
}

/// Build a confirmation preview for reverting `commit_oid`.
pub fn preview_revert(target: &WorktreeTarget, commit_oid: &str) -> Result<RevertPreview, String> {
    if !is_oid(commit_oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.is_empty() {
        return Err(tr_format!(
            CommonResolveConflictsCurrentWorktreeFirst,
            value = join_paths(&conflicts)
        ));
    }
    let head = checkout.head()?;
    if head.oid.is_none() {
        return Err(tr!(HISTORY_CANNOT_REVERT_BRANCH_NO_COMMITS).into());
    }
    let commit = checkout.commit_metadata(commit_oid)?;
    let files = history::changed_files(&target.root, &commit.oid)?;
    checkout.verify_head(&head)?;
    Ok(RevertPreview {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        commit,
        files,
    })
}

/// Execute a previously previewed revert.
pub fn execute_revert(
    preview: &RevertPreview,
    options: &RevertOptions,
) -> Result<RevertOutcome, String> {
    let checkout = Checkout::read(&preview.worktree)?;
    if checkout.identity != preview.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&preview.head)?;
    checkout.ensure_idle()?;
    let existing_conflicts = checkout.unmerged_paths()?;
    if !existing_conflicts.is_empty() {
        return Err(tr_format!(
            CommonResolveConflictsCurrentWorktreeFirst,
            value = join_paths(&existing_conflicts)
        ));
    }
    let parent_count = preview.commit.parents.len();
    match (parent_count > 1, options.mainline) {
        (true, Some(mainline)) if (1..=parent_count).contains(&mainline) => {}
        (true, _) => {
            return Err(tr_format!(
                CommonMergeCommitHasParentsSpecifyValidMainline,
                parent_count
            ));
        }
        (false, Some(_)) => {
            return Err(tr!(COMMON_ONLY_MERGE_COMMITS_ACCEPT_MAINLINE_PARENT_M).into());
        }
        (false, None) => {}
    }

    let mut command = checkout.write_command();
    command.args(["revert", "--no-edit"]);
    if let Some(mainline) = options.mainline {
        command.args(["-m", &mainline.to_string()]);
    }
    command.arg(&preview.commit.oid);

    let output = run(&mut command)?;
    if output.status.success() {
        if let Some(status) = read_revert_state(&preview.worktree)? {
            return Ok(RevertOutcome::Stopped {
                status: Box::new(status),
                details: command_details(&output),
            });
        }
        let head = checkout.head()?;
        let new_head_oid = head.oid.ok_or(tr!(HISTORY_FAILED_READ_HEAD_AFTER_REVERT))?;
        return Ok(RevertOutcome::Reverted { new_head_oid });
    }
    if let Some(status) = read_revert_state(&preview.worktree)? {
        return Ok(RevertOutcome::Stopped {
            status: Box::new(status),
            details: command_details(&output),
        });
    }
    Err(operation_failure(tr!(HISTORY_REVERT_FAILED), &output))
}

/// Execute a batch revert for multiple commits ordered newest -> oldest.
pub fn execute_revert_batch(
    target: &WorktreeTarget,
    oids_newest_first: &[String],
) -> Result<RevertOutcome, String> {
    if oids_newest_first.is_empty() {
        return Err(tr!(COMMON_SELECT_LEAST_ONE_COMMIT).into());
    }
    for oid in oids_newest_first {
        if !is_oid(oid.as_bytes()) {
            return Err(tr!(COMMON_SELECTION_CONTAINS_INVALID_COMMIT_ID).into());
        }
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let existing_conflicts = checkout.unmerged_paths()?;
    if !existing_conflicts.is_empty() {
        return Err(tr_format!(
            CommonResolveConflictsCurrentWorktreeFirst,
            value = join_paths(&existing_conflicts)
        ));
    }
    let head = checkout.head()?;
    if head.oid.is_none() {
        return Err(tr!(HISTORY_CANNOT_REVERT_BRANCH_NO_COMMITS).into());
    }
    for oid in oids_newest_first {
        let commit = checkout.commit_metadata(oid)?;
        if commit.parents.len() > 1 {
            let short = oid.get(..8).unwrap_or(oid);
            return Err(tr_format!(
                HistoryRevertMergeCommitSeparatelySpecifyMainlineParent,
                short
            ));
        }
    }

    let mut command = checkout.write_command();
    command.args(["revert", "--no-edit"]);
    for oid in oids_newest_first {
        command.arg(oid);
    }

    let output = run(&mut command)?;
    if output.status.success() {
        if let Some(status) = read_revert_state(target)? {
            return Ok(RevertOutcome::Stopped {
                status: Box::new(status),
                details: command_details(&output),
            });
        }
        let head = checkout.head()?;
        let new_head_oid = head.oid.ok_or(tr!(HISTORY_FAILED_READ_HEAD_AFTER_REVERT))?;
        return Ok(RevertOutcome::Reverted { new_head_oid });
    }
    if let Some(status) = read_revert_state(target)? {
        return Ok(RevertOutcome::Stopped {
            status: Box::new(status),
            details: command_details(&output),
        });
    }
    Err(operation_failure(
        tr!(HISTORY_FAILED_REVERT_SELECTED_COMMITS),
        &output,
    ))
}

/// Stage a resolved conflict path during an in-progress revert.
pub fn mark_revert_resolved(status: &RevertStatus, path: &Path) -> Result<(), String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_revert_status(&checkout, status)?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.iter().any(|entry| entry == path) {
        return Err(tr!(COMMON_SELECTED_FILE_NO_LONGER_CONFLICT_LIST_REFRESH_STATUS).into());
    }
    let full = status.worktree.root.join(path);
    match fs::symlink_metadata(&full) {
        Ok(meta) => {
            if meta.is_file() && has_conflict_markers(&full)? {
                return Err(tr_format!(
                    CommonStillContainsConflictMarkersResolveSaveFileFirst,
                    path = path.display()
                ));
            }
            checked(
                checkout.write_command().args(["add", "--"]).arg(path),
                tr!(COMMON_FAILED_STAGE_RESOLVED_FILE),
            )?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            checked(
                checkout
                    .write_command()
                    .args(["rm", "--quiet", "--"])
                    .arg(path),
                tr!(COMMON_FAILED_RECORD_DELETION_CONFLICTED_FILE),
            )?;
        }
        Err(error) => {
            return Err(tr_format!(
                CommonFailedReadConflictedFile,
                path = path.display(),
                error
            ));
        }
    }
    Ok(())
}

/// Continue an in-progress revert once all conflicts are resolved and staged.
pub fn continue_revert(status: &RevertStatus) -> Result<RevertOutcome, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_revert_status(&checkout, status)?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.is_empty() {
        return Err(tr_format!(
            CommonResolveStageRemainingConflictsBeforeContinuing,
            value = join_paths(&conflicts)
        ));
    }
    if checkout.is_cached_empty(&status.head)? {
        return Err(tr!(HISTORY_NO_STAGED_CHANGES_REMAIN_RELATIVE_HEAD_CHOOSE).into());
    }
    let output = run(checkout.write_command().args(["revert", "--continue"]))?;
    if output.status.success() {
        if let Some(next_status) = read_revert_state(&status.worktree)? {
            return Ok(RevertOutcome::Stopped {
                status: Box::new(next_status),
                details: command_details(&output),
            });
        }
        let head = checkout.head()?;
        let new_head_oid = head
            .oid
            .ok_or(tr!(HISTORY_FAILED_READ_HEAD_AFTER_CONTINUING_REVERT))?;
        return Ok(RevertOutcome::Reverted { new_head_oid });
    }
    if let Some(next_status) = read_revert_state(&status.worktree)?
        && (!next_status.conflicts.is_empty() || next_status.revert_head != status.revert_head)
    {
        return Ok(RevertOutcome::Stopped {
            status: Box::new(next_status),
            details: command_details(&output),
        });
    }
    Err(operation_failure(
        tr!(HISTORY_FAILED_CONTINUE_REVERT),
        &output,
    ))
}

/// Abort an in-progress revert and restore HEAD, index, and worktree.
pub fn abort_revert(status: &RevertStatus) -> Result<RevertAbortOutcome, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_revert_status(&checkout, status)?;
    let output = run(checkout.write_command().args(["revert", "--abort"]))?;
    if !output.status.success() {
        return Err(operation_failure(tr!(HISTORY_FAILED_ABORT_REVERT), &output));
    }
    if checkout.pseudo_ref_oid("REVERT_HEAD")?.is_some() {
        return Err(tr!(HISTORY_REVERT_HEAD_STILL_EXISTS_AFTER_ABORTING_CHECK_WORKTREE).into());
    }
    let head = checkout.head()?;
    let head_oid = head
        .oid
        .ok_or(tr!(HISTORY_FAILED_READ_HEAD_AFTER_ABORTING_REVERT))?;
    Ok(RevertAbortOutcome::Aborted { head_oid })
}

/// List local tags in the repository.
pub fn list_tags(target: &WorktreeTarget) -> Result<Vec<TagInfo>, String> {
    let checkout = Checkout::read(target)?;
    let output = checked(
        checkout.command().args([
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname:short)%00%(objecttype)%00%(objectname)%00%(*objectname)%00%(contents:subject)%00",
            "--",
            "refs/tags/",
        ]),
        tr!(HISTORY_FAILED_LIST_TAGS),
    )?;
    let mut tags = Vec::new();
    let mut remaining = output.as_slice();
    while !remaining.is_empty() {
        let mut next = || {
            let (field, tail) = git::split_at_byte(remaining, 0)
                .ok_or(tr!(HISTORY_GIT_RETURNED_INCOMPLETE_TAG_RECORD))?;
            remaining = tail;
            Ok::<_, String>(field)
        };
        let name = String::from_utf8_lossy(next()?).into_owned();
        let object_type = next()?;
        let oid = next()?;
        let peeled = next()?;
        let subject = String::from_utf8_lossy(next()?).into_owned();
        remaining = remaining
            .strip_prefix(b"\n")
            .or_else(|| remaining.strip_prefix(b"\r\n"))
            .unwrap_or(remaining);
        let target_oid = if is_oid(peeled) { peeled } else { oid };
        if !is_oid(target_oid) {
            continue;
        }
        tags.push(TagInfo {
            name,
            oid: object_id(target_oid)?,
            annotated: object_type == b"tag",
            subject,
        });
    }
    Ok(tags)
}

/// Create a lightweight or annotated tag on `commit_oid`.
pub fn create_tag(
    target: &WorktreeTarget,
    commit_oid: &str,
    name: &str,
    message: Option<&str>,
) -> Result<TagInfo, String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') {
        return Err(tr!(HISTORY_ENTER_VALID_TAG_NAME).into());
    }
    if !is_oid(commit_oid.as_bytes()) {
        return Err(tr!(HISTORY_TAG_TARGET_REQUIRES_FULL_COMMIT_ID).into());
    }
    let checkout = Checkout::read(target)?;
    let full_ref = format!("refs/tags/{name}");
    checked(
        checkout.command().args(["check-ref-format", &full_ref]),
        tr!(HISTORY_INVALID_TAG_NAME),
    )?;
    if ref_exists(&target.root, OsStr::new(&full_ref))? {
        return Err(tr_format!(HistoryTagAlreadyExists, name));
    }
    let commit = checkout.commit_metadata(commit_oid)?;
    let trimmed_msg = message.map(str::trim).filter(|m| !m.is_empty());
    let mut cmd = checkout.write_command();
    if let Some(msg) = trimmed_msg {
        cmd.args(["tag", "-a", "-m", msg, "--", name, &commit.oid]);
    } else {
        cmd.args(["tag", "--", name, &commit.oid]);
    }
    let output = run(&mut cmd)?;
    if !output.status.success() {
        return Err(operation_failure(tr!(HISTORY_FAILED_CREATE_TAG), &output));
    }
    Ok(TagInfo {
        name: name.to_owned(),
        oid: commit.oid,
        annotated: trimmed_msg.is_some(),
        subject: trimmed_msg
            .map(|m| m.lines().next().unwrap_or_default().to_owned())
            .unwrap_or(commit.subject),
    })
}

/// Delete a local tag by name.
pub fn delete_tag(target: &WorktreeTarget, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('-') {
        return Err(tr!(HISTORY_INVALID_TAG_NAME).into());
    }
    let checkout = Checkout::read(target)?;
    let full_ref = format!("refs/tags/{name}");
    if !ref_exists(&target.root, OsStr::new(&full_ref))? {
        return Err(tr_format!(HistoryLocalTagDoesNotExist, name));
    }
    let output = run(checkout.write_command().args(["tag", "-d", "--", name]))?;
    if !output.status.success() {
        return Err(operation_failure(tr!(HISTORY_FAILED_DELETE_TAG), &output));
    }
    Ok(())
}

/// Push a single local tag to `remote` using an explicit full refspec.
pub fn push_tag(target: &WorktreeTarget, remote: &str, name: &str) -> Result<(), String> {
    let remote = remote.trim();
    let name = name.trim();
    if remote.is_empty() || name.is_empty() {
        return Err(tr!(HISTORY_SPECIFY_VALID_REMOTE_TAG_NAME).into());
    }
    let checkout = Checkout::read(target)?;
    let full_ref = format!("refs/tags/{name}");
    if !ref_exists(&target.root, OsStr::new(&full_ref))? {
        return Err(tr_format!(HistoryLocalTagDoesNotExist, name));
    }
    checked(
        checkout.command().args(["remote", "get-url", "--", remote]),
        tr!(HISTORY_FAILED_READ_TARGET_REMOTE),
    )?;
    let refspec = format!("{full_ref}:{full_ref}");
    let output = run(checkout
        .write_command_for_remote(OsStr::new(remote))?
        .args([
            "-c",
            "http.lowSpeedLimit=1000",
            "-c",
            "http.lowSpeedTime=30",
            "push",
            "--",
            remote,
            &refspec,
        ]))?;
    if !output.status.success() {
        return Err(git::redact_urls_in_text(&operation_failure(
            tr!(HISTORY_FAILED_PUSH_TAG),
            &output,
        )));
    }
    Ok(())
}

struct Checkout {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
}

impl Checkout {
    fn read(target: &WorktreeTarget) -> Result<Self, String> {
        let identity = worktree_identity(&target.root)?;
        Ok(Self {
            worktree: target.clone(),
            identity,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = git::worktree_command(&self.worktree.root, &self.identity.git_dir);
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").env("LC_ALL", "C");
        cmd
    }

    fn write_command(&self) -> Command {
        Self::write_environment(self.command())
    }

    fn write_command_for_remote(&self, remote: &OsStr) -> Result<Command, String> {
        let mut cmd =
            git::worktree_command_for_remote(&self.worktree.root, &self.identity.git_dir, remote)?;
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").env("LC_ALL", "C");
        Ok(Self::write_environment(cmd))
    }

    fn write_environment(mut cmd: Command) -> Command {
        cmd.env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .args(["-c", "core.editor=true", "-c", "submodule.recurse=false"]);
        cmd
    }

    fn head(&self) -> Result<ChangesHead, String> {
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
        if worktree_identity(&self.worktree.root)? != self.identity || &self.head()? != expected {
            return Err(WORKTREE_CHANGED.get().into());
        }
        Ok(())
    }

    fn pseudo_ref_oid(&self, name: &str) -> Result<Option<String>, String> {
        if !self.identity.git_dir.join("reftable").exists()
            && matches!(
                fs::symlink_metadata(self.identity.git_dir.join(name)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        {
            return Ok(None);
        }
        let spec = format!("{name}^{{commit}}");
        let output = run(self
            .command()
            .args(["rev-parse", "--verify", "--quiet", &spec]))?;
        match output.status.code() {
            Some(0) => Ok(Some(object_id(line_content(&output.stdout)?)?)),
            Some(1) => Ok(None),
            _ => Err(failure(&tr_format!(CommonFailedRead, name), &output)),
        }
    }

    fn ensure_idle(&self) -> Result<(), String> {
        for pseudo in ["CHERRY_PICK_HEAD", "MERGE_HEAD", "REVERT_HEAD"] {
            if self.pseudo_ref_oid(pseudo)?.is_some() {
                return Err(
                    tr!(COMMON_GIT_OPERATION_PROGRESS_WORKTREE_FINISH_OR_ABORT_FIRST).into(),
                );
            }
        }
        for marker in ["rebase-merge", "rebase-apply", "sequencer"] {
            match fs::symlink_metadata(self.identity.git_dir.join(marker)) {
                Ok(_) => {
                    return Err(
                        tr!(COMMON_GIT_OPERATION_PROGRESS_WORKTREE_FINISH_OR_ABORT_FIRST).into(),
                    );
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(tr_format!(CommonFailedCheckGitOperationProgress, error));
                }
            }
        }
        Ok(())
    }

    fn unmerged_paths(&self) -> Result<Vec<PathBuf>, String> {
        let output = checked(
            self.command().args(["ls-files", "--unmerged", "-z", "--"]),
            tr!(COMMON_FAILED_CHECK_WORKTREE_CONFLICTS),
        )?;
        let set: BTreeSet<OsString> = output
            .split(|&byte| byte == 0)
            .filter(|row| !row.is_empty())
            .map(|row| {
                let (_, path) = git::split_at_byte(row, b'\t')
                    .ok_or(tr!(COMMON_GIT_RETURNED_INVALID_CONFLICT_PATH))?;
                os_string(path)
            })
            .collect::<Result<_, _>>()?;
        Ok(set.into_iter().map(PathBuf::from).collect())
    }

    fn dirty_file_count(&self) -> Result<usize, String> {
        let output = checked(
            self.command().args([
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=no",
                "--",
            ]),
            tr!(HISTORY_FAILED_CHECK_WORKING_TREE_CHANGES),
        )?;
        let mut count = 0usize;
        let mut iter = output.split(|&b| b == 0);
        while let Some(row) = iter.next() {
            if row.is_empty() {
                continue;
            }
            count += 1;
            // `porcelain=v1 -z` 对重命名/复制条目紧随其后输出源路径作为第二条 NUL 记录，须跳过以免重复计数。
            if row.len() >= 3 && matches!(row[0], b'R' | b'C') {
                let _ = iter.next();
            }
        }
        Ok(count)
    }

    fn is_cached_empty(&self, head: &ChangesHead) -> Result<bool, String> {
        let Some(oid) = head.oid.as_deref() else {
            return Ok(false);
        };
        let output = run(self
            .command()
            .args(["diff", "--cached", "--quiet", oid, "--"]))?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failure(tr!(COMMON_FAILED_VERIFY_STAGED_CHANGES), &output)),
        }
    }

    fn commit_metadata(&self, oid: &str) -> Result<Commit, String> {
        if !is_oid(oid.as_bytes()) {
            return Err(tr!(INVALID_COMMIT_ID).into());
        }
        let data = checked(
            self.command().args([
                "log",
                "-1",
                "--no-show-signature",
                "--no-color",
                "-z",
                crate::history::COMMIT_LOG_FORMAT,
                oid,
                "--",
            ]),
            tr!(COMMON_FAILED_READ_SELECTED_COMMIT_DETAILS),
        )?;
        let stripped = data.strip_suffix(b"\0").unwrap_or(&data);
        let mut parts = stripped.split(|&b| b == 0);
        let resolved_oid = object_id(
            parts
                .next()
                .ok_or_else(|| tr!(COMMON_GIT_RETURNED_INCOMPLETE_COMMIT_DETAILS).to_owned())?,
        )?;
        let mut next = || {
            parts
                .next()
                .map(|v| String::from_utf8_lossy(v).into_owned())
                .ok_or_else(|| tr!(COMMON_GIT_RETURNED_INCOMPLETE_COMMIT_DETAILS).to_owned())
        };
        let parents = next()?.split_whitespace().map(String::from).collect();
        let author = next()?;
        let date = next()?;
        let timestamp = next()?.trim().parse::<i64>().ok();
        let subject = next()?;
        Ok(Commit {
            oid: resolved_oid,
            parents,
            subject,
            author,
            date,
            timestamp,
            refs: Vec::new(),
        })
    }
}

fn verify_revert_status(checkout: &Checkout, status: &RevertStatus) -> Result<(), String> {
    if checkout.identity != status.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&status.head)?;
    let current = checkout.pseudo_ref_oid("REVERT_HEAD")?;
    if current.as_deref() != Some(status.revert_head.as_str()) {
        return Err(STALE_REVERT.get().into());
    }
    Ok(())
}

fn has_conflict_markers(path: &Path) -> Result<bool, String> {
    crate::conflict_ops::has_conflict_markers_file(path)
}

fn join_paths(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(tr!(LIST_SEPARATOR))
}

fn command_details(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_owned();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.trim().to_owned()
}

fn operation_failure(task: &str, output: &Output) -> String {
    let details = command_details(output);
    if details.is_empty() {
        tr_format!(CommonTaskStatus, task, status = output.status)
    } else {
        tr_format!(CommonTaskDetails, task, details)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplySelectedChangesOutcome {
    pub had_conflicts: bool,
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtractChangesOutcome {
    pub rewritten_original_oid: String,
    pub extracted_commit_oid: String,
    pub new_head_oid: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DropChangesOutcome {
    Dropped {
        new_head_oid: String,
    },
    RebaseStopped {
        status: Box<RebaseStatus>,
        details: String,
    },
}

fn validate_relative_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(tr!(COMMON_FILE_PATH_CANNOT_BE_EMPTY).into());
    }
    for component in path.components() {
        let Component::Normal(part) = component else {
            return Err(tr!(HISTORY_FILE_PATH_MUST_BE_INSIDE_CURRENT_WORKTREE).into());
        };
        if part == ".git" {
            return Err(tr!(HISTORY_CANNOT_OPERATE_INSIDE_GIT).into());
        }
    }
    Ok(())
}

fn run_piped(cmd: &mut Command, stdin_bytes: &[u8]) -> Result<Output, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.git_spawn().map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().expect("piped Git stdin");
    let mut stdout = child.stdout.take().expect("piped Git stdout");
    let mut stderr = child.stderr.take().expect("piped Git stderr");
    let (status, out, err) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let _ = stdin.write_all(stdin_bytes);
        });
        let err_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        });
        let mut out = Vec::new();
        let read_res = stdout.read_to_end(&mut out);
        let _ = writer.join();
        let err = err_reader.join().unwrap_or_default();
        let status = read_res.and_then(|_| child.wait());
        (status, out, err)
    });
    let status = status.map_err(|e| e.to_string())?;
    Ok(Output {
        status,
        stdout: out,
        stderr: err,
    })
}

/// Apply (or reverse-apply) only the selected file changes from `oids` into the working tree
/// without creating a commit, matching Rebased's "Cherry-Pick Selected Changes" (`reverse = false`)
/// and "Revert Selected Changes" (`reverse = true`).
pub fn apply_commit_file_changes(
    target: &WorktreeTarget,
    oids: &[String],
    files: &[ChangedFile],
    reverse: bool,
    explicit_parent: Option<&str>,
) -> Result<ApplySelectedChangesOutcome, String> {
    if oids.is_empty() || files.is_empty() {
        return Err(tr!(COMMON_NO_COMMIT_OR_FILE_SELECTED).into());
    }
    for file in files {
        validate_relative_path(&file.path)?;
        if let Some(old) = &file.previous_path {
            validate_relative_path(old)?;
        }
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    // 反向还原多个非连续提交时须按 newest -> oldest 逆序生成补丁，避免后一条提交修改同一行时 `--reverse` 失败。
    let patch = history::build_files_patch_ordered(
        &target.root,
        oids,
        files,
        true,
        explicit_parent,
        reverse,
    )?;
    if patch.trim().is_empty() {
        return Err(tr!(HISTORY_COMMIT_HAS_NO_APPLICABLE_PATCH_SELECTED_FILES).into());
    }

    let mut cmd = checkout.write_command();
    cmd.args(["apply", "--3way"]);
    if reverse {
        cmd.arg("--reverse");
    }
    let output = run_piped(&mut cmd, patch.as_bytes())?;
    if output.status.success() {
        let verb = if reverse {
            tr!(HISTORY_REVERTED)
        } else {
            tr!(HISTORY_APPLIED)
        };
        let label = if files.len() == 1 {
            files[0].path.display().to_string()
        } else {
            tr_format!(CommonFiles, count = files.len())
        };
        return Ok(ApplySelectedChangesOutcome {
            had_conflicts: false,
            message: tr_format!(HistorySelectedChangesWorkingTree, label, verb),
        });
    }

    let details = command_details(&output);
    let conflicts = checkout.unmerged_paths().unwrap_or_default();
    if !conflicts.is_empty() || details.contains("with conflicts") {
        let verb = if reverse {
            tr!(HISTORY_REVERTED)
        } else {
            tr!(HISTORY_APPLIED)
        };
        return Ok(ApplySelectedChangesOutcome {
            had_conflicts: true,
            message: tr_format!(
                HistorySelectedChangesWorkingTreeConflictsResolveThem,
                verb,
                value = if conflicts.is_empty() {
                    details
                } else {
                    join_paths(&conflicts)
                }
            ),
        });
    }

    let task = if reverse {
        tr!(HISTORY_FAILED_REVERT_SELECTED_CHANGES_WORKING_TREE)
    } else {
        tr!(HISTORY_FAILED_APPLY_SELECTED_CHANGES_WORKING_TREE)
    };
    Err(operation_failure(task, &output))
}

/// Overwrite the working-tree version of `files` with their content at commit `oid`
/// (or remove the working-tree file if it did not exist at `oid`), matching Rebased's
/// "Get from Revision".
pub fn checkout_files_from_revision(
    target: &WorktreeTarget,
    oid: &str,
    files: &[ChangedFile],
) -> Result<String, String> {
    if !is_oid(oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    if files.is_empty() {
        return Err(tr!(HISTORY_NO_FILES_SELECTED).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;

    let mut restored = 0usize;
    let mut removed = 0usize;
    let mut to_restore: Vec<PathBuf> = Vec::new();
    let mut to_remove: Vec<PathBuf> = Vec::new();

    for file in files {
        validate_relative_path(&file.path)?;
        if history::revision_has_file(&target.root, oid, &file.path)? {
            to_restore.push(file.path.clone());
        } else {
            to_remove.push(file.path.clone());
        }
    }

    if !to_restore.is_empty() {
        let mut cmd = checkout.write_command();
        cmd.args(["restore", &format!("--source={oid}"), "--worktree", "--"]);
        for path in &to_restore {
            cmd.arg(path);
        }
        let output = run(&mut cmd)?;
        if !output.status.success() {
            return Err(operation_failure(
                tr!(HISTORY_FAILED_RESTORE_FILES_REVISION_WORKING_TREE),
                &output,
            ));
        }
        restored = to_restore.len();
    }

    for path in &to_remove {
        let abs = target.root.join(path);
        if abs.exists() {
            if abs.is_dir() {
                return Err(tr_format!(
                    HistoryCannotOverwriteOrRemoveDirectory,
                    path = path.display()
                ));
            }
            fs::remove_file(&abs)
                .map_err(|e| tr_format!(HistoryFailedDeleteLocalFile, path = path.display(), e))?;
            removed += 1;
        }
    }

    let short = oid.get(..8).unwrap_or(oid);
    let summary = match (restored, removed) {
        (1, 0) => tr_format!(
            HistoryRestoredWorkingTree,
            short,
            value = to_restore[0].display()
        ),
        (r, 0) => tr_format!(HistoryRestoredFilesWorkingTree, short, r),
        (0, 1) => tr_format!(
            HistoryFileWasDeletedRevisionRemovedLocally,
            value = to_remove[0].display()
        ),
        (0, d) => tr_format!(HistoryRemovedLocalFilesMatch, short, d),
        (r, d) => tr_format!(HistoryRestoredFilesRemovedLocalFiles, short, r, d),
    };
    Ok(summary)
}

struct RawCommitMeta {
    tree_oid: String,
    author_name: String,
    author_email: String,
    author_date: String,
    committer_name: String,
    committer_email: String,
    committer_date: String,
    message: Vec<u8>,
}

fn read_raw_commit_meta(checkout: &Checkout, oid: &str) -> Result<RawCommitMeta, String> {
    // 必须传 `-z` 并去除尾随 `\0`，否则 `git log` 会在 `%B` 后额外追加 `\n`，导致多次历史改写累积空行。
    let data = checked(
        checkout.command().args([
            "log",
            "-1",
            "-z",
            "--no-show-signature",
            "--no-color",
            "--date=raw",
            "--format=%T%x00%an%x00%ae%x00%ad%x00%cn%x00%ce%x00%cd%x00%B",
            oid,
            "--",
        ]),
        tr!(HISTORY_FAILED_READ_COMMIT_METADATA),
    )?;
    let stripped = data.strip_suffix(b"\0").unwrap_or(&data);
    let mut parts = stripped.splitn(8, |&b| b == 0);
    let mut next_str = || -> Result<String, String> {
        let bytes = parts
            .next()
            .ok_or(tr!(HISTORY_INCOMPLETE_COMMIT_METADATA))?;
        Ok(String::from_utf8_lossy(bytes).into_owned())
    };
    let tree_oid = next_str()?;
    let author_name = next_str()?;
    let author_email = next_str()?;
    let author_date = next_str()?;
    let committer_name = next_str()?;
    let committer_email = next_str()?;
    let committer_date = next_str()?;
    let message = parts
        .next()
        .ok_or(tr!(HISTORY_MISSING_COMMIT_MESSAGE))?
        .to_vec();
    if !is_oid(tree_oid.as_bytes()) {
        return Err(tr!(HISTORY_INVALID_TREE_OBJECT_ID).into());
    }
    Ok(RawCommitMeta {
        tree_oid,
        author_name,
        author_email,
        author_date,
        committer_name,
        committer_email,
        committer_date,
        message,
    })
}

fn commit_tree_with_meta(
    checkout: &Checkout,
    tree_oid: &str,
    parent_oid: Option<&str>,
    meta: &RawCommitMeta,
    message_override: Option<&[u8]>,
) -> Result<String, String> {
    let mut cmd = checkout.write_command();
    cmd.args(["commit-tree", tree_oid]);
    if let Some(parent) = parent_oid {
        cmd.args(["-p", parent]);
    }
    cmd.env("GIT_AUTHOR_NAME", &meta.author_name)
        .env("GIT_AUTHOR_EMAIL", &meta.author_email)
        .env("GIT_AUTHOR_DATE", &meta.author_date)
        .env("GIT_COMMITTER_NAME", &meta.committer_name)
        .env("GIT_COMMITTER_EMAIL", &meta.committer_email)
        .env("GIT_COMMITTER_DATE", &meta.committer_date);
    let msg = message_override.unwrap_or(&meta.message);
    let output = run_piped(&mut cmd, msg)?;
    if !output.status.success() {
        return Err(operation_failure(
            tr!(HISTORY_FAILED_CREATE_NEW_COMMIT_OBJECT),
            &output,
        ));
    }
    object_id(line_content(&output.stdout)?)
}

fn collect_affected_paths(files: &[ChangedFile]) -> Result<Vec<PathBuf>, String> {
    let mut set = BTreeSet::new();
    for file in files {
        validate_relative_path(&file.path)?;
        set.insert(file.path.clone());
        if let Some(old) = &file.previous_path {
            validate_relative_path(old)?;
            set.insert(old.clone());
        }
    }
    Ok(set.into_iter().collect())
}

/// Build a Git tree equal to `commit_oid`'s tree except every path in `affected_paths` is restored
/// to its exact state in `parent_oid` (or removed for root commits / added files), using an
/// isolated temporary `GIT_INDEX_FILE` without touching the working tree or real index.
fn build_tree_without_selected_changes(
    checkout: &Checkout,
    commit_oid: &str,
    parent_oid: Option<&str>,
    affected_paths: &[PathBuf],
) -> Result<String, String> {
    // 将临时索引创建在 `git_dir` 内部并关闭 `core.splitIndex`，避免跨文件系统或启用 splitIndex 时异常。
    let tmp_dir = tempfile::tempdir_in(&checkout.identity.git_dir)
        .map_err(|e| tr_format!(HistoryFailedPrepareTemporaryIndexDirectory, e))?;
    let tmp_index = tmp_dir.path().join("split.idx");

    let index_cmd = || {
        let mut cmd = checkout.write_command();
        cmd.env(
            "GIT_INDEX_FILE",
            crate::platform::git_path_for(&checkout.worktree.root, &tmp_index),
        )
        .args(["-c", "core.splitIndex=false"]);
        cmd
    };

    let read_out = run(index_cmd().args(["read-tree", commit_oid]))?;
    if !read_out.status.success() {
        return Err(operation_failure(
            tr!(HISTORY_FAILED_LOAD_COMMIT_TREE_INTO_TEMPORARY_INDEX),
            &read_out,
        ));
    }

    let mut index_info_lines = Vec::new();
    let mut to_remove_set: BTreeSet<OsString> = BTreeSet::new();

    for path in affected_paths {
        // 使用 `-r -z` 递归读取条目，既拦截深层 submodule，又完整支持文件/目录（D/F）互换替换。
        let commit_ls = checked(
            checkout
                .command()
                .args(["ls-tree", "--full-tree", "-r", "-z", commit_oid, "--"])
                .arg(path),
            tr!(HISTORY_FAILED_READ_COMMIT_TREE_ENTRIES),
        )?;
        for entry in commit_ls.split(|&b| b == 0).filter(|e| !e.is_empty()) {
            if entry.starts_with(b"160000 ") {
                return Err(
                    tr!(HISTORY_SPLITTING_OR_DISCARDING_SUBMODULE_CHANGES_NOT_SUPPORTED).into(),
                );
            }
            let (_, entry_path) =
                git::split_at_byte(entry, b'\t').ok_or(tr!(HISTORY_INVALID_COMMIT_TREE_ENTRY))?;
            to_remove_set.insert(os_string(entry_path)?);
        }

        if let Some(parent) = parent_oid {
            let parent_ls = checked(
                checkout
                    .command()
                    .args(["ls-tree", "--full-tree", "-r", "-z", parent, "--"])
                    .arg(path),
                tr!(HISTORY_FAILED_READ_PARENT_TREE_ENTRIES),
            )?;
            for entry in parent_ls.split(|&b| b == 0).filter(|e| !e.is_empty()) {
                if entry.starts_with(b"160000 ") {
                    return Err(tr!(
                        HISTORY_SPLITTING_OR_DISCARDING_SUBMODULE_CHANGES_NOT_SUPPORTED
                    )
                    .into());
                }
                // `ls-tree` outputs `<mode> <type> <object>\t<path>`.
                // `update-index -z --index-info` accepts `<mode> <object>\t<path>\0`.
                let (header, entry_path) = git::split_at_byte(entry, b'\t')
                    .ok_or(tr!(HISTORY_INVALID_PARENT_TREE_ENTRY))?;
                let mut fields = header.split(|&b| b == b' ');
                let mode = fields
                    .next()
                    .ok_or(tr!(HISTORY_MISSING_FILE_MODE_PARENT_TREE_ENTRY))?;
                let _kind = fields
                    .next()
                    .ok_or(tr!(HISTORY_MISSING_OBJECT_TYPE_PARENT_TREE_ENTRY))?;
                let oid = fields
                    .next()
                    .ok_or(tr!(HISTORY_MISSING_OBJECT_ID_PARENT_TREE_ENTRY))?;
                index_info_lines.extend_from_slice(mode);
                index_info_lines.push(b' ');
                index_info_lines.extend_from_slice(oid);
                index_info_lines.push(b'\t');
                index_info_lines.extend_from_slice(entry_path);
                index_info_lines.push(0);
            }
        }
    }

    // 先移除 commit_oid 下的全部受影响路径（解决 D/F 冲突），再按 parent_oid 写回原条目。
    if !to_remove_set.is_empty() {
        let mut cmd = index_cmd();
        cmd.args(["update-index", "--force-remove", "--"]);
        for path in &to_remove_set {
            cmd.arg(path);
        }
        let out = run(&mut cmd)?;
        if !out.status.success() {
            return Err(operation_failure(
                tr!(HISTORY_FAILED_REMOVE_SELECTED_PATHS_TEMPORARY_INDEX),
                &out,
            ));
        }
    }

    if !index_info_lines.is_empty() {
        let mut cmd = index_cmd();
        cmd.args(["update-index", "-z", "--index-info"]);
        let out = run_piped(&mut cmd, &index_info_lines)?;
        if !out.status.success() {
            return Err(operation_failure(
                tr!(HISTORY_FAILED_RESTORE_PARENT_FILE_STATES_TEMPORARY_INDEX),
                &out,
            ));
        }
    }

    let write_out = run(index_cmd().arg("write-tree"))?;
    if !write_out.status.success() {
        return Err(operation_failure(
            tr!(HISTORY_FAILED_WRITE_SPLIT_COMMIT_TREE),
            &write_out,
        ));
    }
    object_id(line_content(&write_out.stdout)?)
}

fn validate_editable_ancestor_chain(
    checkout: &Checkout,
    commit_oid: &str,
    head_oid: &str,
    selected_files: &[ChangedFile],
) -> Result<(Commit, Vec<String>), String> {
    if !is_oid(commit_oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    if selected_files.is_empty() {
        return Err(tr!(HISTORY_SELECT_FILES_CONTINUE).into());
    }
    let commit = checkout.commit_metadata(commit_oid)?;
    if commit.parents.len() > 1 {
        return Err(tr!(HISTORY_CANNOT_SPLIT_OR_DISCARD_PART_MERGE_COMMIT).into());
    }
    // Check commit_oid is an ancestor of HEAD.
    let anc = run(checkout
        .command()
        .args(["merge-base", "--is-ancestor", commit_oid, head_oid]))?;
    if !anc.status.success() {
        return Err(tr!(HISTORY_OPERATION_REQUIRES_COMMIT_CURRENT_BRANCH_HISTORY).into());
    }

    let all_files = history::changed_files(&checkout.worktree.root, commit_oid)?;
    let selected_paths: BTreeSet<&Path> = selected_files.iter().map(|f| f.path.as_path()).collect();
    if all_files.is_empty() || selected_paths.len() >= all_files.len() {
        return Err(tr!(HISTORY_SELECTION_INCLUDES_EVERY_FILE_COMMIT_USE_WHOLE).into());
    }

    // List commits in `commit_oid..head_oid` in oldest -> newest order and ensure no merges in between.
    let mut descendants = Vec::new();
    if commit_oid != head_oid {
        let out = checked(
            checkout.command().args([
                "rev-list",
                "--reverse",
                "--parents",
                &format!("{commit_oid}..{head_oid}"),
            ]),
            tr!(HISTORY_FAILED_READ_SUBSEQUENT_COMMITS),
        )?;
        for line in String::from_utf8_lossy(&out).lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            if parts.len() > 2 {
                return Err(tr!(HISTORY_MERGE_COMMIT_BETWEEN_COMMIT_HEAD_PREVENTS_SAFE).into());
            }
            descendants.push(parts[0].to_owned());
        }
    }
    Ok((commit, descendants))
}

/// Extract selected file changes from `commit_oid` into a brand-new commit right after it,
/// matching Rebased's in-memory `GitExtractSelectedChangesOperation`.
///
/// Because `first_commit` + `second_commit` produces the exact same tree as the original
/// `commit_oid`, every descendant commit up to `HEAD` keeps its tree untouched and the working
/// tree / index require zero modification and can never conflict.
pub fn extract_selected_changes(
    target: &WorktreeTarget,
    commit_oid: &str,
    files: &[ChangedFile],
    new_message: &str,
) -> Result<ExtractChangesOutcome, String> {
    let trimmed_msg = new_message.trim();
    if trimmed_msg.is_empty() {
        return Err(tr!(HISTORY_ENTER_MESSAGE_NEW_COMMIT).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let head = checkout.head()?;
    let head_oid = head
        .oid
        .as_deref()
        .ok_or(tr!(COMMON_CURRENT_BRANCH_HAS_NO_COMMITS))?;
    let (commit, descendants) =
        validate_editable_ancestor_chain(&checkout, commit_oid, head_oid, files)?;
    let parent_oid = commit.parents.first().map(String::as_str);
    let affected_paths = collect_affected_paths(files)?;

    let target_meta = read_raw_commit_meta(&checkout, commit_oid)?;
    let remaining_tree_oid =
        build_tree_without_selected_changes(&checkout, commit_oid, parent_oid, &affected_paths)?;
    if remaining_tree_oid == target_meta.tree_oid {
        return Err(tr!(HISTORY_COMMIT_HAS_NO_CHANGES_SPLIT_SELECTED_FILES).into());
    }
    if let Some(parent) = parent_oid {
        let parent_meta = read_raw_commit_meta(&checkout, parent)?;
        if remaining_tree_oid == parent_meta.tree_oid {
            return Err(tr!(HISTORY_SPLIT_WOULD_LEAVE_ORIGINAL_COMMIT_EMPTY_SELECT).into());
        }
    }

    // 1) Rewritten original commit without the selected changes.
    let first_commit = commit_tree_with_meta(
        &checkout,
        &remaining_tree_oid,
        parent_oid,
        &target_meta,
        None,
    )?;
    // 2) Extracted commit restoring the original commit's tree on top of `first_commit`.
    let mut msg_bytes = trimmed_msg.as_bytes().to_vec();
    msg_bytes.push(b'\n');
    let second_commit = commit_tree_with_meta(
        &checkout,
        &target_meta.tree_oid,
        Some(&first_commit),
        &target_meta,
        Some(&msg_bytes),
    )?;

    // 3) Re-parent every descendant commit in `commit_oid..HEAD` without modifying any tree.
    let mut prev = second_commit.clone();
    for desc_oid in &descendants {
        let desc_meta = read_raw_commit_meta(&checkout, desc_oid)?;
        prev = commit_tree_with_meta(
            &checkout,
            &desc_meta.tree_oid,
            Some(&prev),
            &desc_meta,
            None,
        )?;
    }

    // 4) Atomically advance HEAD via CAS (`old_head` guard).
    checkout.verify_head(&head)?;
    let update = run(checkout.write_command().args([
        "update-ref",
        "-m",
        "githalo: extract selected changes",
        "HEAD",
        &prev,
        head_oid,
    ]))?;
    if !update.status.success() {
        return Err(operation_failure(
            tr!(HISTORY_FAILED_UPDATE_BRANCH_REFERENCE),
            &update,
        ));
    }

    Ok(ExtractChangesOutcome {
        rewritten_original_oid: first_commit,
        extracted_commit_oid: second_commit,
        new_head_oid: prev,
    })
}

/// Drop selected file changes from `commit_oid`, matching Rebased's "Drop Selected Changes".
/// - When `commit_oid == HEAD`: rewrites HEAD cleanly and syncs only the affected paths (refusing
///   if those paths have uncommitted edits).
/// - When `commit_oid != HEAD`: requires a clean working tree and replays descendants via
///   `git rebase --onto`, handing any conflict smoothly to the standard Rebase recovery banner.
pub fn drop_selected_changes(
    target: &WorktreeTarget,
    commit_oid: &str,
    files: &[ChangedFile],
) -> Result<DropChangesOutcome, String> {
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let head = checkout.head()?;
    let head_oid = head
        .oid
        .as_deref()
        .ok_or(tr!(COMMON_CURRENT_BRANCH_HAS_NO_COMMITS))?;
    let (commit, descendants) =
        validate_editable_ancestor_chain(&checkout, commit_oid, head_oid, files)?;
    let parent_oid = commit.parents.first().map(String::as_str);
    let affected_paths = collect_affected_paths(files)?;

    if commit_oid == head_oid {
        // Verify none of the affected paths have dirty staged/unstaged edits so we never lose work.
        let mut status_cmd = checkout.command();
        status_cmd.args(["status", "--porcelain=v1", "-z", "--"]);
        for path in &affected_paths {
            status_cmd.arg(path);
        }
        let dirty = checked(
            &mut status_cmd,
            tr!(HISTORY_FAILED_CHECK_WORKING_TREE_STATUS_AFFECTED_FILES),
        )?;
        if !dirty.is_empty() {
            return Err(tr!(HISTORY_SELECTED_FILES_HAVE_UNCOMMITTED_CHANGES_STASH_COMMIT).into());
        }
    } else if checkout.dirty_file_count()? > 0 {
        return Err(tr!(HISTORY_COMMIT_OR_STASH_WORKING_TREE_CHANGES_BEFORE).into());
    }

    let target_meta = read_raw_commit_meta(&checkout, commit_oid)?;
    let remaining_tree_oid =
        build_tree_without_selected_changes(&checkout, commit_oid, parent_oid, &affected_paths)?;
    if remaining_tree_oid == target_meta.tree_oid {
        return Err(tr!(HISTORY_COMMIT_HAS_NO_CHANGES_DISCARD_SELECTED_FILES).into());
    }
    let new_target_commit = commit_tree_with_meta(
        &checkout,
        &remaining_tree_oid,
        parent_oid,
        &target_meta,
        None,
    )?;

    checkout.verify_head(&head)?;

    if descendants.is_empty() {
        let update = run(checkout.write_command().args([
            "update-ref",
            "-m",
            "githalo: drop selected changes",
            "HEAD",
            &new_target_commit,
            head_oid,
        ]))?;
        if !update.status.success() {
            return Err(operation_failure(
                tr!(HISTORY_FAILED_UPDATE_HEAD_COMMIT),
                &update,
            ));
        }
        // Sync only the affected paths in both index and working tree; untouched dirty files stay intact.
        for path in &affected_paths {
            if history::revision_has_file(&checkout.worktree.root, &new_target_commit, path)? {
                let out = run(checkout
                    .write_command()
                    .args(["restore", "--source=HEAD", "--staged", "--worktree", "--"])
                    .arg(path))?;
                if !out.status.success() {
                    return Err(operation_failure(
                        tr!(HISTORY_COMMIT_UPDATED_BUT_WORKING_TREE_FILES_COULD),
                        &out,
                    ));
                }
            } else {
                let out = run(checkout
                    .write_command()
                    .args(["rm", "-f", "--ignore-unmatch", "--"])
                    .arg(path))?;
                if !out.status.success() {
                    return Err(operation_failure(
                        tr!(HISTORY_COMMIT_UPDATED_BUT_NEWLY_ADDED_FILES_COULD),
                        &out,
                    ));
                }
                let abs = checkout.worktree.root.join(path);
                if abs.is_file() {
                    let _ = fs::remove_file(abs);
                }
            }
        }
        return Ok(DropChangesOutcome::Dropped {
            new_head_oid: new_target_commit,
        });
    }

    // Earlier commit: replay descendants onto `new_target_commit` via `git rebase --onto`.
    let output =
        run(checkout
            .write_command()
            .args(["rebase", "--onto", &new_target_commit, commit_oid]))?;
    if output.status.success() {
        let updated = checkout.head()?;
        let new_head_oid = updated
            .oid
            .ok_or(tr!(HISTORY_FAILED_READ_HEAD_AFTER_REWRITING_HISTORY))?;
        return Ok(DropChangesOutcome::Dropped { new_head_oid });
    }
    if let Ok(Some(status)) = rebase_ops::read_state(target) {
        return Ok(DropChangesOutcome::RebaseStopped {
            status: Box::new(status),
            details: command_details(&output),
        });
    }
    Err(operation_failure(
        tr!(HISTORY_FAILED_DISCARD_SELECTED_CHANGES_EARLIER_COMMIT),
        &output,
    ))
}
