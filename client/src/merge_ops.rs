//! Git branch merge preview, execution, conflict resolution helpers, and commit/abort recovery.

use crate::i18n::LocalizedText;
use crate::i18n::WORKTREE_CHANGED;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use crate::{
    git::{
        self, WorktreeIdentity, checked, failure, line_content, object_id, os_string, run,
        worktree_identity,
    },
    staging::ChangesHead,
    worktree::WorktreeTarget,
};

const STALE_MERGE: LocalizedText = msg::MERGE_STATE_CHANGED_REFRESH_TRY_AGAIN;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MergeMode {
    #[default]
    Default,
    NoFastForward,
    NoCommit,
    FastForwardOnly,
    Squash,
}

impl MergeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => tr!(MERGE_STANDARD_MERGE_ALLOW_FAST_FORWARD),
            Self::NoFastForward => tr!(MERGE_ALWAYS_CREATE_MERGE_COMMIT_NO_FF),
            Self::NoCommit => tr!(MERGE_WITHOUT_COMMITTING_NO_COMMIT),
            Self::FastForwardOnly => tr!(MERGE_FAST_FORWARD_ONLY_FF_ONLY),
            Self::Squash => tr!(MERGE_SQUASH_INTO_INDEX_SQUASH),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MergeRelation {
    AlreadyUpToDate,
    FastForward,
    ThreeWay,
}

