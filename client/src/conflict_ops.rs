//! Three-way conflict inspection & resolution, working-tree file rollback, and commit amend.

use crate::i18n::LocalizedText;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
};

use crate::{
    git::{
        self, WorktreeIdentity, checked, failure, is_oid, line_content, object_id, os_string, run,
        worktree_identity,
    },
    staging::{ChangeKind, ChangesHead, DiffSide, FileChange},
    worktree::WorktreeTarget,
};

const MAX_PREVIEW_BYTES: usize = 256 * 1024;
const STALE_WORKTREE: LocalizedText = msg::CONFLICT_WORKTREE_CURRENT_BRANCH_OR_HEAD_CHANGED_REFRESH;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConflictSide {
    pub oid: String,
    pub content: String,
    pub binary: bool,
    pub truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThreeWayConflict {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    pub path: PathBuf,
    pub operation_label: String,
    pub yours_label: String,
    pub theirs_label: String,
    pub base: Option<ConflictSide>,
    pub yours: Option<ConflictSide>,
    pub theirs: Option<ConflictSide>,
    pub working_copy: Option<String>,
    complete_working_text: bool,
}

impl ThreeWayConflict {
    /// An editable seed must represent the working file completely and round-trip as UTF-8.
    pub fn editable_working_copy(&self) -> Option<&str> {
        let sides_complete = [self.yours.as_ref(), self.theirs.as_ref()]
            .into_iter()
            .flatten()
            .all(|s| !s.binary && !s.truncated);
        (self.complete_working_text && sides_complete)
            .then_some(self.working_copy.as_deref())
            .flatten()
    }

    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConflictStrategy {
    AcceptYours,
    AcceptTheirs,
    KeepBothYoursFirst,
    KeepBothTheirsFirst,
    CustomContent(String),
}

/// Read Base (stage 1), Yours (stage 2), Theirs (stage 3), and current working-copy text for a conflicted path.
pub fn read_conflict(target: &WorktreeTarget, path: &Path) -> Result<ThreeWayConflict, String> {
    verify_relative_path(&target.root, path)?;
    let checkout = Checkout::read(target)?;
    let stages = checkout.conflict_stages(path)?;
    if stages.is_empty() {
        return Err(tr_format!(
            ConflictFileNotCurrentlyConflict,
            path = path.display()
        ));
    }
    let (operation_label, yours_label, theirs_label) = checkout.conflict_labels();
    let base = stages
        .iter()
        .find(|(s, _, _)| *s == 1)
        .map(|(_, mode, oid)| checkout.read_blob_preview(mode, oid))
        .transpose()?;
    let yours = stages
        .iter()
        .find(|(s, _, _)| *s == 2)
        .map(|(_, mode, oid)| checkout.read_blob_preview(mode, oid))
        .transpose()?;
    let theirs = stages
        .iter()
        .find(|(s, _, _)| *s == 3)
        .map(|(_, mode, oid)| checkout.read_blob_preview(mode, oid))
        .transpose()?;
    let (working_copy, complete_working_text) =
        match read_file_bounded(&target.root.join(path), MAX_PREVIEW_BYTES) {
            Ok((bytes, truncated)) => {
                let text = std::str::from_utf8(&bytes).ok();
                let safe = !truncated && text.is_some() && !bytes.contains(&0);
                let preview = if bytes[..bytes.len().min(8192)].contains(&0) {
                    tr!(CONFLICT_BINARY_FILE).to_owned()
                } else {
                    let mut preview = String::from_utf8_lossy(&bytes).into_owned();
                    if truncated {
                        preview.push_str(tr!(CONFLICT_TRUNCATED_PREVIEW));
                    }
                    preview
                };
                (Some(preview), safe)
            }
            Err(_) => (None, false),
        };
    Ok(ThreeWayConflict {
        worktree: target.clone(),
        identity: checkout.identity,
        path: path.to_path_buf(),
        operation_label,
        yours_label,
        theirs_label,
        base,
        yours,
        theirs,
        working_copy,
        complete_working_text,
    })
}

/// Resolve a conflicted path according to `strategy` and stage the resolution in the Git index.
pub fn resolve_conflict(
    conflict: &ThreeWayConflict,
    strategy: &ConflictStrategy,
) -> Result<(), String> {
    verify_relative_path(&conflict.worktree.root, &conflict.path)?;
    let checkout = Checkout::read(&conflict.worktree)?;
    if checkout.identity != conflict.identity {
        return Err(STALE_WORKTREE.get().into());
    }
    let stages = checkout.conflict_stages(&conflict.path)?;
    if stages.is_empty() {
        return Err(tr!(CONFLICT_WAS_RESOLVED_OR_FILE_CHANGED_REFRESH_CONTINUE).into());
    }
    let base_entry = stages
        .iter()
        .find(|(s, _, _)| *s == 1)
        .map(|(_, m, o)| (m.as_str(), o.as_str()));
    let yours_entry = stages
        .iter()
        .find(|(s, _, _)| *s == 2)
        .map(|(_, m, o)| (m.as_str(), o.as_str()));
    let theirs_entry = stages
        .iter()
        .find(|(s, _, _)| *s == 3)
        .map(|(_, m, o)| (m.as_str(), o.as_str()));
    let full = conflict.worktree.root.join(&conflict.path);

    match strategy {
        ConflictStrategy::AcceptYours => {
            if let Some((mode, oid)) = yours_entry {
                checkout.resolve_single_side(&conflict.path, "--ours", mode, oid)?;
            } else {
                checked(
                    checkout
                        .write_command()
                        .args(["rm", "--force", "--quiet", "--"])
                        .arg(&conflict.path),
                    tr!(CONFLICT_FAILED_DELETE_CONFLICTED_FILE_MATCH_LOCAL_VERSION),
                )?;
            }
        }
        ConflictStrategy::AcceptTheirs => {
            if let Some((mode, oid)) = theirs_entry {
                checkout.resolve_single_side(&conflict.path, "--theirs", mode, oid)?;
            } else {
                checked(
                    checkout
                        .write_command()
                        .args(["rm", "--force", "--quiet", "--"])
                        .arg(&conflict.path),
                    tr!(CONFLICT_FAILED_DELETE_CONFLICTED_FILE_MATCH_INCOMING_VERSION),
                )?;
            }
        }
        ConflictStrategy::KeepBothYoursFirst | ConflictStrategy::KeepBothTheirsFirst => {
            let (Some((y_mode, y_oid)), Some((t_mode, t_oid))) = (yours_entry, theirs_entry) else {
                return Err(tr!(CONFLICT_ONE_SIDE_MODIFY_DELETE_CONFLICT_MISSING_CHOOSE).into());
            };
            if y_mode == "160000" || t_mode == "160000" || y_mode == "120000" || t_mode == "120000"
            {
                return Err(tr!(CONFLICT_CANNOT_MERGE_BOTH_SIDES_SUBMODULE_OR_SYMBOLIC).into());
            }
            let y_bytes = checkout.read_blob_raw(y_oid)?;
            let t_bytes = checkout.read_blob_raw(t_oid)?;
            if y_bytes[..y_bytes.len().min(8192)].contains(&0)
                || t_bytes[..t_bytes.len().min(8192)].contains(&0)
            {
                return Err(tr!(CONFLICT_CANNOT_MERGE_BOTH_SIDES_BINARY_FILE_CHOOSE).into());
            }
            let yours_first = matches!(strategy, ConflictStrategy::KeepBothYoursFirst);
            let combined = if let Some((b_mode, b_oid)) = base_entry
                && b_mode != "160000"
                && b_mode != "120000"
            {
                let b_bytes = checkout.read_blob_raw(b_oid)?;
                if b_bytes[..b_bytes.len().min(8192)].contains(&0) {
                    concat_both_bytes(&y_bytes, &t_bytes, yours_first)
                } else {
                    checkout.merge_both_hunks(&b_bytes, &y_bytes, &t_bytes, yours_first)?
                }
            } else {
                concat_both_bytes(&y_bytes, &t_bytes, yours_first)
            };
            write_file_bytes(&full, &combined)?;
            #[cfg(unix)]
            if y_mode == "100755" || t_mode == "100755" {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = fs::metadata(&full) {
                    let mut perms = meta.permissions();
                    perms.set_mode(perms.mode() | 0o111);
                    let _ = fs::set_permissions(&full, perms);
                }
            }
            checked(
                checkout
                    .write_command()
                    .args(["add", "--"])
                    .arg(&conflict.path),
                tr!(CONFLICT_FAILED_STAGE_MERGED_FILE),
            )?;
        }
        ConflictStrategy::CustomContent(content) => {
            if conflict.editable_working_copy().is_none() {
                return Err(tr!(CONFLICT_PREVIEW_CANNOT_BE_SAVED_COMPLETE_MERGE_ACCEPT).into());
            }
            if unresolved_blocks(content) > 0 || has_conflict_markers_bytes(content.as_bytes()) {
                return Err(
                    tr!(CONFLICT_EDITED_CONTENT_STILL_CONTAINS_CONFLICT_MARKERS_REMOVE).into(),
                );
            }
            write_file_bytes(&full, content.as_bytes())?;
            checked(
                checkout
                    .write_command()
                    .args(["add", "--"])
                    .arg(&conflict.path),
                tr!(CONFLICT_FAILED_STAGE_MANUALLY_RESOLVED_FILE),
            )?;
        }
    }

    if !checkout.conflict_stages(&conflict.path)?.is_empty() {
        return Err(tr_format!(
            ConflictFileStillUnmergedRefreshCheck,
            path = conflict.path.display()
        ));
    }
    Ok(())
}

/// Discard local uncommitted changes for a single file on the selected side (`Staged` or `Unstaged`).
pub fn rollback_file(
    target: &WorktreeTarget,
    expected_head: &ChangesHead,
    side: DiffSide,
    file: &FileChange,
) -> Result<(), String> {
    verify_relative_path(&target.root, &file.path)?;
    if let Some(prev) = &file.previous_path {
        verify_relative_path(&target.root, prev)?;
    }
    if matches!(file.kind, ChangeKind::Conflicted(_)) {
        return Err(tr!(CONFLICT_CANNOT_ROLL_BACK_CONFLICTED_FILES_RESOLVE_THEM).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.verify_head(expected_head)?;

    match (side, &file.kind) {
        (DiffSide::Unstaged, ChangeKind::Untracked) => {
            remove_untracked_path(&target.root, &file.path)
        }
        (DiffSide::Unstaged, _) => {
            let output = run(checkout
                .write_command()
                .args(["restore", "--worktree", "--"])
                .arg(&file.path))?;
            if !output.status.success() {
                return Err(operation_failure(
                    tr!(CONFLICT_FAILED_ROLL_BACK_WORKING_TREE_CHANGES),
                    &output,
                ));
            }
            Ok(())
        }
        (DiffSide::Staged, _) => {
            let head_oid = expected_head.oid.as_deref();
            let mut paths_in_head = Vec::new();
            let mut paths_new = Vec::new();
            let mut candidate_paths = vec![file.path.as_path()];
            if let Some(prev) = file.previous_path.as_deref()
                && matches!(file.kind, ChangeKind::Renamed)
            {
                candidate_paths.push(prev);
            }
            for p in candidate_paths {
                if let Some(oid) = head_oid
                    && checkout.path_exists_in_tree(oid, p)?
                {
                    paths_in_head.push(p);
                } else {
                    paths_new.push(p);
                }
            }
            if !paths_new.is_empty() {
                let output = run(checkout
                    .write_command()
                    .args(["rm", "--force", "--quiet", "--"])
                    .args(&paths_new))?;
                if !output.status.success() {
                    return Err(operation_failure(
                        tr!(CONFLICT_FAILED_UNSTAGE_NEW_FILE),
                        &output,
                    ));
                }
            }
            if !paths_in_head.is_empty()
                && let Some(oid) = head_oid
            {
                let output = run(checkout
                    .write_command()
                    .args(["restore", "--staged", "--worktree"])
                    .arg(format!("--source={oid}"))
                    .arg("--")
                    .args(&paths_in_head))?;
                if !output.status.success() {
                    return Err(operation_failure(
                        tr!(CONFLICT_FAILED_RESTORE_STAGED_FILE_HEAD),
                        &output,
                    ));
                }
            }
            Ok(())
        }
    }
}

/// Batch rollback multiple uncommitted files in minimal Git subprocesses.
///
/// - Staged new files (not in `HEAD`) are removed from index & working tree via `git rm --force`.
/// - Staged tracked files (in `HEAD`) are restored in both index & working tree to `HEAD`.
/// - Unstaged tracked files are restored in working tree from index.
/// - Untracked paths are removed safely from disk (refusing nested `.git` directories).
pub fn rollback_files(
    target: &WorktreeTarget,
    expected_head: &ChangesHead,
    items: &[(DiffSide, FileChange)],
) -> Result<usize, String> {
    if items.is_empty() {
        return Ok(0);
    }
    for (_, file) in items {
        verify_relative_path(&target.root, &file.path)?;
        if let Some(prev) = &file.previous_path {
            verify_relative_path(&target.root, prev)?;
        }
        if matches!(file.kind, ChangeKind::Conflicted(_)) {
            return Err(tr_format!(
                ConflictCannotRollBackConflictedFileUseThree,
                path = file.path.display()
            ));
        }
    }

    let checkout = Checkout::read(target)?;
    checkout.verify_head(expected_head)?;

    let mut staged_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut unstaged_tracked: BTreeSet<PathBuf> = BTreeSet::new();
    let mut untracked_paths: BTreeSet<PathBuf> = BTreeSet::new();
    let mut count = 0usize;
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();

    for (side, file) in items {
        if seen_files.insert(file.path.clone()) {
            count += 1;
        }
        match (side, &file.kind) {
            (DiffSide::Staged, _) => {
                staged_paths.insert(file.path.clone());
                if let Some(prev) = &file.previous_path
                    && matches!(file.kind, ChangeKind::Renamed)
                {
                    staged_paths.insert(prev.clone());
                }
            }
            (DiffSide::Unstaged, ChangeKind::Untracked) => {
                untracked_paths.insert(file.path.clone());
            }
            (DiffSide::Unstaged, _) => {
                unstaged_tracked.insert(file.path.clone());
            }
        }
    }

    // Paths already rolled back to HEAD via `Staged` do not need a redundant worktree restore.
    unstaged_tracked.retain(|p| !staged_paths.contains(p));
    untracked_paths.retain(|p| !staged_paths.contains(p));

    if !staged_paths.is_empty() {
        let head_oid = expected_head.oid.as_deref();
        let existing_in_head: BTreeSet<PathBuf> = if let Some(oid) = head_oid {
            let output = run(checkout
                .command()
                .args(["ls-tree", "-r", "--name-only", "-z", oid, "--"])
                .args(&staged_paths))?;
            if !output.status.success() {
                return Err(operation_failure(
                    tr!(CONFLICT_FAILED_LIST_FILES_HEAD),
                    &output,
                ));
            }
            let mut set = BTreeSet::new();
            for raw in output.stdout.split(|&b| b == 0).filter(|s| !s.is_empty()) {
                set.insert(PathBuf::from(os_string(raw)?));
            }
            set
        } else {
            BTreeSet::new()
        };

        let mut paths_in_head = Vec::new();
        let mut paths_new = Vec::new();
        for p in &staged_paths {
            if existing_in_head.contains(p) {
                paths_in_head.push(p.as_path());
            } else {
                paths_new.push(p.as_path());
            }
        }

        if !paths_new.is_empty() {
            let output = run(checkout
                .write_command()
                .args(["rm", "--force", "--quiet", "--"])
                .args(&paths_new))?;
            if !output.status.success() {
                return Err(operation_failure(
                    tr!(CONFLICT_FAILED_UNSTAGE_NEW_FILE),
                    &output,
                ));
            }
        }
        if !paths_in_head.is_empty()
            && let Some(oid) = head_oid
        {
            let output = run(checkout
                .write_command()
                .args(["restore", "--staged", "--worktree"])
                .arg(format!("--source={oid}"))
                .arg("--")
                .args(&paths_in_head))?;
            if !output.status.success() {
                return Err(operation_failure(
                    tr!(CONFLICT_FAILED_RESTORE_STAGED_FILE_HEAD),
                    &output,
                ));
            }
        }
    }

    if !unstaged_tracked.is_empty() {
        let output = run(checkout
            .write_command()
            .args(["restore", "--worktree", "--"])
            .args(&unstaged_tracked))?;
        if !output.status.success() {
            return Err(operation_failure(
                tr!(CONFLICT_FAILED_ROLL_BACK_WORKING_TREE_CHANGES),
                &output,
            ));
        }
    }

    for path in &untracked_paths {
        remove_untracked_path(&target.root, path)?;
    }

    Ok(count)
}

fn remove_untracked_path(root: &Path, path: &Path) -> Result<(), String> {
    verify_relative_path(root, path)?;
    let full = root.join(path);
    let meta = fs::symlink_metadata(&full)
        .map_err(|e| tr_format!(ConflictFailedAccessUntrackedPath, path = path.display(), e))?;
    if meta.file_type().is_symlink() {
        fs::remove_file(&full)
            .map_err(|e| tr_format!(ConflictFailedDeleteSymbolicLink, path = path.display(), e))?;
    } else if meta.is_dir() {
        if contains_nested_git(&full) {
            return Err(
                tr!(CONFLICT_UNTRACKED_FOLDER_CONTAINS_NESTED_GIT_REPOSITORY_AUTOMATIC).into(),
            );
        }
        fs::remove_dir_all(&full).map_err(|e| {
            tr_format!(
                ConflictFailedDeleteUntrackedFolder,
                path = path.display(),
                e
            )
        })?;
    } else {
        fs::remove_file(&full)
            .map_err(|e| tr_format!(ConflictFailedDeleteUntrackedFile, path = path.display(), e))?;
    }
    Ok(())
}

fn contains_nested_git(root: &Path) -> bool {
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth > 64 || visited > 50_000 {
            return true;
        }
        if fs::symlink_metadata(dir.join(".git")).is_ok() {
            return true;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 50_000 {
                return true;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            if entry.file_name() == ".git" {
                return true;
            }
            stack.push((entry.path(), depth + 1));
        }
    }
    false
}

/// Read the full raw commit message of `HEAD` (used to prefill Amend).
pub fn read_head_message(target: &WorktreeTarget) -> Result<String, String> {
    let checkout = Checkout::read(target)?;
    let head = checkout.head()?;
    let oid = head
        .oid
        .ok_or(tr!(CONFLICT_CURRENT_BRANCH_HAS_NO_COMMIT_AMEND))?;
    let data = checked(
        checkout.command().args([
            "log",
            "-1",
            "--no-show-signature",
            "--format=%B",
            &oid,
            "--",
        ]),
        tr!(CONFLICT_FAILED_READ_LAST_COMMIT_MESSAGE),
    )?;
    Ok(String::from_utf8_lossy(&data).trim_end().to_owned())
}

/// Amend `HEAD` with currently staged changes and `message`.
pub fn amend_commit(
    target: &WorktreeTarget,
    expected_head_oid: &str,
    message: &str,
) -> Result<String, String> {
    if !is_oid(expected_head_oid.as_bytes()) {
        return Err(tr!(INVALID_COMMIT_ID).into());
    }
    if message.trim().is_empty() || message.contains('\0') {
        return Err(tr!(COMMON_ENTER_VALID_COMMIT_MESSAGE).into());
    }
    let checkout = Checkout::read(target)?;
    checkout.ensure_idle()?;
    let conflicts = checkout.unmerged_paths()?;
    if !conflicts.is_empty() {
        return Err(tr!(CONFLICT_RESOLVE_CONFLICTS_INDEX_BEFORE_AMENDING).into());
    }
    let head = checkout.head()?;
    if head.oid.as_deref() != Some(expected_head_oid) {
        return Err(STALE_WORKTREE.get().into());
    }

    let mut cmd = checkout.write_command();
    cmd.args(["commit", "--amend", "--file=-"]);
    let output = run_with_stdin(&mut cmd, message.as_bytes(), tr!(CONFLICT_AMEND_GIT_COMMIT))?;
    if !output.status.success() {
        return Err(operation_failure(
            tr!(CONFLICT_FAILED_AMEND_COMMIT),
            &output,
        ));
    }
    let new_head = checkout.head()?;
    new_head
        .oid
        .ok_or_else(|| tr!(CONFLICT_FAILED_READ_HEAD_AFTER_AMENDING).into())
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
            return Err(STALE_WORKTREE.get().into());
        }
        Ok(())
    }

    fn pseudo_ref_exists(&self, name: &str) -> bool {
        if !self.identity.git_dir.join("reftable").exists()
            && matches!(
                fs::symlink_metadata(self.identity.git_dir.join(name)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
            )
        {
            return false;
        }
        let spec = format!("{name}^{{commit}}");
        run(self
            .command()
            .args(["rev-parse", "--verify", "--quiet", &spec]))
        .is_ok_and(|out| out.status.success())
    }

    fn ensure_idle(&self) -> Result<(), String> {
        for pseudo in ["CHERRY_PICK_HEAD", "MERGE_HEAD", "REVERT_HEAD"] {
            if self.pseudo_ref_exists(pseudo) {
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

    fn conflict_labels(&self) -> (String, String, String) {
        if self.identity.git_dir.join("rebase-merge").is_dir()
            || self.identity.git_dir.join("rebase-apply").is_dir()
        {
            (
                tr!(COMMON_REBASE_CONFLICT).into(),
                tr!(CONFLICT_ONTO_STAGE_2).into(),
                tr!(CONFLICT_REPLAYING_STAGE_3).into(),
            )
        } else if self.pseudo_ref_exists("MERGE_HEAD") {
            (
                tr!(COMMON_MERGE_CONFLICT).into(),
                tr!(CONFLICT_CURRENT_BRANCH_YOURS).into(),
                tr!(CONFLICT_INCOMING_BRANCH_THEIRS).into(),
            )
        } else if self.pseudo_ref_exists("CHERRY_PICK_HEAD") {
            (
                tr!(CONFLICT_CHERRY_PICK_CONFLICT).into(),
                tr!(CONFLICT_CURRENT_BRANCH_YOURS).into(),
                tr!(CONFLICT_SELECTED_COMMIT_THEIRS).into(),
            )
        } else if self.pseudo_ref_exists("REVERT_HEAD") {
            (
                tr!(CONFLICT_REVERT_CONFLICT).into(),
                tr!(CONFLICT_CURRENT_BRANCH_YOURS).into(),
                tr!(CONFLICT_REVERSED_CHANGES_THEIRS).into(),
            )
        } else {
            (
                tr!(CONFLICT_RESOLVE_CONFLICT).into(),
                tr!(CONFLICT_CURRENT_VERSION_YOURS).into(),
                tr!(CONFLICT_INCOMING_VERSION_THEIRS).into(),
            )
        }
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

    fn conflict_stages(&self, path: &Path) -> Result<Vec<(u8, String, String)>, String> {
        let output = checked(
            self.command()
                .args(["ls-files", "--unmerged", "-z", "--"])
                .arg(path),
            tr!(CONFLICT_FAILED_READ_CONFLICT_STAGES),
        )?;
        let mut stages = Vec::new();
        for row in output.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
            let (meta, entry_path) = git::split_at_byte(row, b'\t')
                .ok_or(tr!(CONFLICT_GIT_RETURNED_INVALID_INDEX_ENTRY))?;
            if Path::new(&os_string(entry_path)?) != path {
                continue;
            }
            let meta_str =
                std::str::from_utf8(meta).map_err(|_| tr!(CONFLICT_INVALID_INDEX_METADATA))?;
            let mut parts = meta_str.split_ascii_whitespace();
            let mode = parts.next().ok_or(tr!(CONFLICT_MISSING_FILE_MODE))?;
            let oid = parts.next().ok_or(tr!(CONFLICT_MISSING_OBJECT_ID))?;
            let stage: u8 = parts
                .next()
                .and_then(|s| s.parse().ok())
                .ok_or(tr!(CONFLICT_INVALID_INDEX_STAGE))?;
            if is_oid(oid.as_bytes()) {
                stages.push((stage, mode.to_owned(), oid.to_owned()));
            }
        }
        Ok(stages)
    }

    fn resolve_single_side(
        &self,
        path: &Path,
        side_flag: &str,
        mode: &str,
        oid: &str,
    ) -> Result<(), String> {
        let label = if side_flag == "--ours" {
            tr!(CONFLICT_LOCAL_VERSION)
        } else {
            tr!(CONFLICT_INCOMING_VERSION)
        };
        let checkout_out = run(self
            .write_command()
            .args(["checkout", side_flag, "--"])
            .arg(path))?;
        if checkout_out.status.success() {
            let add_out = run(self.write_command().args(["add", "--"]).arg(path))?;
            if add_out.status.success() && self.conflict_stages(path)?.is_empty() {
                return Ok(());
            }
        }
        if mode == "160000" {
            let mut entry = Vec::new();
            entry.extend_from_slice(format!("160000 {oid}\t").as_bytes());
            entry.extend_from_slice(path.as_os_str().as_encoded_bytes());
            entry.push(0);
            let mut cmd = self.write_command();
            cmd.args(["update-index", "-z", "--index-info"]);
            let out = run_with_stdin(
                &mut cmd,
                &entry,
                tr!(CONFLICT_UPDATE_SUBMODULE_CONFLICT_INDEX),
            )?;
            if !out.status.success() {
                return Err(operation_failure(
                    &tr_format!(ConflictFailedAcceptSubmodule, label),
                    &out,
                ));
            }
            return Ok(());
        }
        Err(operation_failure(
            &tr_format!(ConflictFailedAcceptStage, label),
            &checkout_out,
        ))
    }

    fn merge_both_hunks(
        &self,
        base: &[u8],
        yours: &[u8],
        theirs: &[u8],
        yours_first: bool,
    ) -> Result<Vec<u8>, String> {
        let root = &self.worktree.root;
        let tmp = if cfg!(windows) && crate::wsl::is_wsl_path(root) {
            tempfile::tempdir_in(&self.identity.git_dir)
        } else {
            tempfile::tempdir()
        }
        .map_err(|e| tr_format!(ConflictFailedCreateTemporaryMergeDirectory, e))?;
        let base_p = tmp.path().join("base");
        let yours_p = tmp.path().join("yours");
        let theirs_p = tmp.path().join("theirs");
        fs::write(&base_p, base).map_err(|e| tr_format!(ConflictFailedWriteMergeBaseFile, e))?;
        fs::write(&yours_p, yours).map_err(|e| tr_format!(ConflictFailedWriteLocalMergeFile, e))?;
        fs::write(&theirs_p, theirs)
            .map_err(|e| tr_format!(ConflictFailedWriteIncomingMergeFile, e))?;

        const OURS_MARK: &[u8] = b"<<<<<<< __GITHALO_CONFLICT_OURS__";
        const BASE_MARK: &[u8] = b"||||||| __GITHALO_CONFLICT_BASE__";
        const SEP_MARK: &[u8] = b"=======";
        const THEIRS_MARK: &[u8] = b">>>>>>> __GITHALO_CONFLICT_THEIRS__";

        let out = run(self
            .command()
            .args([
                "-c",
                "merge.conflictStyle=merge",
                "merge-file",
                "-p",
                "-L",
                "__GITHALO_CONFLICT_OURS__",
                "-L",
                "__GITHALO_CONFLICT_BASE__",
                "-L",
                "__GITHALO_CONFLICT_THEIRS__",
            ])
            .arg(crate::platform::git_path_for(root, &yours_p))
            .arg(crate::platform::git_path_for(root, &base_p))
            .arg(crate::platform::git_path_for(root, &theirs_p)))?;
        // `git merge-file` exits 0 on clean merge and 1..=127 on conflict count; >127 or negative is error.
        let code = out.status.code().unwrap_or(-1);
        if !(0..=127).contains(&code) {
            return Err(operation_failure(
                tr!(CONFLICT_FAILED_MERGE_THREE_WAY_CONFLICT_HUNKS),
                &out,
            ));
        }

        let mut merged = Vec::with_capacity(out.stdout.len());
        let mut ours_buf = Vec::new();
        let mut theirs_buf = Vec::new();
        #[derive(Clone, Copy)]
        enum State {
            Normal,
            InOurs,
            InBase,
            InTheirs,
        }
        let mut state = State::Normal;
        for raw_line in out.stdout.split_inclusive(|&b| b == b'\n') {
            let trimmed = raw_line
                .strip_suffix(b"\n")
                .unwrap_or(raw_line)
                .strip_suffix(b"\r")
                .unwrap_or(raw_line.strip_suffix(b"\n").unwrap_or(raw_line));
            match state {
                State::Normal => {
                    if trimmed == OURS_MARK {
                        ours_buf.clear();
                        theirs_buf.clear();
                        state = State::InOurs;
                    } else {
                        merged.extend_from_slice(raw_line);
                    }
                }
                State::InOurs => {
                    if trimmed == BASE_MARK {
                        state = State::InBase;
                    } else if trimmed == SEP_MARK {
                        state = State::InTheirs;
                    } else {
                        ours_buf.extend_from_slice(raw_line);
                    }
                }
                State::InBase => {
                    if trimmed == SEP_MARK {
                        state = State::InTheirs;
                    }
                }
                State::InTheirs => {
                    if trimmed == THEIRS_MARK {
                        let (first, second) = if yours_first {
                            (&ours_buf, &theirs_buf)
                        } else {
                            (&theirs_buf, &ours_buf)
                        };
                        merged.extend_from_slice(first);
                        if !first.is_empty() && !first.ends_with(b"\n") && !second.is_empty() {
                            merged.push(b'\n');
                        }
                        merged.extend_from_slice(second);
                        ours_buf.clear();
                        theirs_buf.clear();
                        state = State::Normal;
                    } else {
                        theirs_buf.extend_from_slice(raw_line);
                    }
                }
            }
        }
        Ok(merged)
    }

    fn read_blob_raw(&self, oid: &str) -> Result<Vec<u8>, String> {
        checked(
            self.command().args(["cat-file", "blob", oid]),
            tr!(CONFLICT_FAILED_READ_GIT_OBJECT_CONTENTS),
        )
    }

    fn read_blob_preview(&self, mode: &str, oid: &str) -> Result<ConflictSide, String> {
        if mode == "160000" {
            return Ok(ConflictSide {
                oid: oid.to_owned(),
                content: tr_format!(ConflictSubmoduleCommit, oid),
                binary: false,
                truncated: false,
            });
        }
        let mut child = self
            .command()
            .args(["cat-file", "blob", oid])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .git_spawn()
            .map_err(|e| tr_format!(ConflictFailedReadGitObjectContentsE, e))?;
        let mut buf = Vec::new();
        let cap = (MAX_PREVIEW_BYTES as u64).saturating_add(1);
        if let Some(stdout) = child.stdout.take() {
            stdout
                .take(cap)
                .read_to_end(&mut buf)
                .map_err(|e| tr_format!(ConflictFailedReadGitObjectContentsE, e))?;
        }
        let truncated = buf.len() > MAX_PREVIEW_BYTES;
        if truncated {
            buf.truncate(MAX_PREVIEW_BYTES);
            let _ = child.kill();
        }
        let mut stderr = Vec::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_end(&mut stderr);
        }
        let status = child
            .wait()
            .map_err(|e| tr_format!(ConflictFailedWaitGitFinishReadingObject, e))?;
        if !truncated && !status.success() {
            let msg = String::from_utf8_lossy(&stderr);
            return Err(tr_format!(
                ConflictFailedReadGitObjectContentsValue,
                value = msg.trim()
            ));
        }
        let binary = buf.contains(&0) || (!truncated && std::str::from_utf8(&buf).is_err());
        if binary {
            return Ok(ConflictSide {
                oid: oid.to_owned(),
                content: tr!(CONFLICT_BINARY_FILE_CHOOSE_ONE_SIDE_KEEP).to_owned(),
                binary: true,
                truncated: false,
            });
        }
        let mut content = String::from_utf8_lossy(&buf).into_owned();
        if truncated {
            content.push_str(tr!(CONFLICT_TRUNCATED_PREVIEW));
        }
        Ok(ConflictSide {
            oid: oid.to_owned(),
            content,
            binary: false,
            truncated,
        })
    }

    fn path_exists_in_tree(&self, commit_oid: &str, path: &Path) -> Result<bool, String> {
        let output = checked(
            self.command()
                .args(["ls-tree", "-z", commit_oid, "--"])
                .arg(path),
            tr!(COMMON_FAILED_INSPECT_FILE_HEAD),
        )?;
        Ok(!output.is_empty())
    }
}

#[derive(Clone, Copy)]
pub enum BlockChoice {
    Current,
    Incoming,
    Both,
}

fn marker(line: &str) -> Option<(u8, usize)> {
    let text = line.trim_end_matches(['\r', '\n']).as_bytes();
    let ch = *text.first()?;
    if !matches!(ch, b'<' | b'|' | b'=' | b'>') {
        return None;
    }
    let n = text.iter().take_while(|&&b| b == ch).count();
    (n >= 7 && (text.len() == n || (ch != b'=' && text[n].is_ascii_whitespace())))
        .then_some((ch, n))
}

pub fn unresolved_blocks(text: &str) -> usize {
    let starts = text
        .lines()
        .filter(|l| matches!(marker(l), Some((b'<', _))))
        .count();
    let ends = text
        .lines()
        .filter(|l| matches!(marker(l), Some((b'>', _))))
        .count();
    starts.max(ends)
}

/// Replace exactly the first complete marker block, preserving all surrounding text and line endings.
pub fn choose_next_block(text: &str, choice: BlockChoice) -> Option<String> {
    let mut start = None;
    let mut ours_end = None;
    let mut theirs_start = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let after = at + line.len();
        if let Some((ch, n)) = marker(line) {
            match (ch, start) {
                (b'<', None) => start = Some((at, after, n)),
                (b'<', Some(_)) => return None,
                (b'|', Some((_, _, width)))
                    if width == n && ours_end.is_none() && theirs_start.is_none() =>
                {
                    ours_end = Some(at)
                }
                (b'=', Some((_, _, width))) if width == n && theirs_start.is_none() => {
                    ours_end.get_or_insert(at);
                    theirs_start = Some(after);
                }
                (b'>', Some((open, ours, width))) if width == n => {
                    let (end, incoming) = (ours_end?, theirs_start?);
                    let mut out = String::with_capacity(text.len());
                    out.push_str(&text[..open]);
                    if matches!(choice, BlockChoice::Current | BlockChoice::Both) {
                        out.push_str(&text[ours..end]);
                    }
                    if matches!(choice, BlockChoice::Incoming | BlockChoice::Both) {
                        out.push_str(&text[incoming..at]);
                    }
                    out.push_str(&text[after..]);
                    return Some(out);
                }
                _ => {}
            }
        }
        at = after;
    }
    None
}

fn concat_both_bytes(yours: &[u8], theirs: &[u8], yours_first: bool) -> Vec<u8> {
    let (first, second) = if yours_first {
        (yours, theirs)
    } else {
        (theirs, yours)
    };
    let mut combined = first.to_vec();
    if !combined.is_empty() && !combined.ends_with(b"\n") && !second.is_empty() {
        combined.push(b'\n');
    }
    combined.extend_from_slice(second);
    combined
}

fn read_file_bounded(path: &Path, max_bytes: usize) -> std::io::Result<(Vec<u8>, bool)> {
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    file.take(cap).read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok((buf, truncated))
}

fn run_with_stdin(cmd: &mut Command, input: &[u8], label: &str) -> Result<Output, String> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .map_err(|e| tr_format!(ConflictFailedStart, label, e))?;
    let mut stdin = child.stdin.take();
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            if let Some(mut s) = stdin.take() {
                let _ = s.write_all(input);
            }
        });
        let err_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut e) = stderr_pipe.take() {
                let _ = e.read_to_end(&mut buf);
            }
            buf
        });
        if let Some(mut out) = stdout_pipe.take() {
            let _ = out.read_to_end(&mut stdout);
        }
        let _ = writer.join();
        stderr = err_reader.join().unwrap_or_default();
    });
    let status = child
        .wait()
        .map_err(|e| tr_format!(ConflictErrorWaiting, label, e))?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn verify_relative_path(root: &Path, path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(tr!(COMMON_FILE_PATH_EMPTY).into());
    }
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if part.to_string_lossy().eq_ignore_ascii_case(".git") {
                    return Err(tr!(CONFLICT_CANNOT_OPERATE_FILES_INSIDE_GIT).into());
                }
            }
            _ => {
                return Err(tr!(COMMON_FILE_PATH_MUST_BE_INSIDE_WORKTREE).into());
            }
        }
    }
    if let Ok(root_real) = fs::canonicalize(root) {
        let full = root_real.join(path);
        let mut probe = full.parent().unwrap_or(root_real.as_path());
        while !probe.exists() {
            let Some(parent) = probe.parent() else {
                break;
            };
            probe = parent;
        }
        if let Ok(ancestor_real) = fs::canonicalize(probe)
            && !ancestor_real.starts_with(&root_real)
        {
            return Err(tr!(CONFLICT_SYMBOLIC_LINK_POINTS_OUTSIDE_WORKTREE).into());
        }
    }
    Ok(())
}

