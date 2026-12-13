//! Standard and interactive Git rebase preview, execution, and Continue/Skip/Abort recovery.

use crate::i18n::LocalizedText;
use crate::i18n::WORKTREE_CHANGED;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use std::{
    collections::{BTreeSet, HashSet},
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use crate::{
    git::{
        self, WorktreeIdentity, checked, failure, is_oid, line_content, object_id, os_string, run,
        worktree_identity,
    },
    history::Commit,
    staging::ChangesHead,
    worktree::WorktreeTarget,
};

const STALE_REBASE: LocalizedText = msg::REBASE_STATE_CHANGED_REFRESH_TRY_AGAIN;
const MSG_DIR_NAME: &str = "githalo-rebase-msgs";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebaseStatus {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    head_name: String,
    onto_oid: String,
    stopped_oid: Option<String>,
    stopped_subject: String,
    current_step: Option<usize>,
    total_steps: Option<usize>,
    interactive: bool,
    conflicts: Vec<PathBuf>,
}

impl RebaseStatus {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn head_name(&self) -> &str {
        &self.head_name
    }

    pub fn onto_oid(&self) -> &str {
        &self.onto_oid
    }

    pub fn stopped_oid(&self) -> Option<&str> {
        self.stopped_oid.as_deref()
    }

    pub fn stopped_subject(&self) -> &str {
        &self.stopped_subject
    }

    pub fn progress(&self) -> Option<(usize, usize)> {
        Some((self.current_step?, self.total_steps?))
    }

    pub fn is_interactive(&self) -> bool {
        self.interactive
    }

    pub fn conflicts(&self) -> &[PathBuf] {
        &self.conflicts
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebasePreview {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    onto_ref: OsString,
    onto_display: String,
    onto_oid: String,
    commits: Vec<Commit>,
}

impl RebasePreview {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn onto_ref(&self) -> &OsStr {
        &self.onto_ref
    }

    pub fn onto_display(&self) -> &str {
        &self.onto_display
    }

    pub fn onto_oid(&self) -> &str {
        &self.onto_oid
    }

    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InteractiveRebasePreview {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    /// `None` means `--root` (includes the root commit).
    base_oid: Option<String>,
    commits: Vec<Commit>,
}

impl InteractiveRebasePreview {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn base_oid(&self) -> Option<&str> {
        self.base_oid.as_deref()
    }

    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RebaseTodoAction {
    Pick,
    Reword(String),
    Fixup,
    Squash(Option<String>),
    Drop,
}

impl RebaseTodoAction {
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Pick => "Pick",
            Self::Reword(_) => "Reword",
            Self::Fixup => "Fixup",
            Self::Squash(_) => "Squash",
            Self::Drop => "Drop",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebaseTodoItem {
    pub oid: String,
    pub action: RebaseTodoAction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RebaseOutcome {
    Completed {
        new_head_oid: String,
    },
    Stopped {
        status: Box<RebaseStatus>,
        details: String,
    },
    AutostashConflict {
        new_head_oid: String,
        details: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RebaseAbortOutcome {
    Aborted { head_oid: String },
}

/// Inspect whether the worktree currently has an in-progress rebase (`rebase-merge` or `rebase-apply`).
pub fn read_state(target: &WorktreeTarget) -> Result<Option<RebaseStatus>, String> {
    let checkout = Checkout::read(target)?;
    let Some((dir, is_merge_backend)) = checkout.rebase_dir() else {
        return Ok(None);
    };
    let head = checkout.head()?;
    let head_name = read_trimmed(&dir.join("head-name"))
        .map(|s| s.strip_prefix("refs/heads/").unwrap_or(&s).to_owned())
        .unwrap_or_else(|| "HEAD".to_owned());
    let onto_oid = read_trimmed(&dir.join("onto")).unwrap_or_default();
    let stopped_oid = read_trimmed(&dir.join("stopped-sha"))
        .filter(|s| is_oid(s.as_bytes()))
        .or_else(|| checkout.pseudo_ref_oid("REBASE_HEAD").ok().flatten());
    let stopped_subject = stopped_oid
        .as_deref()
        .and_then(|oid| checkout.commit_subject(oid).ok())
        .unwrap_or_default();
    let (current_step, total_steps) = if is_merge_backend {
        (
            read_usize(&dir.join("msgnum")),
            read_usize(&dir.join("end")),
        )
    } else {
        (read_usize(&dir.join("next")), read_usize(&dir.join("last")))
    };
    let interactive = dir.join("interactive").exists();
    let conflicts = checkout.unmerged_paths()?;
    Ok(Some(RebaseStatus {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        head_name,
        onto_oid,
        stopped_oid,
        stopped_subject,
        current_step,
        total_steps,
        interactive,
        conflicts,
    }))
}

/// Preview rebasing the current checkout onto `onto_ref`.
pub fn preview_rebase(target: &WorktreeTarget, onto_ref: &OsStr) -> Result<RebasePreview, String> {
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
    let head_oid = head
        .oid
        .as_deref()
        .ok_or(tr!(REBASE_CANNOT_REBASE_BRANCH_NO_COMMITS))?;
    if head.branch_ref.as_deref() == Some(onto_ref) {
        return Err(tr!(REBASE_CANNOT_REBASE_CURRENT_BRANCH_ONTO_ITSELF).into());
    }
    let onto_oid = exact_ref_oid(&checkout, onto_ref)?;
    let commits = checkout.commits_between(Some(&onto_oid), head_oid)?;
    checkout.verify_head(&head)?;
    let raw = onto_ref.to_string_lossy();
    let onto_display = raw
        .strip_prefix("refs/heads/")
        .or_else(|| raw.strip_prefix("refs/remotes/"))
        .unwrap_or(&raw)
        .to_owned();
    Ok(RebasePreview {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        onto_ref: onto_ref.to_os_string(),
        onto_display,
        onto_oid,
        commits,
    })
}

/// Execute a previously previewed standard rebase onto `preview.onto_oid`.
pub fn execute_rebase(preview: &RebasePreview, autostash: bool) -> Result<RebaseOutcome, String> {
    let checkout = Checkout::read(&preview.worktree)?;
    if checkout.identity != preview.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&preview.head)?;
    checkout.ensure_idle()?;
    if exact_ref_oid(&checkout, &preview.onto_ref)? != preview.onto_oid {
        return Err(tr!(REBASE_BASE_BRANCH_MOVED_PREVIEW_REBASE_AGAIN).into());
    }

    let mut cmd = checkout.write_command();
    cmd.arg("rebase");
    if autostash {
        cmd.arg("--autostash");
    }
    cmd.arg(&preview.onto_oid);
    let output = run(&mut cmd)?;
    finish_rebase_command(&checkout, &preview.worktree, output, tr!(REBASE_FAILED))
}

/// Checkout a local branch and rebase it onto `onto_ref` (`git rebase [--autostash] <onto_oid> <branch>`).
pub fn checkout_and_rebase(
    target: &WorktreeTarget,
    branch_ref: &OsStr,
    onto_ref: &OsStr,
    autostash: bool,
) -> Result<RebaseOutcome, String> {
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.is_empty() {
        return Err(tr_format!(
            CommonResolveConflictsCurrentWorktreeFirst,
            value = join_paths(&conflicts)
        ));
    }
    let Some(branch_name_bytes) = branch_ref.as_encoded_bytes().strip_prefix(b"refs/heads/") else {
        return Err(tr!(REBASE_SELECT_LOCAL_BRANCH_CHECK_OUT_REBASE).into());
    };
    if branch_name_bytes.is_empty()
        || branch_name_bytes.starts_with(b"-")
        || branch_name_bytes == b"@"
    {
        return Err(tr!(REBASE_INVALID_LOCAL_BRANCH_NAME).into());
    }
    let branch_name = os_string(branch_name_bytes)?;
    if branch_ref == onto_ref {
        return Err(tr!(REBASE_CANNOT_REBASE_BRANCH_ONTO_ITSELF).into());
    }
    let _branch_oid = exact_ref_oid(&checkout, branch_ref)?;
    let onto_oid = exact_ref_oid(&checkout, onto_ref)?;

    let mut cmd = checkout.write_command();
    cmd.arg("rebase");
    if autostash {
        cmd.arg("--autostash");
    }
    cmd.arg(&onto_oid).arg(&branch_name);
    let output = run(&mut cmd)?;
    finish_rebase_command(
        &checkout,
        target,
        output,
        tr!(REBASE_FAILED_CHECK_OUT_REBASE_BRANCH),
    )
}

/// Preview an interactive rebase starting from `from_commit_oid` (inclusive of `from_commit_oid` up to `HEAD`).
pub fn preview_interactive(
    target: &WorktreeTarget,
    from_commit_oid: &str,
) -> Result<InteractiveRebasePreview, String> {
    if !is_oid(from_commit_oid.as_bytes()) {
        return Err(tr!(REBASE_INVALID_STARTING_COMMIT_ID).into());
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
    let head_oid = head.oid.as_deref().ok_or(tr!(
        REBASE_CANNOT_START_INTERACTIVE_REBASE_BRANCH_NO_COMMITS
    ))?;
    if !checkout.is_ancestor(from_commit_oid, head_oid)? {
        return Err(tr!(REBASE_SELECTED_COMMIT_NOT_ANCESTOR_HEAD_CANNOT_START).into());
    }
    let start_commit = checkout.commit_metadata(from_commit_oid)?;
    let base_oid = start_commit.parents.first().cloned();
    let commits = checkout.commits_between(base_oid.as_deref(), head_oid)?;
    if commits.is_empty() {
        return Err(tr!(REBASE_NO_COMMITS_AVAILABLE_REWRITE).into());
    }
    checkout.verify_head(&head)?;
    Ok(InteractiveRebasePreview {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        base_oid,
        commits,
    })
}

/// Execute an interactive rebase according to `items` (ordered oldest-to-newest).
pub fn execute_interactive(
    preview: &InteractiveRebasePreview,
    items: &[RebaseTodoItem],
    autostash: bool,
) -> Result<RebaseOutcome, String> {
    let checkout = Checkout::read(&preview.worktree)?;
    if checkout.identity != preview.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&preview.head)?;
    checkout.ensure_idle()?;
    if items.is_empty() {
        return Err(tr!(REBASE_INTERACTIVE_REBASE_PLAN_EMPTY).into());
    }

    let expected: HashSet<&str> = preview.commits.iter().map(|c| c.oid.as_str()).collect();
    let mut seen = HashSet::new();
    let mut has_prior_commit = false;
    for item in items {
        if !expected.contains(item.oid.as_str()) {
            return Err(tr!(REBASE_PLAN_CONTAINS_COMMIT_OUTSIDE_REBASE_RANGE).into());
        }
        if !seen.insert(item.oid.as_str()) {
            return Err(tr!(REBASE_PLAN_CONTAINS_DUPLICATE_COMMITS).into());
        }
        match &item.action {
            RebaseTodoAction::Pick => has_prior_commit = true,
            RebaseTodoAction::Reword(msg) => {
                if msg.trim().is_empty() || msg.contains('\0') {
                    return Err(tr!(REBASE_ENTER_VALID_COMMIT_MESSAGE_REWORD).into());
                }
                has_prior_commit = true;
            }
            RebaseTodoAction::Fixup => {
                if !has_prior_commit {
                    return Err(tr!(REBASE_FIRST_RETAINED_COMMIT_CANNOT_USE_FIXUP_KEEP).into());
                }
            }
            RebaseTodoAction::Squash(msg) => {
                if !has_prior_commit {
                    return Err(tr!(REBASE_FIRST_RETAINED_COMMIT_CANNOT_USE_SQUASH_KEEP).into());
                }
                if let Some(m) = msg
                    && (m.trim().is_empty() || m.contains('\0'))
                {
                    return Err(tr!(REBASE_CUSTOM_SQUASH_MESSAGE_CANNOT_BE_EMPTY).into());
                }
            }
            RebaseTodoAction::Drop => {}
        }
    }

    // Store message files, custom GIT_EDITOR helper, and todo script under git_dir so multi-step
    // conflict pauses survive app restarts and Skip never corrupts the preceding commit's message.
    let msg_dir = checkout.identity.git_dir.join(MSG_DIR_NAME);
    let _ = fs::remove_dir_all(&msg_dir);
    let by_oid_dir = msg_dir.join("by-oid");
    fs::create_dir_all(&by_oid_dir)
        .map_err(|e| tr_format!(RebaseFailedPrepareTemporaryRebaseDirectory, e))?;

    let mut todo = String::new();
    let mut needs_custom_editor = false;
    for item in items {
        match &item.action {
            RebaseTodoAction::Pick => {
                todo.push_str(&format!("pick {}\n", item.oid));
            }
            RebaseTodoAction::Reword(msg) => {
                let file = by_oid_dir.join(format!("{}.txt", item.oid));
                fs::write(&file, msg)
                    .map_err(|e| tr_format!(RebaseFailedWriteCommitMessageFile, e))?;
                needs_custom_editor = true;
                todo.push_str(&format!("reword {}\n", item.oid));
            }
            RebaseTodoAction::Fixup => {
                todo.push_str(&format!("fixup {}\n", item.oid));
            }
            RebaseTodoAction::Squash(Some(msg)) => {
                let file = by_oid_dir.join(format!("{}.txt", item.oid));
                fs::write(&file, msg)
                    .map_err(|e| tr_format!(RebaseFailedWriteCommitMessageFile, e))?;
                needs_custom_editor = true;
                todo.push_str(&format!("squash {}\n", item.oid));
            }
            RebaseTodoAction::Squash(None) => {
                todo.push_str(&format!("squash {}\n", item.oid));
            }
            RebaseTodoAction::Drop => {
                todo.push_str(&format!("drop {}\n", item.oid));
            }
        }
    }
    if needs_custom_editor {
        write_rebase_editor_script(&msg_dir)?;
    }
    let todo_file = msg_dir.join("todo.txt");
    fs::write(&todo_file, &todo).map_err(|e| tr_format!(RebaseFailedWriteRebasePlan, e))?;
    let seq_editor = format!("cp {} ", shell_quote(&checkout.worktree.root, &todo_file));

    let mut cmd = checkout.write_command();
    attach_rebase_editor(&checkout, &mut cmd);
    cmd.env("GIT_SEQUENCE_EDITOR", seq_editor)
        .args(["rebase", "-i"]);
    if autostash {
        cmd.arg("--autostash");
    }
    match &preview.base_oid {
        Some(base) => {
            cmd.arg(base);
        }
        None => {
            cmd.arg("--root");
        }
    }
    let output = run(&mut cmd)?;
    finish_rebase_command(
        &checkout,
        &preview.worktree,
        output,
        tr!(REBASE_INTERACTIVE_REBASE_FAILED),
    )
}

/// Stage a resolved conflicted path during an in-progress rebase.
pub fn mark_resolved(status: &RebaseStatus, path: &Path) -> Result<(), String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_status(&checkout, status)?;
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

/// Continue an in-progress rebase after conflicts are resolved and staged.
pub fn continue_rebase(status: &RebaseStatus) -> Result<RebaseOutcome, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_status(&checkout, status)?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.is_empty() {
        return Err(tr_format!(
            CommonResolveStageRemainingConflictsBeforeContinuing,
            value = join_paths(&conflicts)
        ));
    }
    let mut cmd = checkout.write_command();
    attach_rebase_editor(&checkout, &mut cmd);
    let output = run(cmd.args(["rebase", "--continue"]))?;
    finish_rebase_command(
        &checkout,
        &status.worktree,
        output,
        tr!(REBASE_FAILED_CONTINUE_REBASE),
    )
}

/// Skip the current conflicting/empty commit in an in-progress rebase.
pub fn skip_rebase(status: &RebaseStatus) -> Result<RebaseOutcome, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_status(&checkout, status)?;
    let mut cmd = checkout.write_command();
    attach_rebase_editor(&checkout, &mut cmd);
    let output = run(cmd.args(["rebase", "--skip"]))?;
    finish_rebase_command(
        &checkout,
        &status.worktree,
        output,
        tr!(REBASE_FAILED_SKIP_CURRENT_COMMIT_DURING_REBASE),
    )
}

/// Abort an in-progress rebase and restore original branch, HEAD, index, and worktree.
pub fn abort_rebase(status: &RebaseStatus) -> Result<RebaseAbortOutcome, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_status(&checkout, status)?;
    let output = run(checkout.write_command().args(["rebase", "--abort"]))?;
    let _ = fs::remove_dir_all(checkout.identity.git_dir.join(MSG_DIR_NAME));
    if !output.status.success() {
        return Err(operation_failure(tr!(REBASE_FAILED_ABORT_REBASE), &output));
    }
    if checkout.rebase_dir().is_some() {
        return Err(tr!(REBASE_STILL_PROGRESS_AFTER_ABORTING_CHECK_WORKTREE).into());
    }
    let head = checkout.head()?;
    let head_oid = head
        .oid
        .ok_or(tr!(REBASE_FAILED_READ_HEAD_AFTER_ABORTING_REBASE))?;
    Ok(RebaseAbortOutcome::Aborted { head_oid })
}

fn finish_rebase_command(
    checkout: &Checkout,
    target: &WorktreeTarget,
    output: Output,
    task: &str,
) -> Result<RebaseOutcome, String> {
    if let Some(status) = read_state(target)? {
        return Ok(RebaseOutcome::Stopped {
            status: Box::new(status),
            details: command_details(&output),
        });
    }
    let _ = fs::remove_dir_all(checkout.identity.git_dir.join(MSG_DIR_NAME));
    let has_unmerged = !checkout.unmerged_paths()?.is_empty();
    if has_unmerged || is_autostash_conflict_output(&output, has_unmerged) {
        let new_head_oid = checkout.head()?.oid.unwrap_or_default();
        return Ok(RebaseOutcome::AutostashConflict {
            new_head_oid,
            details: command_details(&output),
        });
    }
    if output.status.success() {
        let head = checkout.head()?;
        let new_head_oid = head
            .oid
            .ok_or(tr!(REBASE_FAILED_READ_HEAD_AFTER_REBASING))?;
        return Ok(RebaseOutcome::Completed { new_head_oid });
    }
    Err(operation_failure(task, &output))
}

pub(crate) fn is_autostash_conflict_output(output: &Output, has_unmerged: bool) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    stderr.contains("Applying autostash resulted in conflicts")
        || stdout.contains("Applying autostash resulted in conflicts")
        || (has_unmerged && (stderr.contains("autostash") || stdout.contains("autostash")))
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
        let mut cmd = self.command();
        cmd.env("GIT_EDITOR", "true")
            .env("GIT_SEQUENCE_EDITOR", "true")
            .args(["-c", "core.editor=true", "-c", "submodule.recurse=false"]);
        cmd
    }

    fn rebase_dir(&self) -> Option<(PathBuf, bool)> {
        let merge_dir = self.identity.git_dir.join("rebase-merge");
        if merge_dir.is_dir() {
            return Some((merge_dir, true));
        }
        let apply_dir = self.identity.git_dir.join("rebase-apply");
        if apply_dir.is_dir() {
            return Some((apply_dir, false));
        }
        None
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
        if self.rebase_dir().is_some() {
            return Err(tr!(COMMON_REBASE_PROGRESS_WORKTREE_CONTINUE_SKIP_OR_ABORT_FIRST).into());
        }
        for pseudo in ["CHERRY_PICK_HEAD", "MERGE_HEAD", "REVERT_HEAD"] {
            if self.pseudo_ref_oid(pseudo)?.is_some() {
                return Err(
                    tr!(COMMON_GIT_OPERATION_PROGRESS_WORKTREE_FINISH_OR_ABORT_FIRST).into(),
                );
            }
        }
        if self.identity.git_dir.join("sequencer").exists() {
            return Err(tr!(COMMON_GIT_OPERATION_PROGRESS_WORKTREE_FINISH_OR_ABORT_FIRST).into());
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

    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
        let output =
            run(self
                .command()
                .args(["merge-base", "--is-ancestor", ancestor, descendant]))?;
        match output.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(failure(tr!(COMMON_FAILED_CHECK_COMMIT_ANCESTRY), &output)),
        }
    }

    fn commit_subject(&self, oid: &str) -> Result<String, String> {
        let data = checked(
            self.command()
                .args(["log", "-1", "--no-show-signature", "--format=%s", oid, "--"]),
            tr!(COMMON_FAILED_READ_COMMIT_MESSAGE),
        )?;
        Ok(String::from_utf8_lossy(&data).trim().to_owned())
    }

    fn commit_metadata(&self, oid: &str) -> Result<Commit, String> {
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
            tr!(REBASE_FAILED_READ_COMMIT_DETAILS),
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
        Ok(Commit {
            oid: resolved_oid,
            parents: next()?.split_whitespace().map(String::from).collect(),
            author: next()?,
            date: next()?,
            timestamp: next()?.trim().parse::<i64>().ok(),
            subject: next()?,
            refs: Vec::new(),
        })
    }

    fn commits_between(
        &self,
        base_oid: Option<&str>,
        head_oid: &str,
    ) -> Result<Vec<Commit>, String> {
        let mut cmd = self.command();
        cmd.args([
            "log",
            "--reverse",
            "--no-merges",
            "--no-show-signature",
            "--no-color",
            "-z",
            crate::history::COMMIT_LOG_FORMAT,
        ]);
        match base_oid {
            Some(base) => {
                cmd.arg(format!("{base}..{head_oid}"));
            }
            None => {
                cmd.arg(head_oid);
            }
        }
        let data = checked(cmd.arg("--"), tr!(REBASE_FAILED_READ_LIST_COMMITS_REBASE))?;
        if data.is_empty() {
            return Ok(Vec::new());
        }
        let stripped = data.strip_suffix(b"\0").unwrap_or(&data);
        let mut iter = stripped.split(|&b| b == 0);
        let mut commits = Vec::new();
        while let Some(raw_oid) = iter.next() {
            let oid = object_id(raw_oid)?;
            let mut next = || {
                iter.next()
                    .map(|v| String::from_utf8_lossy(v).into_owned())
                    .ok_or_else(|| tr!(COMMON_GIT_RETURNED_INCOMPLETE_COMMIT_LIST).to_owned())
            };
            commits.push(Commit {
                oid,
                parents: next()?.split_whitespace().map(String::from).collect(),
                author: next()?,
                date: next()?,
                timestamp: next()?.trim().parse::<i64>().ok(),
                subject: next()?,
                refs: Vec::new(),
            });
        }
        Ok(commits)
    }
}

fn exact_ref_oid(checkout: &Checkout, reference: &OsStr) -> Result<String, String> {
    let output = checked(
        checkout
            .command()
            .args(["show-ref", "--verify", "--hash", "--"])
            .arg(reference),
        tr!(COMMON_FAILED_READ_SELECTED_BRANCH_REFERENCE),
    )?;
    object_id(line_content(&output)?)
}

fn verify_status(checkout: &Checkout, status: &RebaseStatus) -> Result<(), String> {
    if checkout.identity != status.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    if checkout.rebase_dir().is_none() {
        return Err(STALE_REBASE.get().into());
    }
    checkout.verify_head(&status.head)?;
    Ok(())
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_usize(path: &Path) -> Option<usize> {
    read_trimmed(path)?.parse().ok()
}

fn shell_quote(root: &Path, path: &Path) -> String {
    let git_path = crate::platform::git_path_for(root, path);
    let text = git_path.to_string_lossy();
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn write_rebase_editor_script(msg_dir: &Path) -> Result<(), String> {
    let script_path = msg_dir.join("editor.sh");
    // 原生 reword/squash 编辑器脚本：根据 rebase-merge/done 末尾已执行的命令及 OID 写入自定义提交说明。
    // 若遇冲突被 Skip，Git 不会触发该步骤的编辑器，彻底杜绝篡改前一条提交说明。
    let script = r#"#!/bin/sh
TARGET="$1"
MSG_DIR="$(dirname "$0")"
GIT_DIR="$(dirname "$MSG_DIR")"
DONE_FILE="$GIT_DIR/rebase-merge/done"
if [ -f "$DONE_FILE" ]; then
  MATCH=""
  LINE_NO=$(wc -l < "$DONE_FILE" | tr -d ' ')
  while [ "$LINE_NO" -gt 0 ]; do
    LINE=$(sed -n "${LINE_NO}p" "$DONE_FILE")
    CMD=$(printf '%s\n' "$LINE" | awk '{print $1}')
    OID=$(printf '%s\n' "$LINE" | awk '{print $2}')
    case "$CMD" in
      reword|r|squash|s)
        if [ -n "$OID" ]; then
          if [ -f "$MSG_DIR/by-oid/$OID.txt" ]; then
            MATCH="$MSG_DIR/by-oid/$OID.txt"
            break
          fi
          for cand in "$MSG_DIR/by-oid/${OID}"*.txt; do
            if [ -f "$cand" ]; then
              MATCH="$cand"
              break
            fi
          done
          [ -n "$MATCH" ] && break
        fi
        if [ "$CMD" = "reword" ] || [ "$CMD" = "r" ]; then
          break
        fi
        ;;
      fixup|f)
        ;;
      pick|p)
        break
        ;;
    esac
    LINE_NO=$((LINE_NO - 1))
  done
  if [ -n "$MATCH" ]; then
    cp "$MATCH" "$TARGET"
  fi
fi
exit 0
"#;
    fs::write(&script_path, script)
        .map_err(|e| tr_format!(RebaseFailedWriteRebaseEditorScript, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o700);
        fs::set_permissions(&script_path, perms)
            .map_err(|e| tr_format!(RebaseFailedSetPermissionsRebaseEditorScript, e))?;
    }
    Ok(())
}

fn attach_rebase_editor(checkout: &Checkout, cmd: &mut Command) {
    let editor = checkout
        .identity
        .git_dir
        .join(MSG_DIR_NAME)
        .join("editor.sh");
    if editor.is_file() {
        // 显式通过 `sh` 启动脚本，兼容 Windows 下向 WSL2 9P 写入脚本默认无 POSIX +x 权限位的场景。
        cmd.env(
            "GIT_EDITOR",
            format!("sh {}", shell_quote(&checkout.worktree.root, &editor)),
        );
    }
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