impl MergeRelation {
    pub fn label(self) -> &'static str {
        match self {
            Self::AlreadyUpToDate => {
                tr!(MERGE_ALREADY_UP_DATE_CURRENT_BRANCH_CONTAINS_TARGET_COMMIT)
            }
            Self::FastForward => tr!(MERGE_FAST_FORWARD_POSSIBLE),
            Self::ThreeWay => tr!(MERGE_BRANCHES_HAVE_DIVERGED_THREE_WAY_MERGE_REQUIRED),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergeStatus {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    merge_head: String,
    merge_message: String,
    conflicts: Vec<PathBuf>,
    is_squash: bool,
}

impl MergeStatus {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn merge_head(&self) -> &str {
        &self.merge_head
    }

    pub fn merge_message(&self) -> &str {
        self.merge_message.lines().next().unwrap_or_default()
    }

    /// The editable body is separate from the short banner label.
    pub fn commit_message(&self) -> &str {
        &self.merge_message
    }

    pub fn matches_snapshot(&self, snapshot: &crate::staging::ChangesSnapshot) -> bool {
        snapshot.worktree == self.worktree && snapshot.head == self.head
    }

    pub(crate) fn verify_for_commit(&self) -> Result<(), String> {
        let checkout = Checkout::read(&self.worktree)?;
        verify_status(&checkout, self)
    }

    pub fn conflicts(&self) -> &[PathBuf] {
        &self.conflicts
    }

    pub fn is_squash(&self) -> bool {
        self.is_squash
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergePreview {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    source_ref: OsString,
    source_display: String,
    source_oid: String,
    source_subject: String,
    relation: MergeRelation,
}

impl MergePreview {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn branch_ref(&self) -> Option<&OsStr> {
        self.head.branch_ref.as_deref()
    }

    pub fn head_oid(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }

    pub fn source_ref(&self) -> &OsStr {
        &self.source_ref
    }

    pub fn source_display(&self) -> &str {
        &self.source_display
    }

    pub fn source_oid(&self) -> &str {
        &self.source_oid
    }

    pub fn source_subject(&self) -> &str {
        &self.source_subject
    }

    pub fn relation(&self) -> MergeRelation {
        self.relation
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeOutcome {
    AlreadyUpToDate,
    FastForwarded {
        new_head_oid: String,
    },
    Merged {
        new_head_oid: String,
    },
    /// Applied to the index and worktree with `MERGE_HEAD` kept, awaiting `commit_merge` or `abort_merge`.
    Uncommitted {
        status: Box<MergeStatus>,
    },
    Squashed,
    Stopped {
        status: Box<MergeStatus>,
        details: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeAbortOutcome {
    Aborted { head_oid: String },
}

/// Inspect whether the worktree currently has an in-progress merge (`MERGE_HEAD` or conflicted `--squash`).
pub fn read_state(target: &WorktreeTarget) -> Result<Option<MergeStatus>, String> {
    let checkout = Checkout::read(target)?;
    if let Some(merge_head) = checkout.pseudo_ref_oid("MERGE_HEAD")? {
        let head = checkout.head()?;
        let conflicts = checkout.unmerged_paths()?;
        let merge_message = read_merge_message(&checkout.identity.git_dir, "MERGE_MSG")
            .unwrap_or_else(|| format!("Merge commit {}", &merge_head[..merge_head.len().min(8)]));
        checkout.verify_head(&head)?;
        return Ok(Some(MergeStatus {
            worktree: target.clone(),
            identity: checkout.identity,
            head,
            merge_head,
            merge_message,
            conflicts,
            is_squash: false,
        }));
    }
    // 兼容 `git merge --squash`：Git 不创建 MERGE_HEAD，而是写入 SQUASH_MSG（无论仍在冲突中还是冲突已解决待提交/中止，均保留 MergeStatus）。
    if checkout.identity.git_dir.join("SQUASH_MSG").is_file() {
        let conflicts = checkout.unmerged_paths()?;
        let head = checkout.head()?;
        let merge_message = read_merge_message(&checkout.identity.git_dir, "SQUASH_MSG")
            .unwrap_or_else(|| "Squash merge".to_owned());
        checkout.verify_head(&head)?;
        return Ok(Some(MergeStatus {
            worktree: target.clone(),
            identity: checkout.identity,
            head,
            merge_head: "SQUASH".to_owned(),
            merge_message,
            conflicts,
            is_squash: true,
        }));
    }
    Ok(None)
}

/// Build a confirmation preview for merging `source_ref` (full refname like `refs/heads/feat` or `refs/remotes/origin/main`)
/// into the current checkout.
pub fn preview(target: &WorktreeTarget, source_ref: &OsStr) -> Result<MergePreview, String> {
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
        .ok_or(tr!(MERGE_CANNOT_MERGE_INTO_BRANCH_NO_COMMITS))?;
    if head.branch_ref.as_deref() == Some(source_ref) {
        return Err(tr!(MERGE_CANNOT_MERGE_CURRENT_BRANCH_INTO_ITSELF).into());
    }
    let source_oid = exact_ref_oid(&checkout, source_ref)?;
    let source_subject = checkout.commit_subject(&source_oid)?;
    let relation = if checkout.is_ancestor(&source_oid, head_oid)? {
        MergeRelation::AlreadyUpToDate
    } else if checkout.is_ancestor(head_oid, &source_oid)? {
        MergeRelation::FastForward
    } else {
        MergeRelation::ThreeWay
    };
    checkout.verify_head(&head)?;
    let raw = source_ref.to_string_lossy();
    let source_display = raw
        .strip_prefix("refs/heads/")
        .or_else(|| raw.strip_prefix("refs/remotes/"))
        .unwrap_or(&raw)
        .to_owned();
    Ok(MergePreview {
        worktree: target.clone(),
        identity: checkout.identity,
        head,
        source_ref: source_ref.to_os_string(),
        source_display,
        source_oid,
        source_subject,
        relation,
    })
}

/// Execute a previously previewed merge using `mode`.
pub fn execute(preview: &MergePreview, mode: MergeMode) -> Result<MergeOutcome, String> {
    let checkout = Checkout::read(&preview.worktree)?;
    if checkout.identity != preview.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&preview.head)?;
    checkout.ensure_idle()?;
    if exact_ref_oid(&checkout, &preview.source_ref)? != preview.source_oid {
        return Err(tr!(MERGE_SOURCE_BRANCH_MOVED_PREVIEW_MERGE_AGAIN).into());
    }
    let old_head_oid = preview
        .head
        .oid
        .as_deref()
        .ok_or(tr!(MERGE_CANNOT_MERGE_INTO_BRANCH_NO_COMMITS))?;
    if preview.relation == MergeRelation::AlreadyUpToDate && mode != MergeMode::Squash {
        return Ok(MergeOutcome::AlreadyUpToDate);
    }

    if preview.source_ref.as_encoded_bytes().starts_with(b"-") {
        return Err(tr!(MERGE_INVALID_SOURCE_REFERENCE_MERGE).into());
    }
    let mut command = checkout.write_command();
    // 清空当前分支可能配置的 `branch.<name>.mergeoptions`，避免意外改变用户选择的合并模式。
    if let Some(branch_ref) = preview.head.branch_ref.as_deref()
        && let Some(branch_name) = branch_ref.as_encoded_bytes().strip_prefix(b"refs/heads/")
        && let Ok(name_os) = os_string(branch_name)
    {
        let mut clear_opt = OsString::from("branch.");
        clear_opt.push(&name_os);
        clear_opt.push(".mergeoptions=");
        command.arg("-c").arg(clear_opt);
    }
    command.args(["merge", "--no-edit"]);
    match mode {
        MergeMode::Default => {}
        MergeMode::NoFastForward => {
            command.arg("--no-ff");
        }
        MergeMode::NoCommit => {
            // `--no-commit` alone still moves the branch when a fast-forward is possible.
            command.args(["--no-ff", "--no-commit"]);
        }
        MergeMode::FastForwardOnly => {
            command.arg("--ff-only");
        }
        MergeMode::Squash => {
            command.arg("--squash");
        }
    }
    if mode == MergeMode::NoCommit {
        // A fetch can move a tracking ref between the preflight and Git
        // opening it. Keep the human-readable subject but merge the exact tip.
        let source = &preview.source_display;
        command
            .arg("-m")
            .arg(tr_format!(MergeReviewSubject, source));
        command.arg("--").arg(&preview.source_oid);
    } else {
        command.arg(&preview.source_ref);
    }

    let output = run(&mut command)?;
    if mode == MergeMode::NoCommit {
        let Some(status) = read_state(&preview.worktree)? else {
            return if output.status.success() {
                Err(STALE_MERGE.get().into())
            } else {
                Err(operation_failure(tr!(MERGE_FAILED), &output))
            };
        };
        if status.identity != preview.identity
            || status.head != preview.head
            || status.merge_head != preview.source_oid
            || status.is_squash
        {
            return Err(STALE_MERGE.get().into());
        }
        if !output.status.success() && status.conflicts.is_empty() {
            return Err(operation_failure(tr!(MERGE_FAILED), &output));
        }
        return if status.conflicts.is_empty() {
            Ok(MergeOutcome::Uncommitted {
                status: Box::new(status),
            })
        } else {
            Ok(MergeOutcome::Stopped {
                status: Box::new(status),
                details: command_details(&output),
            })
        };
    }
    if output.status.success() {
        if mode == MergeMode::Squash {
            return Ok(MergeOutcome::Squashed);
        }
        let head = checkout.head()?;
        let new_head_oid = head.oid.ok_or(tr!(COMMON_FAILED_READ_HEAD_AFTER_MERGING))?;
        if new_head_oid == old_head_oid {
            return Ok(MergeOutcome::AlreadyUpToDate);
        }
        if new_head_oid == preview.source_oid {
            return Ok(MergeOutcome::FastForwarded { new_head_oid });
        }
        return Ok(MergeOutcome::Merged { new_head_oid });
    }

    if let Some(status) = read_state(&preview.worktree)? {
        return Ok(MergeOutcome::Stopped {
            status: Box::new(status),
            details: command_details(&output),
        });
    }

    Err(operation_failure(tr!(MERGE_FAILED), &output))
}

/// Stage a resolved conflict path during an in-progress merge.
pub fn mark_resolved(status: &MergeStatus, path: &Path) -> Result<(), String> {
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

/// Complete an in-progress merge once all conflicts have been resolved and staged.
pub fn commit_merge(status: &MergeStatus, message: Option<&str>) -> Result<String, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_status(&checkout, status)?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.is_empty() {
        return Err(tr_format!(
            MergeResolveStageAllRemainingConflictsBeforeCommittingMerge,
            value = join_paths(&conflicts)
        ));
    }
    let mut cmd = checkout.write_command();
    if let Some(msg) = message.map(str::trim).filter(|m| !m.is_empty()) {
        cmd.args(["commit", "-m", msg]);
    } else if status.is_squash {
        let squash_msg = checkout.identity.git_dir.join("SQUASH_MSG");
        if squash_msg.is_file() {
            cmd.arg("commit").arg("-F").arg(&squash_msg);
        } else {
            cmd.args(["commit", "--no-edit"]);
        }
    } else {
        cmd.args(["commit", "--no-edit"]);
    }
    let output = run(&mut cmd)?;
    if !output.status.success() {
        return Err(operation_failure(
            tr!(MERGE_FAILED_COMPLETE_MERGE_COMMIT),
            &output,
        ));
    }
    if status.is_squash {
        let _ = fs::remove_file(checkout.identity.git_dir.join("SQUASH_MSG"));
    } else if checkout.pseudo_ref_oid("MERGE_HEAD")?.is_some() {
        return Err(tr!(MERGE_HEAD_STILL_EXISTS_AFTER_COMMITTING_MERGE).into());
    }
    let head = checkout.head()?;
    head.oid
        .ok_or_else(|| tr!(MERGE_FAILED_READ_HEAD_AFTER_MERGE_COMMIT).into())
}

/// Abort an in-progress merge and restore HEAD, index, and worktree.
pub fn abort_merge(status: &MergeStatus) -> Result<MergeAbortOutcome, String> {
    let checkout = Checkout::read(&status.worktree)?;
    verify_status(&checkout, status)?;
    if status.is_squash {
        // `--squash` 冲突无 MERGE_HEAD，不能用 `git merge --abort`，需用 `git reset --merge` 并清理 SQUASH_MSG。
        let output = run(checkout.write_command().args(["reset", "--merge"]))?;
        if !output.status.success() {
            return Err(operation_failure(
                tr!(MERGE_FAILED_ABORT_SQUASH_MERGE),
                &output,
            ));
        }
        let _ = fs::remove_file(checkout.identity.git_dir.join("SQUASH_MSG"));
        let head = checkout.head()?;
        let head_oid = head
            .oid
            .ok_or(tr!(MERGE_FAILED_READ_HEAD_AFTER_ABORTING_SQUASH_MERGE))?;
        return Ok(MergeAbortOutcome::Aborted { head_oid });
    }
    let output = run(checkout.write_command().args(["merge", "--abort"]))?;
    if !output.status.success() {
        return Err(operation_failure(tr!(MERGE_FAILED_ABORT_MERGE), &output));
    }
    if checkout.pseudo_ref_oid("MERGE_HEAD")?.is_some() {
        return Err(tr!(MERGE_HEAD_STILL_EXISTS_AFTER_ABORTING_CHECK_WORKTREE).into());
    }
    let head = checkout.head()?;
    let head_oid = head
        .oid
        .ok_or(tr!(MERGE_FAILED_READ_HEAD_AFTER_ABORTING_MERGE))?;
    Ok(MergeAbortOutcome::Aborted { head_oid })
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
        if self.pseudo_ref_oid("MERGE_HEAD")?.is_some() {
            return Err(tr!(MERGE_PROGRESS_WORKTREE_COMPLETE_OR_ABORT_FIRST).into());
        }
        for pseudo in ["CHERRY_PICK_HEAD", "REVERT_HEAD"] {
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

fn verify_status(checkout: &Checkout, status: &MergeStatus) -> Result<(), String> {
    if checkout.identity != status.identity {
        return Err(WORKTREE_CHANGED.get().into());
    }
    checkout.verify_head(&status.head)?;
    if status.is_squash {
        if !checkout.identity.git_dir.join("SQUASH_MSG").is_file() {
            return Err(STALE_MERGE.get().into());
        }
        return Ok(());
    }
    let current = checkout.pseudo_ref_oid("MERGE_HEAD")?;
    if current.as_deref() != Some(status.merge_head.as_str()) {
        return Err(STALE_MERGE.get().into());
    }
    Ok(())
}

fn read_merge_message(git_dir: &Path, filename: &str) -> Option<String> {
    // A conflict list appended by Git can be huge. Never put it in the
    // editable draft, and never silently offer a truncated commit message.
    const MAX_MESSAGE: u64 = 64 * 1024;
    let mut bytes = Vec::new();
    fs::File::open(git_dir.join(filename))
        .ok()?
        .take(MAX_MESSAGE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let body = text
        .split_once("\n# Conflicts:\n")
        .filter(|(_, list)| {
            list.lines()
                .all(|line| line.trim().is_empty() || line.starts_with('#'))
        })
        .map_or(text.as_ref(), |(body, _)| body);
    if body.len() > MAX_MESSAGE as usize {
        return Some(String::new());
    }
    let body = body.trim();
    (!body.is_empty()).then(|| body.to_owned())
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