fn write_file_bytes(full: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(full)
        && meta.file_type().is_symlink()
    {
        return Err(tr!(CONFLICT_CANNOT_OVERWRITE_SYMBOLIC_LINK_TARGET_DIRECTLY).into());
    }
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| tr_format!(CommonFailedCreateDirectory, parent = parent.display(), e))?;
    }
    fs::write(full, bytes)
        .map_err(|e| tr_format!(ConflictFailedWriteFile, full = full.display(), e))
}

/// 有界读取文件并有序检测标准三方冲突标记（最大扫描 4 MiB，跳过二进制文件）。
pub(crate) fn has_conflict_markers_file(path: &Path) -> Result<bool, String> {
    const MAX_SCAN: usize = 4 * 1024 * 1024;
    let (bytes, _) = read_file_bounded(path, MAX_SCAN)
        .map_err(|e| tr_format!(ConflictFailedReadFile, path = path.display(), e))?;
    Ok(has_conflict_markers_bytes(&bytes))
}

fn has_conflict_markers_bytes(bytes: &[u8]) -> bool {
    const MAX_SCAN: usize = 4 * 1024 * 1024;
    let slice = &bytes[..bytes.len().min(MAX_SCAN)];
    if slice[..slice.len().min(8192)].contains(&0) {
        return false;
    }
    let mut stage = 0u8;
    for line in slice.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"<<<<<<< ") || line == b"<<<<<<<" {
            stage = 1;
        } else if stage == 1 && line == b"=======" {
            stage = 2;
        } else if stage == 2 && (line.starts_with(b">>>>>>> ") || line == b">>>>>>>") {
            return true;
        }
    }
    false
}

