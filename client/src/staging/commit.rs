mod output;

use super::{
    ChangeDiff, ChangeKind, ChangesHead, ChangesSnapshot, DiffSide, Entries, Entry, FileChange,
    Repo, STALE_CHECKOUT, STALE_DIFF, STALE_INDEX, check_changed_paths, check_head, checked,
    checked_input, command_error, copy_index_file, io_error, line, nul_records, object_id,
    os_bytes, patch, path_bytes, run, single_entry,
};
use crate::tr;
use crate::tr_format;
use crate::worktree::WorktreeTarget;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CommitOptions {
    pub sign_off: bool,
    pub no_verify: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommitScope {
    AllStaged,
    Selected(Vec<CommitSelection>),
    CheckedPaths {
        /// 本次提交包含工作区最新完整内容（覆盖未跟踪、未暂存修改/删除、已暂存+工作区再修改、已暂存重命名等）
        include_full: Vec<PathBuf>,
        /// 仅提交当前 Git Index 中已暂存的变更（用于合并列表中半选 Partial 状态的文件）
        include_staged_only: Vec<PathBuf>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommitSelection {
    File(ChangeDiff),
    Hunks {
        diff: ChangeDiff,
        hunk_ids: Vec<usize>,
    },
}

impl CommitSelection {
    fn diff(&self) -> &ChangeDiff {
        match self {
            Self::File(diff) | Self::Hunks { diff, .. } => diff,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommitPreview {
    pub worktree: WorktreeTarget,
    pub head: ChangesHead,
    pub files: Vec<FileChange>,
    pub text: String,
    snapshot: ChangesSnapshot,
    scope: CommitScope,
    expected_tree: String,
    expected_index: Entries,
    expected_remaining: Entries,
}

pub fn prepare_commit(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    scope: CommitScope,
) -> Result<CommitPreview, String> {
    let repo = Repo::open(worktree)?;
    if worktree != &snapshot.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    repo.verify_identity(&snapshot.identity)?;
    repo.ensure_ordinary_commit()?;
    let scratch = repo.scratch()?;
    let plan = repo.commit_plan(scratch.path(), snapshot, &scope)?;
    let (files, text) = repo.describe_commit(&snapshot.head, &plan.tree)?;
    repo.check_head(&snapshot.head)?;
    if repo.entries(None)? != plan.original {
        return Err(STALE_INDEX.get().into());
    }
    Ok(CommitPreview {
        worktree: worktree.clone(),
        head: snapshot.head.clone(),
        files,
        text,
        snapshot: snapshot.clone(),
        scope,
        expected_tree: plan.tree,
        expected_index: plan.original,
        expected_remaining: plan.remaining_entries,
    })
}

pub fn commit(
    worktree: &WorktreeTarget,
    preview: &CommitPreview,
    message: &str,
) -> Result<String, String> {
    commit_with_options(worktree, preview, message, CommitOptions::default())
}

pub fn quick_commit_staged(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    message: &str,
    options: CommitOptions,
) -> Result<String, String> {
    quick_commit_scope(worktree, snapshot, CommitScope::AllStaged, message, options)
}

/// 按指定提交范围原子提交工作区变更（支持全量已暂存、差异块或合并列表勾选路径）。
pub fn quick_commit_scope(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    scope: CommitScope,
    message: &str,
    options: CommitOptions,
) -> Result<String, String> {
    let preview = prepare_commit(worktree, snapshot, scope)?;
    commit_with_options(worktree, &preview, message, options)
}

/// 使用指定提交范围原子 Amend 最近一次提交，同时保留未勾选的原有暂存区内容。
pub fn amend_with_scope(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    expected_head_oid: &str,
    scope: CommitScope,
    message: &str,
    options: CommitOptions,
) -> Result<String, String> {
    if snapshot.head.oid.as_deref() != Some(expected_head_oid) {
        return Err(STALE_CHECKOUT.get().into());
    }
    execute_commit(
        worktree,
        snapshot,
        &scope,
        CommitMode::Amend,
        message,
        options,
    )
}

pub fn commit_with_options(
    worktree: &WorktreeTarget,
    preview: &CommitPreview,
    message: &str,
    options: CommitOptions,
) -> Result<String, String> {
    if worktree != &preview.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    check_head(&preview.snapshot.head, &preview.head)?;
    execute_commit(
        worktree,
        &preview.snapshot,
        &preview.scope,
        CommitMode::New(preview),
        message,
        options,
    )
}

/// Finish only the reviewed index. Reuse the ordinary transaction guard
/// so hooks cannot replace the tree or parents after the user's approval.
pub(crate) fn commit_reviewed_merge(
    status: &crate::merge_ops::MergeStatus,
    snapshot: &ChangesSnapshot,
    message: &str,
) -> Result<String, String> {
    if !status.matches_snapshot(snapshot) || !status.conflicts().is_empty() {
        return Err(tr!(MERGE_STATE_CHANGED_REFRESH_TRY_AGAIN).into());
    }
    execute_commit(
        status.worktree(),
        snapshot,
        &CommitScope::AllStaged,
        CommitMode::Merge(status),
        message,
        CommitOptions::default(),
    )
}

enum CommitMode<'a> {
    Merge(&'a crate::merge_ops::MergeStatus),
    New(&'a CommitPreview),
    Amend,
}

// Both operations use a candidate index. Only index preparation may suppress
// hooks. The actual commit must always install the transaction guard.
fn execute_commit(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    scope: &CommitScope,
    mode: CommitMode<'_>,
    message: &str,
    options: CommitOptions,
) -> Result<String, String> {
    if message.trim().is_empty() || message.contains('\0') {
        return Err(tr!(COMMON_ENTER_VALID_COMMIT_MESSAGE).into());
    }
    if worktree != &snapshot.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    let repo = Repo::open(worktree)?;
    repo.verify_identity(&snapshot.identity)?;
    let mut lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let head = &snapshot.head;
    let amend = matches!(mode, CommitMode::Amend);
    let merge = if let CommitMode::Merge(status) = mode {
        Some(status)
    } else {
        None
    };
    let plan = if let Some(status) = merge {
        status.verify_for_commit()?;
        // This path never accepts partial selection. Compare porcelain v2
        // modes, object IDs and both file groups under the real index lock.
        let index = scratch.path().join("merge-index");
        repo.copy_index(&index)?;
        if repo.changes(Some(&index))? != *snapshot {
            return Err(tr!(MERGE_REVIEW_CHANGED).into());
        }
        CommitPlan {
            tree: repo.write_tree(&index)?,
            original: Entries::default(),
            remaining_entries: Entries::default(),
            commit_index: index.clone(),
            remaining: index,
        }
    } else {
        repo.ensure_ordinary_commit()?;
        repo.commit_plan_with_mode(scratch.path(), snapshot, scope, amend)?
    };
    if let CommitMode::New(preview) = mode
        && (plan.original != preview.expected_index
            || plan.tree != preview.expected_tree
            || plan.remaining_entries != preview.expected_remaining)
    {
        return Err(STALE_INDEX.get().into());
    }
    lock.prepare(&plan.remaining)?;
    repo.verify_current(head)?;
    let (mut command, guard) = repo.guarded_commit_command(
        scratch.path(),
        head,
        &plan,
        amend,
        merge.filter(|s| !s.is_squash()).map(|s| s.merge_head()),
    )?;
    command.args(["commit", "--file=-"]);
    if amend {
        command.arg("--amend");
    }
    if options.sign_off {
        command.arg("--signoff");
    }
    if options.no_verify {
        command.arg("--no-verify");
    }
    let task = if merge.is_some() {
        tr!(MERGE_FAILED_COMPLETE_MERGE_COMMIT)
    } else if amend {
        tr!(COMMIT_CHECK_AMEND_FAILED)
    } else {
        tr!(COMMIT_CHECK_COMMIT_FAILED)
    };
    let outcome = output::run_commit(command, message.as_bytes(), task);
    let oid = match repo.committed_oid(&guard, head) {
        Ok(Some(oid)) => oid,
        Ok(None) if let Err(error) = outcome => return Err(guard.describe_failure(error)),
        result => {
            let detail = match result {
                Err(reason) => reason,
                _ => tr!(COMMIT_CHECK_GIT_DID_NOT_RETURN_VERIFIABLE_COMMITTED_REFERENCE).into(),
            };
            let kept = scratch.keep();
            return Err(tr_format!(
                CommitCheckCommitOutcomeUncertainRefreshCheckHeadRecovery,
                kept = kept.display(),
                detail
            ));
        }
    };

    let updated_head = ChangesHead {
        branch_ref: head.branch_ref.clone(),
        oid: Some(oid.clone()),
    };
    let publication = repo
        .verify_current(&updated_head)
        .and_then(|()| lock.refresh(&plan.remaining))
        .and_then(|()| lock.publish());
    if let Err(error) = publication {
        let _ = scratch.keep();
        return Err(tr_format!(
            CommitCheckCommitCreatedButIndexCouldNotBe,
            oid,
            remaining = plan.remaining.display(),
            error
        ));
    }
    match outcome {
        Ok(_) => Ok(oid),
        Err(error) => Err(tr_format!(
            CommitCheckCommitCreatedGitReportedErrorAfterCommitting,
            oid,
            error
        )),
    }
}

struct CommitGuard {
    prepared: PathBuf,
    committed: PathBuf,
    hook_failure: PathBuf,
}

impl CommitGuard {
    fn describe_failure(&self, detail: String) -> String {
        // Only label a rejection if a blocking hook actually failed. A Git
        // error (e.g. signing) should keep its own explanation.
        let mut name = String::new();
        if let Ok(file) = fs::File::open(&self.hook_failure)
            && file.take(32).read_to_string(&mut name).is_ok()
            && matches!(
                name.trim(),
                "pre-commit" | "prepare-commit-msg" | "commit-msg"
            )
        {
            let name = name.trim();
            return tr_format!(CommitCheckCommitStoppedFailed, name, detail);
        }
        detail
    }
}

struct CommitPlan {
    tree: String,
    original: Entries,
    commit_index: PathBuf,
    remaining: PathBuf,
    remaining_entries: Entries,
}

impl Repo<'_> {
    fn ensure_ordinary_commit(&self) -> Result<(), String> {
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
        ] {
            match fs::symlink_metadata(self.identity.git_dir.join(marker)) {
                Ok(_) => {
                    return Err(
                        tr!(COMMIT_CHECK_FINISH_CURRENT_GIT_OPERATION_BEFORE_COMMITTING).into(),
                    );
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error(error)),
            }
        }
        Ok(())
    }

    fn commit_plan(
        &self,
        scratch: &Path,
        snapshot: &ChangesSnapshot,
        scope: &CommitScope,
    ) -> Result<CommitPlan, String> {
        self.commit_plan_with_mode(scratch, snapshot, scope, false)
    }

    fn commit_plan_with_mode(
        &self,
        scratch: &Path,
        snapshot: &ChangesSnapshot,
        scope: &CommitScope,
        allow_empty: bool,
    ) -> Result<CommitPlan, String> {
        let baseline = scratch.join("baseline");
        self.copy_index(&baseline)?;
        let current = self.changes(Some(&baseline))?;
        check_head(&snapshot.head, &current.head)?;
        if current.staged_records != snapshot.staged_records {
            return Err(STALE_INDEX.get().into());
        }
        if current
            .unstaged
            .iter()
            .any(|file| matches!(file.kind, ChangeKind::Conflicted(_)))
        {
            return Err(tr!(COMMIT_CHECK_INDEX_STILL_CONTAINS_UNRESOLVED_CONFLICTS).into());
        }
        let original = self.entries(Some(&baseline))?;
        let plan = match scope {
            CommitScope::AllStaged => CommitPlan {
                tree: self.write_tree(&baseline)?,
                remaining_entries: original.clone(),
                original,
                commit_index: baseline.clone(),
                remaining: baseline,
            },
            CommitScope::Selected(selections) => {
                self.selected_plan(scratch, &baseline, &current, original, selections)?
            }
            CommitScope::CheckedPaths {
                include_full,
                include_staged_only,
            } => self.checked_paths_plan(
                scratch,
                &baseline,
                &current,
                original,
                include_full,
                include_staged_only,
                allow_empty,
            )?,
        };
        self.check_head(&snapshot.head)?;
        Ok(plan)
    }

    #[allow(clippy::too_many_arguments)]
    fn checked_paths_plan(
        &self,
        scratch: &Path,
        baseline: &Path,
        current: &ChangesSnapshot,
        original: Entries,
        include_full: &[PathBuf],
        include_staged_only: &[PathBuf],
        allow_empty: bool,
    ) -> Result<CommitPlan, String> {
        let full_set: BTreeSet<&Path> = include_full.iter().map(PathBuf::as_path).collect();
        let staged_only_set: BTreeSet<&Path> =
            include_staged_only.iter().map(PathBuf::as_path).collect();
        if full_set.iter().any(|path| staged_only_set.contains(path)) {
            return Err(tr!(COMMIT_CHECK_CANNOT_COMMIT_SAME_FILE_BOTH_FULLY_PARTIALLY).into());
        }
        if !allow_empty && full_set.is_empty() && staged_only_set.is_empty() {
            return Err(tr!(COMMIT_CHECK_SELECT_FILES_COMMIT).into());
        }

        let staged_map: BTreeMap<&Path, &FileChange> = current
            .staged
            .iter()
            .map(|file| (file.path.as_path(), file))
            .collect();
        let unstaged_map: BTreeMap<&Path, &FileChange> = current
            .unstaged
            .iter()
            .map(|file| (file.path.as_path(), file))
            .collect();

        for &path in &staged_only_set {
            let Some(file) = staged_map.get(path) else {
                return Err(STALE_INDEX.get().into());
            };
            if matches!(file.kind, ChangeKind::Conflicted(_))
                || unstaged_map
                    .get(path)
                    .is_some_and(|u| matches!(u.kind, ChangeKind::Conflicted(_)))
            {
                return Err(tr!(COMMON_RESOLVE_FILE_CONFLICTS_FIRST).into());
            }
        }
        for &path in &full_set {
            let staged_hit = staged_map.get(path);
            let unstaged_hit = unstaged_map.get(path);
            if staged_hit.is_none() && unstaged_hit.is_none() {
                return Err(STALE_DIFF.get().into());
            }
            if staged_hit.is_some_and(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
                || unstaged_hit.is_some_and(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            {
                return Err(tr!(COMMON_RESOLVE_FILE_CONFLICTS_FIRST).into());
            }
        }

        let commit_index = scratch.join("commit-index");
        self.read_tree(&commit_index, current.head.oid.as_deref())?;
        let remaining = scratch.join("remaining-index");
        if baseline.exists() {
            copy_index_file(baseline, &remaining)?;
        } else {
            self.read_tree(&remaining, None)?;
        }

        if full_set.is_empty() && staged_only_set.is_empty() {
            return Ok(CommitPlan {
                tree: self.write_tree(&commit_index)?,
                commit_index,
                remaining,
                remaining_entries: original.clone(),
                original,
            });
        }

        let mut staged_copy_paths: BTreeSet<&Path> = BTreeSet::new();
        let mut committed_op_paths: BTreeSet<PathBuf> = BTreeSet::new();
        for &path in staged_only_set.iter().chain(full_set.iter()) {
            if let Some(staged_file) = staged_map.get(path) {
                for op_path in staged_file.operation_paths() {
                    staged_copy_paths.insert(op_path);
                    committed_op_paths.insert(op_path.to_path_buf());
                }
            }
        }
        self.set_paths(&commit_index, &original, &staged_copy_paths)?;

        let mut unstaged_files: Vec<&FileChange> = full_set
            .iter()
            .filter_map(|path| unstaged_map.get(path).copied())
            .collect();
        // 先执行删除以腾出路径空间，防止工作区文件与目录互相替换时产生索引冲突
        unstaged_files.sort_by_key(|file| !matches!(file.kind, ChangeKind::Deleted));
        for file in unstaged_files {
            self.stage_file(&commit_index, file)?;
            for op_path in file.operation_paths() {
                committed_op_paths.insert(op_path.to_path_buf());
            }
        }

        let commit_entries = self.entries(Some(&commit_index))?;
        let committed_refs: BTreeSet<&Path> =
            committed_op_paths.iter().map(PathBuf::as_path).collect();
        self.set_paths(&remaining, &commit_entries, &committed_refs)?;
        let remaining_entries = self.entries(Some(&remaining))?;

        Ok(CommitPlan {
            tree: self.write_tree(&commit_index)?,
            commit_index,
            remaining,
            original,
            remaining_entries,
        })
    }

    fn selected_plan(
        &self,
        scratch: &Path,
        baseline: &Path,
        current: &ChangesSnapshot,
        original: Entries,
        selections: &[CommitSelection],
    ) -> Result<CommitPlan, String> {
        if selections.is_empty() {
            return Err(tr!(COMMIT_CHECK_SELECT_FILES_OR_HUNKS_COMMIT).into());
        }
        let commit_index = scratch.join("commit-index");
        self.read_tree(&commit_index, current.head.oid.as_deref())?;
        let mut seen = BTreeSet::new();
        for selection in selections {
            let shown = selection.diff();
            for path in shown.file.operation_paths() {
                if !seen.insert((shown.side, path)) {
                    return Err(tr!(COMMIT_CHECK_SAME_FILE_WAS_SELECTED_TWICE_ONE_SIDE).into());
                }
            }
            self.confirm_diff(self.worktree, Some(baseline), current, shown)?;
            if matches!(shown.file.kind, ChangeKind::Conflicted(_)) {
                return Err(tr!(COMMON_RESOLVE_FILE_CONFLICTS_FIRST).into());
            }
        }
        let remaining = scratch.join("remaining-index");
        if baseline.exists() {
            copy_index_file(baseline, &remaining)?;
        } else {
            self.read_tree(&remaining, None)?;
        }
        let mut remaining_entries = original.clone();
        let mut staged_files = BTreeSet::new();
        let mut staged_hunks = Vec::new();
        let mut unstaged = Vec::new();
        for selection in selections {
            if selection.diff().side == DiffSide::Unstaged {
                unstaged.push(selection);
                continue;
            }
            match selection {
                CommitSelection::File(diff) => staged_files.extend(diff.file.operation_paths()),
                CommitSelection::Hunks { diff, hunk_ids } => staged_hunks.push((diff, hunk_ids)),
            }
        }
        self.set_paths(&commit_index, &original, &staged_files)?;
        for (diff, hunk_ids) in staged_hunks {
            self.apply_hunks(&commit_index, diff, hunk_ids, false)?;
        }
        // Moving a file out of the way can make room for a selected directory entry.
        unstaged
            .sort_by_key(|selection| !matches!(selection.diff().file.kind, ChangeKind::Deleted));
        for selection in unstaged {
            let shown = selection.diff();
            match selection {
                CommitSelection::File(diff) => self.stage_file(&remaining, &diff.file)?,
                CommitSelection::Hunks { diff, hunk_ids } => {
                    self.apply_hunks(&remaining, diff, hunk_ids, false)?
                }
            }
            let after = self.entries(Some(&remaining))?;
            check_changed_paths(&remaining_entries, &after, shown.file.operation_paths())?;
            if after == remaining_entries {
                return Err(
                    tr!(COMMIT_CHECK_SELECTED_WORKING_TREE_CHANGES_DID_NOT_CHANGE_INDEX).into(),
                );
            }
            self.apply_unstaged_selection(&commit_index, &shown.file, &remaining_entries, &after)?;
            remaining_entries = after;
        }
        // Selected worktree files can be saved by an editor while the plan is being built.
        for selection in selections
            .iter()
            .filter(|selection| selection.diff().side == DiffSide::Unstaged)
        {
            self.confirm_diff(self.worktree, Some(baseline), current, selection.diff())?;
        }
        Ok(CommitPlan {
            tree: self.write_tree(&commit_index)?,
            commit_index,
            remaining,
            original,
            remaining_entries,
        })
    }

    fn apply_unstaged_selection(
        &self,
        commit_index: &Path,
        file: &FileChange,
        previous: &Entries,
        after: &Entries,
    ) -> Result<(), String> {
        let paths: BTreeSet<_> = file.operation_paths().collect();
        let selected = self.entries(Some(commit_index))?;
        if paths.iter().all(|path| {
            let prior = previous
                .get(*path)
                .filter(|entries| !entries.iter().any(|entry| entry.intent_to_add));
            selected.get(*path) == prior
        }) {
            return self.set_paths(commit_index, after, &paths);
        }

        let overlap = || {
            tr_format!(
                CommitCheckCannotSafelySeparateSelectedWorkingTreeChanges,
                path = file.path.display()
            )
        };
        if paths.len() != 1 || !matches!(file.kind, ChangeKind::Modified) {
            return Err(overlap());
        }
        let path = &file.path;
        let base = single_entry(previous, path).ok_or_else(overlap)?;
        let ours = single_entry(&selected, path).ok_or_else(overlap)?;
        let theirs = single_entry(after, path).ok_or_else(overlap)?;
        if !matches!(base.mode.as_str(), "100644" | "100755")
            || base.mode != ours.mode
            || base.mode != theirs.mode
        {
            return Err(overlap());
        }
        let combined = self
            .merge_blobs(&ours.oid, &base.oid, &theirs.oid)?
            .ok_or_else(overlap)?;
        let combined_oid = self.hash_blob(&combined)?;
        // Reapply the unselected staged edits in the opposite direction. A clean
        // merge alone can silently coalesce equal overlapping changes.
        let restored = self
            .merge_blobs(&combined_oid, &ours.oid, &base.oid)?
            .ok_or_else(overlap)?;
        if combined_oid == ours.oid || self.hash_blob(&restored)? != theirs.oid {
            return Err(overlap());
        }
        let result = Entries::from([(
            file.path.clone(),
            vec![Entry {
                mode: base.mode.clone(),
                oid: combined_oid,
                stage: 0,
                intent_to_add: false,
            }],
        )]);
        self.set_paths(commit_index, &result, &paths)
    }

    fn read_tree(&self, index: &Path, tree: Option<&str>) -> Result<(), String> {
        checked(
            self.command(Some(index))
                .args(["read-tree", tree.unwrap_or("--empty")]),
            tr!(COMMIT_CHECK_FAILED_INITIALIZE_COMMIT_INDEX),
        )?;
        Ok(())
    }

    fn write_tree(&self, index: &Path) -> Result<String, String> {
        let output = checked(
            self.command(Some(index)).arg("write-tree"),
            tr!(COMMIT_CHECK_FAILED_READ_COMMIT_TREE),
        )?;
        object_id(line(&output)?)
    }

    fn hash_blob(&self, contents: &[u8]) -> Result<String, String> {
        let output = checked_input(
            self.command(None).args(["hash-object", "-w", "--stdin"]),
            contents,
            tr!(COMMIT_CHECK_FAILED_WRITE_SELECTED_GIT_CONTENT),
        )?;
        object_id(line(&output)?)
    }

    fn merge_blobs(&self, ours: &str, base: &str, theirs: &str) -> Result<Option<Vec<u8>>, String> {
        // Git 2.43 already uses Myers but does not accept merge-file's
        // --diff-algorithm option. Keep the same algorithm without a probe.
        let output = run(crate::git::merge_file_command(&self.worktree.root).args([
            "--stdout",
            "--object-id",
            ours,
            base,
            theirs,
        ]))?;
        match output.status.code() {
            Some(0) => Ok(Some(output.stdout)),
            Some(1..=127) => Ok(None),
            // Binary/non-text cases use an ordinary merge-file failure.
            _ if output
                .stderr
                .windows(b"Cannot merge binary".len())
                .any(|b| b == b"Cannot merge binary") =>
            {
                Ok(None)
            }
            _ => Err(command_error(
                tr!(COMMIT_CHECK_FAILED_COMBINE_SELECTED_CHANGES_SAME_FILE),
                &output,
            )),
        }
    }

    fn describe_commit(
        &self,
        head: &ChangesHead,
        tree: &str,
    ) -> Result<(Vec<FileChange>, String), String> {
        let empty;
        let base = if let Some(oid) = &head.oid {
            oid
        } else {
            let output = checked_input(
                self.command(None)
                    .args(["hash-object", "-w", "-t", "tree", "--stdin"]),
                b"",
                tr!(COMMIT_CHECK_FAILED_READ_BASE_TREE_INITIAL_COMMIT),
            )?;
            empty = object_id(line(&output)?)?;
            &empty
        };
        let output = checked(
            self.command(None).args([
                "diff",
                "--no-ext-diff",
                "--find-renames",
                "--ignore-submodules=none",
                "--name-status",
                "-z",
                base,
                tree,
                "--",
            ]),
            tr!(COMMIT_CHECK_FAILED_LIST_FILES_COMMIT_PREVIEW),
        )?;
        let files = commit_files(&output)?;
        if files.is_empty() {
            return Err(tr!(COMMIT_CHECK_NO_CHANGES_COMMIT).into());
        }
        let mut command = self.command(None);
        patch::diff_args(&mut command);
        let text = patch::read_preview(command.args(["--find-renames", base, tree, "--"]), false)?
            .text()
            .to_string();
        Ok((files, text))
    }

    fn guarded_commit_command(
        &self,
        scratch: &Path,
        head: &ChangesHead,
        plan: &CommitPlan,
        amend: bool,
        second_parent: Option<&str>,
    ) -> Result<(Command, CommitGuard), String> {
        // Let this worktree's Git resolve relative paths, linked worktrees,
        // conditional configuration and platform-specific paths in one call.
        let root = &self.worktree.root;
        // Do not ask Git to canonicalize a configured ".git/hooks" here.
        // In a linked worktree .git can be a file, not a directory.
        let resolved = checked(
            self.command(None)
                .args(["rev-parse", "--git-path", "hooks"]),
            tr!(COMMIT_CHECK_FAILED_READ_GIT_HOOKS_PATH),
        )?;
        let original_hooks = root.join(crate::platform::resolve_git_output_path(
            root,
            &os_bytes(line(&resolved)?)?,
        ));
        let parents = if let Some(other) = second_parent {
            let first = head.oid.as_deref().ok_or(STALE_CHECKOUT.get())?;
            std::ffi::OsString::from(format!("{first} {other}"))
        } else if amend {
            // An amend replaces HEAD and retains its parents, including zero
            // parents for a root commit and every parent of a merge.
            let oid = head.oid.as_deref().ok_or(STALE_CHECKOUT.get())?;
            let output = checked(
                self.command(None).args([
                    "show",
                    "-s",
                    "--no-show-signature",
                    "--format=%P",
                    oid,
                    "--",
                ]),
                tr!(COMMIT_CHECK_FAILED_VERIFY_ORIGINAL_COMMIT_PARENTS),
            )?;
            os_bytes(line(&output)?)?
        } else {
            head.oid.as_deref().unwrap_or_default().into()
        };
        let hooks = scratch.join("hooks");
        fs::create_dir(&hooks).map_err(io_error)?;
        let guard = CommitGuard {
            prepared: scratch.join("prepared-oid"),
            committed: scratch.join("committed-oid"),
            hook_failure: scratch.join("failed-hook"),
        };
        let transaction = scratch.join("ref-transaction");
        let primary_ref = head.branch_ref.clone().unwrap_or_else(|| "HEAD".into());
        let expected_old = head
            .oid
            .clone()
            .unwrap_or_else(|| "0".repeat(plan.tree.len()));
        let mut written_hooks = Vec::new();
        let native_windows = cfg!(windows) && !crate::wsl::is_wsl_path(root);
        // Use only fixed Git event names, never a directory entry in shell
        // source. hooksPath may point at a large directory or a network share.
        for name in [
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "post-rewrite",
            "post-index-change",
            "pre-auto-gc",
        ] {
            if let Some(suffix) = hook_suffix(&original_hooks.join(name), native_windows)? {
                let path = hooks.join(name);
                let script = format!("#!/bin/sh\nname={name}\nsuffix={suffix}\n{FORWARD_HOOK}");
                write_hook(&path, &script)?;
                written_hooks.push(path);
            }
        }
        let ref_hook_path = hooks.join("reference-transaction");
        write_hook(&ref_hook_path, REFERENCE_HOOK)?;
        written_hooks.push(ref_hook_path);
        // 在 Windows 上向 WSL2 写入的脚本默认不含 POSIX +x 位，需一次性赋权以便 Linux Git 执行。
        crate::wsl::chmod_executable_if_wsl(&written_hooks)?;
        let mut command = self.command(None);
        let mut config = std::ffi::OsString::from("core.hooksPath=");
        config.push(crate::platform::git_path_for(root, &hooks));
        command
            .args(["-c"])
            .arg(config)
            .env(
                "GIT_INDEX_FILE",
                crate::platform::git_path_for(root, &plan.commit_index),
            )
            .env(
                "GITHALO_HOOK_FAILURE",
                crate::platform::git_path_for(root, &guard.hook_failure),
            )
            .env(
                "GITHALO_ORIGINAL_HOOKS",
                crate::platform::git_path_for(root, &original_hooks),
            )
            .env(
                "GITHALO_COMMIT_REJECT",
                tr!(COMMIT_CHECK_WORKTREE_PARENT_COMMITS_OR_INDEX_CHANGED_REFRESH),
            )
            .env("GITHALO_COMMIT_REF", &primary_ref)
            .env(
                "GITHALO_COMMIT_BRANCH",
                head.branch_ref.as_deref().unwrap_or_default(),
            )
            .env("GITHALO_COMMIT_OLD", expected_old)
            .env("GITHALO_COMMIT_PARENT", parents)
            .env("GITHALO_COMMIT_TREE", &plan.tree)
            .env(
                "GITHALO_POST_INDEX",
                crate::platform::git_path_for(root, &plan.remaining),
            )
            .env(
                "GITHALO_COMMIT_PREPARED",
                crate::platform::git_path_for(root, &guard.prepared),
            )
            .env(
                "GITHALO_COMMIT_RECEIPT",
                crate::platform::git_path_for(root, &guard.committed),
            )
            .env(
                "GITHALO_REF_TRANSACTION",
                crate::platform::git_path_for(root, &transaction),
            );
        Ok((command, guard))
    }

    fn committed_oid(
        &self,
        guard: &CommitGuard,
        previous: &ChangesHead,
    ) -> Result<Option<String>, String> {
        match fs::read(&guard.committed) {
            Ok(receipt) => return object_id(line(&receipt)?).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
        match fs::read(&guard.prepared) {
            Ok(prepared) => {
                let oid = object_id(line(&prepared)?)?;
                let current = self.head()?;
                if current.branch_ref == previous.branch_ref
                    && current.oid.as_deref() == Some(oid.as_str())
                {
                    Ok(Some(oid))
                } else if current == *previous {
                    Ok(None)
                } else {
                    Err(tr_format!(
                        CommitCheckExternalReferenceChangeWasDetectedAfterGit,
                        oid
                    ))
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(io_error(error)),
        }
    }
}

fn commit_files(bytes: &[u8]) -> Result<Vec<FileChange>, String> {
    let mut records = nul_records(bytes)?;
    let mut files = Vec::new();
    while let Some(code) = records.next() {
        let first = path_bytes(
            records
                .next()
                .ok_or(tr!(COMMIT_CHECK_MISSING_FILE_PATH_COMMIT_PREVIEW))?,
        )?;
        let mut previous_path = None;
        let mut path = first;
        let kind = match code.first() {
            Some(b'A') => ChangeKind::Added,
            Some(b'D') => ChangeKind::Deleted,
            Some(b'M') => ChangeKind::Modified,
            Some(b'T') => ChangeKind::TypeChanged,
            Some(b'R' | b'C') => {
                previous_path = Some(path);
                path = path_bytes(
                    records
                        .next()
                        .ok_or(tr!(COMMIT_CHECK_MISSING_RENAME_DESTINATION_COMMIT_PREVIEW))?,
                )?;
                if code.starts_with(b"R") {
                    ChangeKind::Renamed
                } else {
                    ChangeKind::Copied
                }
            }
            _ => {
                return Err(tr!(COMMIT_CHECK_UNKNOWN_FILE_STATUS_COMMIT_PREVIEW).into());
            }
        };
        files.push(FileChange {
            path,
            previous_path,
            kind,
        });
    }
    Ok(files)
}

fn hook_suffix(path: &Path, native_windows: bool) -> Result<Option<&'static str>, String> {
    if executable_hook(path)? {
        return Ok(Some(""));
    }
    // Git for Windows also looks for the native executable when the bare
    // hook name is absent. This does not apply to Linux Git inside WSL.
    if native_windows && executable_hook(&path.with_extension("exe"))? {
        return Ok(Some(".exe"));
    }
    Ok(None)
}

fn executable_hook(path: &Path) -> Result<bool, String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(io_error(error)),
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Ok(false);
        }
    }
    Ok(metadata.is_file())
}

fn write_hook(path: &Path, script: &str) -> Result<(), String> {
    fs::write(path, script).map_err(io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
    }
    Ok(())
}

// Don't infer a hook's name from shell $0 or silently succeed on a failed
// executable check. Once installed, a missing or broken check must fail.
const FORWARD_HOOK: &str = r#"original="$GITHALO_ORIGINAL_HOOKS/$name$suffix"
unset GIT_CONFIG_PARAMETERS
case "$name" in
    pre-commit|prepare-commit-msg|commit-msg)
        "$original" "$@" || {
            status=$?
            printf '%s\n' "$name" > "$GITHALO_HOOK_FAILURE"
            exit "$status"
        }
        exit 0 ;;
    post-commit|post-rewrite)
        export GIT_INDEX_FILE="$GITHALO_POST_INDEX" ;;
esac
exec "$original" "$@"
"#;

// The prepared transaction is the last point at which Git can reject a commit
// before changing any ref. Verify the exact tree, parent and checkout there.
const REFERENCE_HOOK: &str = r#"#!/bin/sh
set -e
phase=$1
original="$GITHALO_ORIGINAL_HOOKS/reference-transaction"
if [ -f "$GITHALO_COMMIT_RECEIPT" ]; then
    if [ -x "$original" ]; then
        unset GIT_CONFIG_PARAMETERS
        exec "$original" "$@"
    fi
    exit 0
fi
cat > "$GITHALO_REF_TRANSACTION"
reject() {
    printf '%s\n' "$GITHALO_COMMIT_REJECT" >&2
    exit 1
}
matched=
while IFS=' ' read -r old new ref; do
    case "$ref" in
        HEAD|refs/heads/*)
            if [ "$phase" = prepared ]; then
                [ "$ref" = "$GITHALO_COMMIT_REF" ] || [ "$ref" = HEAD ] || reject
                [ "$old" = "$GITHALO_COMMIT_OLD" ] || reject
                branch=$(git symbolic-ref --quiet HEAD) || {
                    status=$?
                    [ "$status" = 1 ] || reject
                    branch=
                }
                [ "$branch" = "$GITHALO_COMMIT_BRANCH" ] || reject
                [ "$(git rev-parse --verify "$new^{tree}")" = "$GITHALO_COMMIT_TREE" ] || reject
                [ "$(git --no-pager show -s --no-show-signature --format=%P "$new")" = "$GITHALO_COMMIT_PARENT" ] || reject
            fi
            if [ "$ref" = "$GITHALO_COMMIT_REF" ]; then
                matched=$new
            fi
            ;;
    esac
done < "$GITHALO_REF_TRANSACTION"
if [ "$phase" = committed ] && [ -n "$matched" ]; then
    printf '%s\n' "$matched" > "$GITHALO_COMMIT_RECEIPT"
fi
if [ -x "$original" ]; then
    (unset GIT_CONFIG_PARAMETERS; exec "$original" "$@") < "$GITHALO_REF_TRANSACTION"
fi
if [ "$phase" = prepared ] && [ -n "$matched" ]; then
    printf '%s\n' "$matched" > "$GITHALO_COMMIT_PREPARED"
fi
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_native_windows_considers_exe_after_the_plain_hook_name() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("pre-commit");
        assert_eq!(hook_suffix(&plain, true).unwrap(), None);
        write_hook(&plain.with_extension("exe"), "").unwrap();
        assert_eq!(hook_suffix(&plain, false).unwrap(), None);
        assert_eq!(hook_suffix(&plain, true).unwrap(), Some(".exe"));
        write_hook(&plain, "").unwrap();
        assert_eq!(hook_suffix(&plain, true).unwrap(), Some(""));
    }
}