fn operation_failure(task: &str, output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return tr_format!(CommonTaskStderr, task, stderr);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.trim();
    if !stdout.is_empty() {
        return tr_format!(CommonTaskStdout, task, stdout);
    }
    tr_format!(CommonTaskStatus, task, status = output.status)
}

#[cfg(test)]
mod manual_block_tests {
    use super::*;
    #[test]
    fn resolve_one_diff3_block_without_duplicating_common_lines_or_changing_crlf() {
        let second = "<<<<<<< local\nx\n=======\ny\n>>>>>>> remote\n";
        let text = format!(
            "shared\r\n<<<<<<< local\r\nours\r\n||||||| base\r\nbase\r\n=======\r\ntheirs\r\n>>>>>>> remote\r\nafter\r\n{second}"
        );
        assert_eq!(unresolved_blocks(&text), 2);
        let first = choose_next_block(&text, BlockChoice::Incoming).unwrap();
        assert_eq!(first, format!("shared\r\ntheirs\r\nafter\r\n{second}"));
        let result = choose_next_block(&first, BlockChoice::Both).unwrap();
        assert_eq!(result, "shared\r\ntheirs\r\nafter\r\nx\ny\n");
        assert_eq!(unresolved_blocks(&result), 0);
        assert!(choose_next_block("<<<<<<< local\nours\n", BlockChoice::Current).is_none());
    }
}
