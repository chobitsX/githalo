//! Working tree and index changes, bound to the checkout that produced the preview.

mod commit;
#[cfg(feature = "desktop")]
mod edit;
mod patch;
#[cfg(feature = "desktop")]
pub use edit::WorkingEditSource;

pub(crate) use commit::commit_reviewed_merge;
pub use commit::{
    CommitOptions, CommitPreview, CommitScope, CommitSelection, amend_with_scope, commit,
    commit_with_options, prepare_commit, quick_commit_scope, quick_commit_staged,
};

use crate::i18n::LocalizedText;
use crate::i18n::msg;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
};

use tempfile::TempDir;

use crate::{
    git::{
        self, WorktreeIdentity as RepoIdentity, checked, failure, line_content as line, object_id,
        os_string as os_bytes, run, split_at_byte as split_byte, worktree_identity,
    },
    history::DiffQueryOptions,
    worktree::WorktreeTarget,
};

const STALE_CHECKOUT: LocalizedText = msg::STAGING_WORKTREE_OR_HEAD_CHANGED_REFRESH_SELECT_AGAIN;
const STALE_DIFF: LocalizedText = msg::STAGING_FILE_DIFF_CHANGED_REFRESH_SELECT_AGAIN;
const STALE_INDEX: LocalizedText = msg::STAGING_INDEX_CHANGED_REFRESH_CONFIRM_AGAIN;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangesHead {
    /// Full symbolic branch reference. None identifies a detached HEAD.
    pub branch_ref: Option<OsString>,
    /// Full commit ID. None identifies an unborn branch.
    pub oid: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DiffSide {
    Staged,
    Unstaged,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileChange {
    pub path: PathBuf,
    pub previous_path: Option<PathBuf>,
    pub kind: ChangeKind,
}

impl FileChange {
    fn paths(&self) -> impl Iterator<Item = &Path> {
        self.previous_path
            .iter()
            .map(PathBuf::as_path)
            .chain([self.path.as_path()])
    }

    fn operation_paths(&self) -> impl Iterator<Item = &Path> {
        self.previous_path
            .iter()
            .filter(|_| matches!(self.kind, ChangeKind::Renamed))
            .map(PathBuf::as_path)
            .chain([self.path.as_path()])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangesSnapshot {
    pub worktree: WorktreeTarget,
    pub head: ChangesHead,
    pub staged: Vec<FileChange>,
    pub unstaged: Vec<FileChange>,
    identity: RepoIdentity,
    staged_records: Vec<StagedRecord>,
}

impl ChangesSnapshot {
    pub(crate) fn verify_checkout(&self) -> Result<(), String> {
        Repo::open(&self.worktree)?.verify_identity(&self.identity)
    }

    fn files(&self, side: DiffSide) -> &[FileChange] {
        match side {
            DiffSide::Staged => &self.staged,
            DiffSide::Unstaged => &self.unstaged,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeDiff {
    pub worktree: WorktreeTarget,
    pub head: ChangesHead,
    pub side: DiffSide,
    pub file: FileChange,
    pub text: crate::diff_encoding::DiffText,
    pub hunks: Vec<ChangeHunk>,
    pub full_context: bool,
    pub ignore_whitespace: bool,
    identity: RepoIdentity,
    patch: patch::Preview,
}

impl ChangeDiff {
    /// An override only affects display. All mutations use the confirmed patch.
    pub fn display_text(&self, encoding: crate::diff_text::DiffEncoding) -> std::sync::Arc<str> {
        self.text
            .display(encoding.choice(), &|| true)
            .expect("unconditional display")
            .0
    }

    pub fn patch_bytes(&self) -> Option<&[u8]> {
        self.patch.complete_bytes()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeHunk {
    pub id: usize,
    pub header: String,
    pub text: String,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
}

pub fn changes(worktree: &WorktreeTarget) -> Result<ChangesSnapshot, String> {
    Repo::open(worktree)?.changes(None)
}

pub fn diff(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
) -> Result<ChangeDiff, String> {
    diff_with_context(snapshot, side, file, false)
}

pub fn diff_with_context(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
    full_context: bool,
) -> Result<ChangeDiff, String> {
    diff_with_options(
        snapshot,
        side,
        file,
        DiffQueryOptions {
            full_context,
            ignore_whitespace: false,
        },
    )
}

pub fn diff_with_options(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
    options: DiffQueryOptions,
) -> Result<ChangeDiff, String> {
    preview_if_current(snapshot, side, file, options, || true)
}

/// Interactive reads can be superseded between Git processes. A canceled
/// result is discarded by the caller; the final HEAD check is never bypassed.
pub(crate) fn preview_if_current(
    snapshot: &ChangesSnapshot,
    side: DiffSide,
    file: &FileChange,
    options: DiffQueryOptions,
    current: impl Fn() -> bool + Sync,
) -> Result<ChangeDiff, String> {
    let check = || {
        if current() {
            Ok(())
        } else {
            Err(STALE_DIFF.get().to_owned())
        }
    };
    if !snapshot.files(side).contains(file) {
        return Err(STALE_DIFF.get().into());
    }
    let repo = Repo::open(&snapshot.worktree)?;
    repo.verify_identity(&snapshot.identity)?;
    check()?;
    // For ordinary tracked edits the pathspec and base are already known.
    // Overlap the two independent reads, but publish neither until the exact
    // file, checkout and HEAD have all been validated. Writes still confirm
    // the full patch against the live index.
    let result = if file.kind == ChangeKind::Modified
        && file.previous_path.is_none()
        && is_worktree_path(&file.path)
    {
        std::thread::scope(|scope| {
            let patch = scope.spawn(crate::git::read_process::inherit_scope(|| {
                check()?;
                repo.diff_with_options(None, snapshot, side, file, options)
            }));
            let state = repo.changes_for_file(None, file)?;
            check_head(&snapshot.head, &state.head)?;
            if !state.files(side).contains(file) {
                return Err(STALE_DIFF.get().into());
            }
            patch
                .join()
                .unwrap_or_else(|_| Err(STALE_DIFF.get().into()))
        })?
    } else {
        let state = repo.changes_for_file(None, file)?;
        check_head(&snapshot.head, &state.head)?;
        check()?;
        repo.diff_with_options(None, &state, side, file, options)?
    };
    check()?;
    if let Some((branch_ref, oid)) = git::preview_tip(&repo.worktree.root, &repo.identity.git_dir) {
        check_head(
            &snapshot.head,
            &ChangesHead {
                branch_ref,
                oid: Some(oid),
            },
        )?;
    } else {
        repo.check_head(&snapshot.head)?;
    }
    Ok(result)
}

/// Update the index only. An empty hunk list selects the whole file.
pub fn update_index(
    worktree: &WorktreeTarget,
    preview: &ChangeDiff,
    hunk_ids: &[usize],
) -> Result<(), String> {
    if worktree != &preview.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    if preview.ignore_whitespace && !hunk_ids.is_empty() {
        return Err(tr!(STAGING_TURN_OFF_IGNORE_WHITESPACE_BEFORE_WORKING_INDIVIDUAL_HUNKS).into());
    }
    let repo = Repo::open(worktree)?;
    repo.verify_identity(&preview.identity)?;
    let lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;
    let snapshot = repo.changes_for_file(Some(&index), &preview.file)?;
    let confirmed = repo.confirm_diff(worktree, Some(&index), &snapshot, preview)?;
    let before = repo.entries(Some(&index))?;
    if hunk_ids.is_empty() {
        match confirmed.side {
            DiffSide::Unstaged => repo.stage_file(&index, &confirmed.file)?,
            DiffSide::Staged => {
                let paths = confirmed.file.operation_paths().collect();
                let head = repo.tree_entries(snapshot.head.oid.as_deref(), &paths)?;
                repo.set_paths(&index, &head, &paths)?;
            }
        }
    } else {
        repo.apply_hunks(
            &index,
            &confirmed,
            hunk_ids,
            confirmed.side == DiffSide::Staged,
        )?;
    }
    let after = repo.entries(Some(&index))?;
    check_changed_paths(&before, &after, confirmed.file.operation_paths())?;
    if before == after {
        return Err(tr!(STAGING_SELECTED_CHANGES_DID_NOT_CHANGE_INDEX).into());
    }
    // Re-read the original index/worktree comparison after Git consumed its input.
    let current = repo.changes_for_file(None, &preview.file)?;
    repo.confirm_diff(worktree, None, &current, preview)?;
    repo.verify_current(&preview.head)?;
    lock.install(&index)
}

/// Reverting into the worktree also depends on the left side. Detect an
/// externally changed index even when the on-disk file is byte-identical.
pub fn revert_diff_block_to_worktree(
    preview: &ChangeDiff,
    block_index: usize,
    append: bool,
) -> Result<crate::diff_apply::ApplyBlockOutcome, String> {
    if preview.side != DiffSide::Unstaged
        || preview.ignore_whitespace
        || block_index >= preview.text.block_count()
    {
        return Err(STALE_DIFF.get().into());
    }
    let target = &preview.worktree;
    let repo = Repo::open(target)?;
    let snapshot = repo.changes_for_file(None, &preview.file)?;
    let current = repo.confirm_diff(target, None, &snapshot, preview)?;
    crate::diff_apply::apply_diff_block_to_local_file(
        &target.root,
        &current.file.path,
        &current.text,
        block_index,
        append,
    )
}

/// Apply a single diff block (`block_index`) into the Git index:
/// - For `DiffSide::Unstaged` (`Index` vs `Working Tree`): stages only that block from Working Tree into Index.
/// - For `DiffSide::Staged` (`HEAD` vs `Index`): unstages only that block by applying HEAD's block into Index.
pub fn apply_diff_block_to_index(
    worktree: &WorktreeTarget,
    preview: &ChangeDiff,
    block_index: usize,
    append: bool,
) -> Result<(), String> {
    if worktree != &preview.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    if preview.ignore_whitespace {
        return Err(tr!(STAGING_TURN_OFF_IGNORE_WHITESPACE_BEFORE_STAGING_OR).into());
    }
    if matches!(
        preview.file.kind,
        ChangeKind::Conflicted(_) | ChangeKind::TypeChanged | ChangeKind::Untracked
    ) {
        return Err(tr!(STAGING_FILE_TYPE_DOES_NOT_SUPPORT_STAGING_INDIVIDUAL_HUNKS).into());
    }
    let repo = Repo::open(worktree)?;
    repo.verify_identity(&preview.identity)?;
    let lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;
    let snapshot = repo.changes_for_file(Some(&index), &preview.file)?;
    let confirmed = repo.confirm_diff(worktree, Some(&index), &snapshot, preview)?;
    let before = repo.entries(Some(&index))?;

    let path = &confirmed.file.path;
    let existing_entry = single_entry(&before, path).cloned();
    let (base_bytes, mode) = match existing_entry.as_ref() {
        Some(entry) => {
            let bytes = checked(
                repo.command(Some(&index))
                    .args(["cat-file", "blob", &entry.oid]),
                tr!(STAGING_FAILED_READ_STAGED_FILE_CONTENTS),
            )?;
            (bytes, entry.mode.clone())
        }
        None if confirmed.side == DiffSide::Staged
            && matches!(confirmed.file.kind, ChangeKind::Deleted) =>
        {
            let paths: BTreeSet<&Path> = [path.as_path()].into_iter().collect();
            let head_entries = repo.tree_entries(snapshot.head.oid.as_deref(), &paths)?;
            let head_mode = single_entry(&head_entries, path)
                .map(|e| e.mode.clone())
                .unwrap_or_else(|| "100644".to_owned());
            (Vec::new(), head_mode)
        }
        None => {
            return Err(tr!(STAGING_STAGED_FILE_SELECTED_HUNK_MISSING).into());
        }
    };

    let blocks_count = confirmed.text.block_count();
    if block_index >= blocks_count {
        return Err(STALE_DIFF.get().into());
    }
    let raw = confirmed
        .patch_bytes()
        .ok_or_else(|| STALE_DIFF.get().to_owned())?;
    let updated_bytes = match confirmed.side {
        DiffSide::Staged => {
            crate::diff_apply::apply_diff_block_to_bytes(&base_bytes, raw, block_index, append)?
        }
        DiffSide::Unstaged => {
            crate::diff_apply::apply_diff_block_to_left_bytes(&base_bytes, raw, block_index)?
        }
    };

    if updated_bytes == base_bytes {
        return Err(tr!(STAGING_SELECTED_HUNKS_DID_NOT_CHANGE_INDEX).into());
    }

    let remove_from_index = ((confirmed.side == DiffSide::Staged
        && matches!(confirmed.file.kind, ChangeKind::Added))
        || (confirmed.side == DiffSide::Unstaged
            && matches!(confirmed.file.kind, ChangeKind::Deleted)))
        && updated_bytes.is_empty()
        && blocks_count <= 1;

    let expected_oid = if remove_from_index {
        let paths: BTreeSet<&Path> = [path.as_path()].into_iter().collect();
        repo.set_paths(&index, &Entries::new(), &paths)?;
        None
    } else {
        let oid_out = checked_input(
            repo.command(Some(&index))
                .args(["hash-object", "-w", "--stdin"]),
            &updated_bytes,
            tr!(STAGING_FAILED_WRITE_UPDATED_INDEX_OBJECT),
        )?;
        let new_oid = object_id(line(&oid_out)?)?;
        let mut entry_data = Vec::new();
        write_entry(&mut entry_data, &mode, &new_oid, 0, path);
        checked_input(
            repo.command(Some(&index))
                .args(["update-index", "-z", "--index-info"]),
            &entry_data,
            tr!(STAGING_FAILED_UPDATE_INDEX_ENTRY_SELECTED_HUNK),
        )?;
        Some(new_oid)
    };

    let after = repo.entries(Some(&index))?;
    check_changed_paths(&before, &after, [path.as_path()])?;
    match (expected_oid, single_entry(&after, path)) {
        (Some(oid), Some(entry)) if entry.oid == oid && entry.mode == mode => {}
        (None, None) if !after.contains_key(path) => {}
        _ => return Err(STALE_INDEX.get().into()),
    }
    if before == after {
        return Err(tr!(STAGING_SELECTED_HUNKS_DID_NOT_CHANGE_INDEX).into());
    }
    let current = repo.changes_for_file(None, &preview.file)?;
    repo.confirm_diff(worktree, None, &current, preview)?;
    repo.verify_current(&preview.head)?;
    lock.install(&index)
}

/// Publish the selection as a single index transaction.
pub fn batch_stage_paths(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
) -> Result<usize, String> {
    batch_index(worktree, snapshot, paths, DiffSide::Unstaged)
}

pub fn batch_unstage_paths(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
) -> Result<usize, String> {
    batch_index(worktree, snapshot, paths, DiffSide::Staged)
}

fn batch_index(
    worktree: &WorktreeTarget,
    snapshot: &ChangesSnapshot,
    paths: &[PathBuf],
    side: DiffSide,
) -> Result<usize, String> {
    if worktree != &snapshot.worktree {
        return Err(STALE_CHECKOUT.get().into());
    }
    let targets: BTreeSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
    if targets.is_empty() {
        return Ok(0);
    }
    let selected = |file: &&FileChange| {
        !matches!(file.kind, ChangeKind::Conflicted(_)) && targets.contains(file.path.as_path())
    };
    let files: Vec<_> = snapshot.files(side).iter().filter(selected).collect();
    if files.is_empty() {
        return Ok(0);
    }
    let allowed: BTreeSet<_> = files
        .iter()
        .flat_map(|file| file.operation_paths())
        .collect();
    let repo = Repo::open(worktree)?;
    repo.verify_identity(&snapshot.identity)?;
    let lock = repo.lock_index()?;
    let scratch = repo.scratch()?;
    let index = scratch.path().join("index");
    repo.copy_index(&index)?;

    // Another client may have changed just the index without moving HEAD.
    // Compare both sides of a rename and reject the whole stale request.
    let include_untracked = files
        .iter()
        .any(|f| matches!(f.kind, ChangeKind::Untracked));
    let current = repo.read_changes(Some(&index), include_untracked, [])?;
    check_head(&snapshot.head, &current.head)?;
    let affected =
        |record: &&StagedRecord| record.file.operation_paths().any(|p| allowed.contains(p));
    if !snapshot
        .staged_records
        .iter()
        .filter(affected)
        .eq(current.staged_records.iter().filter(affected))
        || !files
            .iter()
            .copied()
            .eq(current.files(side).iter().filter(selected))
    {
        return Err(STALE_INDEX.get().into());
    }
    match side {
        DiffSide::Unstaged => {
            // Delete first, including file-to-directory transitions. One
            // update-index for all removals and one literal, NUL-delimited
            // pathspec for the remaining files, regardless of argument limits.
            let mut removals = BTreeSet::new();
            let mut input = Vec::new();
            for file in &files {
                if matches!(file.kind, ChangeKind::Deleted) {
                    removals.insert(file.path.as_path());
                } else {
                    for path in file.operation_paths() {
                        input.extend_from_slice(crate::platform::git_path(path).as_encoded_bytes());
                        input.push(0);
                    }
                }
            }
            if !removals.is_empty() {
                repo.set_paths(&index, &Entries::new(), &removals)?;
            }
            // set_paths validates its entire candidate. Only git add needs a
            // further comparison, against the index after explicit removals.
            if !input.is_empty() {
                let before = repo.entries(Some(&index))?;
                checked_input(
                    repo.command(Some(&index)).args([
                        "add",
                        "-A",
                        "--pathspec-from-file=-",
                        "--pathspec-file-nul",
                    ]),
                    &input,
                    tr!(STAGING_FAILED_STAGE_SELECTED_FILES),
                )?;
                let after = repo.entries(Some(&index))?;
                check_changed_paths(&before, &after, allowed)?;
            }
        }
        DiffSide::Staged => {
            let head = repo.tree_entries(snapshot.head.oid.as_deref(), &allowed)?;
            repo.set_paths(&index, &head, &allowed)?;
        }
    }

    repo.verify_current(&snapshot.head)?;
    lock.install(&index)?;
    Ok(files.len())
}

/// Append one or more worktree-relative paths to the repository root `.gitignore` (deduplicated).
pub fn add_to_gitignore(worktree: &WorktreeTarget, paths: &[PathBuf]) -> Result<usize, String> {
    let mut patterns: Vec<String> = Vec::new();
    for path in paths {
        if !is_worktree_path(path) {
            return Err(tr!(COMMON_PATH_MUST_BE_INSIDE_CURRENT_REPOSITORY_WORKTREE).into());
        }
        if path
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == ".git")
        {
            return Err(tr!(STAGING_CANNOT_ADD_GIT_DIRECTORY_GITIGNORE).into());
        }
        let normalized = path
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_owned();
        if !normalized.is_empty() {
            let escaped = escape_gitignore_pattern(&normalized);
            if !patterns.contains(&escaped) {
                patterns.push(escaped);
            }
        }
    }
    if patterns.is_empty() {
        return Ok(0);
    }
    let ignore_path = worktree.root.join(".gitignore");
    if let Ok(meta) = fs::symlink_metadata(&ignore_path)
        && meta.file_type().is_symlink()
    {
        let root_real = fs::canonicalize(&worktree.root)
            .map_err(|e| tr_format!(StagingFailedResolveWorktreeRoot, e))?;
        let target_real = fs::canonicalize(&ignore_path).map_err(|_| {
            tr!(STAGING_CANNOT_WRITE_THROUGH_DANGLING_GITIGNORE_SYMLINK_OR).to_owned()
        })?;
        if !target_real.starts_with(&root_real) {
            return Err(tr!(STAGING_GITIGNORE_SYMLINK_OUTSIDE_REPO).into());
        }
    }
    let existing = match fs::read_to_string(&ignore_path) {
        Ok(content) => content,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => {
            return Err(tr_format!(StagingFailedReadGitignore, err));
        }
    };
    let existing_lines: BTreeSet<&str> = existing.lines().map(str::trim).collect();
    let new_entries: Vec<&str> = patterns
        .iter()
        .map(String::as_str)
        .filter(|p| !existing_lines.contains(p))
        .collect();
    if new_entries.is_empty() {
        return Ok(0);
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    for entry in &new_entries {
        updated.push_str(entry);
        updated.push('\n');
    }
    fs::write(&ignore_path, updated).map_err(|e| tr_format!(StagingFailedWriteGitignore, e))?;
    Ok(new_entries.len())
}

fn escape_gitignore_pattern(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for (idx, ch) in raw.chars().enumerate() {
        if (idx == 0 && matches!(ch, '#' | '!')) || matches!(ch, '*' | '?' | '[') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

struct Repo<'a> {
    worktree: &'a WorktreeTarget,
    identity: RepoIdentity,
    index: PathBuf,
}

type Index<'a> = Option<&'a Path>;

impl<'a> Repo<'a> {
    fn open(worktree: &'a WorktreeTarget) -> Result<Self, String> {
        let identity = worktree_identity(&worktree.root)?;
        let index = identity.git_dir.join("index");
        Ok(Self {
            worktree,
            identity,
            index,
        })
    }

    fn verify_identity(&self, identity: &RepoIdentity) -> Result<(), String> {
        if &self.identity != identity {
            return Err(STALE_CHECKOUT.get().into());
        }
        Ok(())
    }

    fn command(&self, index: Index<'_>) -> Command {
        let mut cmd = git::read_command(&self.worktree.root);
        if let Some(index) = index {
            cmd.args(["-c", "core.hooksPath=/dev/null"]).env(
                "GIT_INDEX_FILE",
                crate::platform::git_path_for(&self.worktree.root, index),
            );
        }
        cmd
    }

    fn symbolic_head(&self) -> Result<Option<OsString>, String> {
        let output = run(self.command(None).args(["symbolic-ref", "--quiet", "HEAD"]))?;
        match output.status.code() {
            Some(0) => Ok(Some(os_bytes(line(&output.stdout)?)?)),
            Some(1) => Ok(None),
            _ => Err(command_error(
                tr!(COMMON_FAILED_READ_CURRENT_BRANCH),
                &output,
            )),
        }
    }

    fn head(&self) -> Result<ChangesHead, String> {
        let branch_ref = self.symbolic_head()?;
        let output =
            run(self
                .command(None)
                .args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]))?;
        let oid = match output.status.code() {
            Some(0) => Some(object_id(line(&output.stdout)?)?),
            Some(1) if branch_ref.is_some() => None,
            _ => {
                return Err(command_error(
                    tr!(COMMON_FAILED_READ_CURRENT_COMMIT),
                    &output,
                ));
            }
        };
        Ok(ChangesHead { branch_ref, oid })
    }

    fn check_head(&self, expected: &ChangesHead) -> Result<(), String> {
        check_head(expected, &self.head()?)
    }

    fn verify_current(&self, head: &ChangesHead) -> Result<(), String> {
        self.verify_identity(&worktree_identity(&self.worktree.root)?)?;
        self.check_head(head)
    }

    fn changes(&self, index: Index<'_>) -> Result<ChangesSnapshot, String> {
        self.read_changes(index, true, [])
    }

    fn changes_for_file(
        &self,
        index: Index<'_>,
        file: &FileChange,
    ) -> Result<ChangesSnapshot, String> {
        if file.paths().any(|path| !is_worktree_path(path)) {
            return Err(tr!(STAGING_GIT_RETURNED_PATH_OUTSIDE_WORKTREE).into());
        }
        if matches!(
            file.kind,
            ChangeKind::Added | ChangeKind::Deleted | ChangeKind::Renamed | ChangeKind::Copied
        ) {
            // Filtering paths before rename detection can split or change a
            // pair. Its exact patch still uses both paths, but the status check
            // must consider the other tracked candidates. Untracked files
            // cannot take part until they have an index entry.
            self.read_changes(index, false, [])
        } else {
            self.read_changes(
                index,
                matches!(file.kind, ChangeKind::Untracked),
                file.paths(),
            )
        }
    }

    fn read_changes<'p>(
        &self,
        index: Index<'_>,
        untracked: bool,
        paths: impl IntoIterator<Item = &'p Path>,
    ) -> Result<ChangesSnapshot, String> {
        let data = checked(
            self.command(index)
                .args([
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--branch",
                    "--no-ahead-behind",
                    "--renames",
                    "--ignore-submodules=none",
                ])
                .arg(if untracked {
                    "--untracked-files=all"
                } else {
                    "--untracked-files=no"
                })
                .arg("--")
                .args(paths),
            tr!(STAGING_FAILED_READ_INDEX_WORKING_TREE_STATUS),
        )?;
        parse_status(self, &data)
    }

    fn diff_with_options(
        &self,
        index: Index<'_>,
        snapshot: &ChangesSnapshot,
        side: DiffSide,
        file: &FileChange,
        options: DiffQueryOptions,
    ) -> Result<ChangeDiff, String> {
        if !snapshot.files(side).contains(file) {
            return Err(STALE_DIFF.get().into());
        }
        let effective_ignore_ws =
            options.ignore_whitespace && !matches!(file.kind, ChangeKind::Untracked);
        let effective_opts = DiffQueryOptions {
            full_context: options.full_context,
            ignore_whitespace: effective_ignore_ws,
        };
        let mut command = self.command(index);
        patch::diff_args_with_options(&mut command, effective_opts);
        let limit = if effective_opts.full_context {
            patch::FULL_PREVIEW_LIMIT
        } else {
            512 * 1024
        };
        let patch = if matches!(file.kind, ChangeKind::Untracked)
            && file.path.as_os_str().as_encoded_bytes().ends_with(b"/")
        {
            // Porcelain puts a trailing slash on an embedded working tree.
            // Its index entry is a gitlink, not a directory of added files.
            let nested = self
                .worktree
                .root
                .join(&file.path)
                .canonicalize()
                .map_err(io_error)?;
            worktree_identity(&nested)?;
            let oid = git::commit_oid(&nested, OsStr::new("HEAD"))?;
            patch::plain(format!("Subproject commit {oid}\n"))?
        } else if matches!(file.kind, ChangeKind::Untracked) {
            command
                .args(["--no-index", "--", "/dev/null"])
                .arg(&file.path);
            patch::read_preview_with_limit(&mut command, true, limit)?
        } else {
            match side {
                DiffSide::Staged => {
                    command.arg("--cached");
                    if let Some(oid) = &snapshot.head.oid {
                        command.arg(oid);
                    }
                }
                DiffSide::Unstaged if matches!(file.kind, ChangeKind::Conflicted(_)) => {
                    command.arg("--cc");
                }
                DiffSide::Unstaged => {}
            }
            command
                .arg("--ita-invisible-in-index")
                .arg(if file.previous_path.is_some() {
                    "--find-renames"
                } else {
                    "--no-renames"
                })
                .arg("--")
                .args(file.paths());
            patch::read_preview_with_limit(&mut command, false, limit)?
        };
        let (mut text, hunks) =
            patch.describe(!effective_ignore_ws && matches!(file.kind, ChangeKind::Modified));
        if !effective_ignore_ws
            && matches!(
                file.kind,
                ChangeKind::Modified | ChangeKind::Added | ChangeKind::Deleted
            )
        {
            text.enable_blocks(
                (side == DiffSide::Unstaged).then_some((&self.worktree.root, &file.path)),
            );
        }
        Ok(ChangeDiff {
            worktree: self.worktree.clone(),
            head: snapshot.head.clone(),
            side,
            file: file.clone(),
            text,
            hunks,
            full_context: effective_opts.full_context,
            ignore_whitespace: effective_ignore_ws,
            identity: self.identity.clone(),
            patch,
        })
    }

    fn confirm_diff(
        &self,
        worktree: &WorktreeTarget,
        index: Index<'_>,
        snapshot: &ChangesSnapshot,
        shown: &ChangeDiff,
    ) -> Result<ChangeDiff, String> {
        if worktree != &shown.worktree {
            return Err(STALE_CHECKOUT.get().into());
        }
        self.verify_identity(&shown.identity)?;
        check_head(&shown.head, &snapshot.head)?;
        let current = self.diff_with_options(
            index,
            snapshot,
            shown.side,
            &shown.file,
            DiffQueryOptions {
                full_context: shown.full_context,
                ignore_whitespace: shown.ignore_whitespace,
            },
        )?;
        // Display choices, locale and preview budget are not part of write authority.
        if current.patch != shown.patch
            || current.file != shown.file
            || current.side != shown.side
            || current.full_context != shown.full_context
            || current.ignore_whitespace != shown.ignore_whitespace
            || current.identity != shown.identity
            || current.head != shown.head
        {
            return Err(STALE_DIFF.get().into());
        }
        Ok(current)
    }

    fn scratch(&self) -> Result<TempDir, String> {
        tempfile::Builder::new()
            .prefix("githalo-")
            .tempdir_in(&self.identity.git_dir)
            .map_err(|error| tr_format!(StagingFailedCreateTemporaryIndexDirectory, error))
    }

    fn copy_index(&self, dest: &Path) -> Result<(), String> {
        match fs::symlink_metadata(&self.index) {
            Ok(meta) if !meta.is_file() => Err(tr!(STAGING_GIT_INDEX_NOT_REGULAR_FILE).into()),
            Ok(_) => copy_index_file(&self.index, dest),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(io_error(error)),
        }
    }

    fn lock_index(&self) -> Result<IndexLock<'_>, String> {
        let path = self.index.with_extension("lock");
        // Git's index is named `index`; its lock is exactly `index.lock`.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| tr_format!(StagingFailedLockIndex, path = path.display(), error))?;
        Ok(IndexLock {
            path: Some(path),
            file,
            index: &self.index,
        })
    }

    fn entries(&self, index: Index<'_>) -> Result<Entries, String> {
        let data = checked(
            self.command(index).args(["ls-files", "--stage", "-z"]),
            tr!(STAGING_FAILED_READ_INDEX_ENTRIES),
        )?;
        let mut entries = parse_entries(&data, false)?;
        // Intent-to-add entries carry the empty-blob ID in ls-files, even
        // when the file is nonempty or gone. Git omits them from the commit tree.
        // Compare the candidate index against Git's built-in empty tree only
        // when a zero-byte blob could be a placeholder.
        if let Some(empty_tree) = entries.values().flatten().find_map(Entry::empty_tree) {
            let mut command = self.command(index);
            command.env("GIT_NO_REPLACE_OBJECTS", "1");
            let visible = checked(
                command.args([
                    "diff",
                    "--cached",
                    "--ita-invisible-in-index",
                    "--ignore-submodules=none",
                    "--no-ext-diff",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    empty_tree,
                    "--",
                ]),
                tr!(STAGING_FAILED_READ_INTENT_ADD_FILES_INDEX),
            )?;
            let visible = nul_records(&visible)?
                .map(path_bytes)
                .collect::<Result<BTreeSet<_>, _>>()?;
            for (path, entries) in &mut entries {
                if let [entry] = entries.as_mut_slice()
                    && entry.empty_tree().is_some()
                {
                    entry.intent_to_add = !visible.contains(path);
                }
            }
        }
        Ok(entries)
    }

    fn tree_entries(&self, tree: Option<&str>, paths: &BTreeSet<&Path>) -> Result<Entries, String> {
        let Some(tree) = tree else {
            return Ok(Entries::new());
        };
        // ls-tree lacks --pathspec-from-file. Leave room for Windows
        // argument quoting, the executable and any platform wrapper.
        let mut out = Entries::new();
        let mut remaining = paths.iter().copied().peekable();
        while remaining.peek().is_some() {
            let mut cmd = self.command(None);
            cmd.args(["ls-tree", "-r", "-z", tree, "--"]);
            let mut bytes = 0;
            while let Some(path) = remaining.peek() {
                let cost = path.as_os_str().len() + 3;
                if bytes != 0 && bytes + cost > 12 * 1024 {
                    break;
                }
                bytes += cost;
                cmd.arg(path);
                remaining.next();
            }
            let data = checked(&mut cmd, tr!(STAGING_FAILED_READ_FILES_COMMIT))?;
            out.extend(parse_entries(&data, true)?);
        }
        Ok(out)
    }

    fn set_paths(
        &self,
        index: &Path,
        source: &Entries,
        paths: &BTreeSet<&Path>,
    ) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let before = self.entries(Some(index))?;
        let mut data = Vec::new();
        let mut expected = before.clone();
        // Remove all old paths before adding replacements, including case-only renames.
        for path in paths {
            if let Some(entries) = before.get(*path)
                && Some(entries) != source.get(*path)
            {
                let zero = "0".repeat(entries[0].oid.len());
                write_entry(&mut data, "0", &zero, 0, path);
                expected.remove(*path);
            }
        }
        for path in paths {
            if before.get(*path) == source.get(*path) {
                continue;
            }
            if let Some(entries) = source.get(*path) {
                for entry in entries {
                    write_entry(&mut data, &entry.mode, &entry.oid, entry.stage, path);
                }
                expected.insert(path.to_path_buf(), entries.clone());
            }
        }
        if data.is_empty() {
            return Ok(());
        }
        checked_input(
            self.command(Some(index))
                .args(["update-index", "-z", "--index-info"]),
            &data,
            tr!(STAGING_FAILED_UPDATE_SELECTED_INDEX_ENTRIES),
        )?;
        if self.entries(Some(index))? != expected {
            return Err(tr!(STAGING_SELECTED_PATHS_CONFLICT_OTHER_INDEX_ENTRIES_SELECT).into());
        }
        Ok(())
    }

    fn stage_file(&self, index: &Path, file: &FileChange) -> Result<(), String> {
        match file.kind {
            ChangeKind::Conflicted(_) => {
                return Err(tr!(COMMON_RESOLVE_FILE_CONFLICTS_FIRST).into());
            }
            ChangeKind::Deleted => {
                return self.set_paths(index, &Entries::new(), &file.operation_paths().collect());
            }
            _ => {}
        }
        checked(
            self.command(Some(index))
                .args(["add", "-A", "--"])
                .args(file.operation_paths()),
            tr!(STAGING_FAILED_STAGE_SELECTED_FILES),
        )?;
        Ok(())
    }

    fn apply_hunks(
        &self,
        index: &Path,
        diff: &ChangeDiff,
        ids: &[usize],
        reverse: bool,
    ) -> Result<(), String> {
        let source = self.entries(Some(index))?;
        let entry = single_entry(&source, &diff.file.path)
            .ok_or(tr!(STAGING_INDEX_FILE_SELECTED_HUNK_MISSING))?;
        let contents = checked(
            self.command(Some(index))
                .args(["cat-file", "blob", &entry.oid]),
            tr!(STAGING_FAILED_READ_BASE_FILE_HUNK),
        )?;
        let (patch, expected) = diff.patch.select(&diff.hunks, ids, &contents, reverse)?;
        let mut command = self.command(Some(index));
        command.args([
            "-c",
            "apply.ignoreWhitespace=no",
            "apply",
            "--cached",
            "--whitespace=nowarn",
        ]);
        if reverse {
            command.arg("--reverse");
        }
        checked_input(
            command.arg("--"),
            &patch,
            tr!(STAGING_FAILED_APPLY_SELECTED_HUNKS),
        )?;
        let result = self.entries(Some(index))?;
        let result_entry = single_entry(&result, &diff.file.path)
            .ok_or(tr!(STAGING_MISSING_INDEX_FILE_AFTER_APPLYING_HUNK))?;
        let actual = checked(
            self.command(Some(index))
                .args(["cat-file", "blob", &result_entry.oid]),
            tr!(STAGING_FAILED_READ_FILE_AFTER_APPLYING_HUNK),
        )?;
        if actual != expected || result_entry.mode != entry.mode {
            return Err(tr!(STAGING_CANNOT_SAFELY_APPLY_HUNK_ORIGINAL_PREVIEW_LOCATION).into());
        }
        check_changed_paths(&source, &result, [&*diff.file.path])
    }
}

fn check_head(expected: &ChangesHead, actual: &ChangesHead) -> Result<(), String> {
    if expected != actual {
        return Err(STALE_CHECKOUT.get().into());
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StagedRecord {
    file: FileChange,
    /// Staged mode and object ID, or all stages in an unresolved entry.
    state: Vec<u8>,
}

fn parse_status(repo: &Repo<'_>, data: &[u8]) -> Result<ChangesSnapshot, String> {
    let mut staged = Vec::new();
    let mut unstaged = Vec::new();
    let mut staged_records = Vec::new();
    let mut branch = None;
    let mut oid = None;
    let mut records = nul_records(data)?.peekable();
    while let Some(record) = records.next() {
        if let Some(value) = record.strip_prefix(b"# branch.oid ") {
            oid = Some(match value {
                b"(initial)" => None,
                bytes => Some(object_id(bytes)?),
            });
        } else if let Some(value) = record.strip_prefix(b"# branch.head ") {
            branch = Some(value);
        } else if record.starts_with(b"# ") {
            continue;
        } else if let Some(path) = record.strip_prefix(b"? ") {
            unstaged.push(FileChange {
                path: path_bytes(path)?,
                previous_path: None,
                kind: ChangeKind::Untracked,
            });
        } else if record.starts_with(b"u ") {
            let parts: Vec<_> = record.splitn(11, |&byte| byte == b' ').collect();
            let [_, code, _, _, _, _, _, _, _, _, path] = parts.as_slice() else {
                return Err(tr!(STAGING_GIT_RETURNED_INCOMPLETE_CONFLICT_STATUS).into());
            };
            let file = FileChange {
                path: path_bytes(path)?,
                previous_path: None,
                kind: ChangeKind::Conflicted(String::from_utf8_lossy(code).into_owned()),
            };
            staged_records.push(StagedRecord {
                file: file.clone(),
                state: record.to_vec(),
            });
            unstaged.push(file);
        } else if matches!(record.first(), Some(b'1' | b'2')) {
            let rename = record[0] == b'2';
            let parts: Vec<_> = record
                .splitn(if rename { 10 } else { 9 }, |&byte| byte == b' ')
                .collect();
            let [_, codes, _, _, mode, _, _, blob, tail @ ..] = parts.as_slice() else {
                return Err(tr!(STAGING_GIT_RETURNED_INCOMPLETE_FILE_STATUS).into());
            };
            let [x, y] = *codes else {
                return Err(tr!(STAGING_GIT_RETURNED_INVALID_FILE_STATUS).into());
            };
            let file_path = path_bytes(
                tail.last()
                    .ok_or(tr!(STAGING_MISSING_FILE_PATH_GIT_OUTPUT))?,
            )?;
            let previous = if rename {
                Some(path_bytes(records.next().ok_or(tr!(
                    STAGING_MISSING_RENAME_SOURCE_PATH_GIT_OUTPUT
                ))?)?)
            } else {
                None
            };
            let file_for = |code| -> Result<Option<FileChange>, String> {
                let kind = match code {
                    b'.' => return Ok(None),
                    b'A' => ChangeKind::Added,
                    b'M' => ChangeKind::Modified,
                    b'D' => ChangeKind::Deleted,
                    b'R' => ChangeKind::Renamed,
                    b'C' => ChangeKind::Copied,
                    b'T' => ChangeKind::TypeChanged,
                    _ => {
                        return Err(tr!(STAGING_GIT_RETURNED_UNKNOWN_FILE_STATUS).into());
                    }
                };
                let previous_path = if matches!(kind, ChangeKind::Renamed | ChangeKind::Copied) {
                    Some(
                        previous
                            .clone()
                            .ok_or(tr!(STAGING_MISSING_RENAME_SOURCE_PATH_GIT_OUTPUT))?,
                    )
                } else {
                    None
                };
                // For an unstaged rename, the staged version is still at the source path.
                let path = if matches!(y, b'R' | b'C') && code == *x && x != y {
                    previous.clone().unwrap_or_else(|| file_path.clone())
                } else {
                    file_path.clone()
                };
                Ok(Some(FileChange {
                    path,
                    previous_path,
                    kind,
                }))
            };
            if let Some(file) = file_for(*x)? {
                staged_records.push(StagedRecord {
                    file: file.clone(),
                    state: [*mode, b" ", *blob].concat(),
                });
                staged.push(file);
            }
            if let Some(file) = file_for(*y)? {
                unstaged.push(file);
            }
        } else {
            return Err(tr!(STAGING_GIT_RETURNED_UNKNOWN_STATUS_RECORD).into());
        }
    }
    let branch = branch.ok_or(tr!(STAGING_MISSING_CURRENT_BRANCH_GIT_STATUS))?;
    let branch_ref = repo.symbolic_head()?;
    let short_ref = branch_ref
        .as_ref()
        .and_then(|name| name.as_encoded_bytes().strip_prefix(b"refs/heads/"));
    if short_ref.unwrap_or(b"(detached)") != branch {
        return Err(STALE_CHECKOUT.get().into());
    }
    Ok(ChangesSnapshot {
        worktree: repo.worktree.clone(),
        head: ChangesHead {
            branch_ref,
            oid: oid.ok_or(tr!(STAGING_MISSING_CURRENT_COMMIT_GIT_STATUS))?,
        },
        staged,
        unstaged,
        identity: repo.identity.clone(),
        staged_records,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Entry {
    mode: String,
    oid: String,
    stage: u8,
    intent_to_add: bool,
}

impl Entry {
    fn empty_tree(&self) -> Option<&'static str> {
        if self.stage != 0 {
            return None;
        }
        // Empty blob and empty tree object IDs for Git's two storage formats.
        match self.oid.as_str() {
            "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391" => {
                Some("4b825dc642cb6eb9a060e54bf8d69288fbee4904")
            }
            "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813" => {
                Some("6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321")
            }
            _ => None,
        }
    }
}

type Entries = BTreeMap<PathBuf, Vec<Entry>>;

fn single_entry<'a>(entries: &'a Entries, path: &Path) -> Option<&'a Entry> {
    match entries.get(path)?.as_slice() {
        [entry] if entry.stage == 0 => Some(entry),
        _ => None,
    }
}

fn parse_entries(bytes: &[u8], tree: bool) -> Result<Entries, String> {
    let mut entries = Entries::new();
    for record in nul_records(bytes)? {
        let (info, path) =
            split_byte(record, b'\t').ok_or(tr!(STAGING_MISSING_PATH_GIT_INDEX_ENTRY))?;
        let fields: Vec<_> = info.split(|&byte| byte == b' ').collect();
        let [mode, second, third] = fields.as_slice() else {
            return Err(tr!(STAGING_INVALID_GIT_INDEX_ENTRY).into());
        };
        let (oid, stage) = if tree {
            (*third, 0)
        } else {
            let stage = match *third {
                [value @ b'0'..=b'3'] => value - b'0',
                _ => return Err(tr!(STAGING_INVALID_GIT_INDEX_STAGE).into()),
            };
            (*second, stage)
        };
        entries.entry(path_bytes(path)?).or_default().push(Entry {
            mode: String::from_utf8_lossy(mode).into_owned(),
            oid: object_id(oid)?,
            stage,
            intent_to_add: false,
        });
    }
    Ok(entries)
}

fn write_entry(bytes: &mut Vec<u8>, mode: &str, oid: &str, stage: u8, path: &Path) {
    bytes.extend_from_slice(format!("{mode} {oid} {stage}\t").as_bytes());
    bytes.extend_from_slice(crate::platform::git_path(path).as_encoded_bytes());
    bytes.push(0);
}

fn check_changed_paths<'a>(
    before: &Entries,
    after: &Entries,
    paths: impl IntoIterator<Item = &'a Path>,
) -> Result<(), String> {
    let paths: BTreeSet<_> = paths.into_iter().collect();
    for path in before.keys().chain(after.keys()) {
        if !paths.contains(path.as_path()) && before.get(path) != after.get(path) {
            return Err(tr_format!(
                StagingOperationWouldAlsoModifyUnselectedPathAdjustSelection,
                path = path.display()
            ));
        }
    }
    Ok(())
}

fn copy_index_file(source: &Path, destination: &Path) -> Result<(), String> {
    let mut output = File::create(destination).map_err(io_error)?;
    write_index_copy(source, &mut output).map_err(io_error)
}

fn write_index_copy(path: &Path, output: &mut File) -> io::Result<()> {
    let mut source = File::open(path)?;
    let metadata = source.metadata()?;
    io::copy(&mut source, output)?;
    // Git rechecks same-size files whose timestamp is at least the index mtime.
    // Advancing that mtime on a byte-for-byte copy can hide a working tree edit.
    output.set_modified(metadata.modified()?)?;
    output.set_permissions(metadata.permissions())
}

struct IndexLock<'a> {
    path: Option<PathBuf>,
    file: File,
    index: &'a Path,
}

impl IndexLock<'_> {
    fn prepare(&mut self, source: &Path) -> Result<(), String> {
        self.file.rewind().map_err(io_error)?;
        self.file.set_len(0).map_err(io_error)?;
        write_index_copy(source, &mut self.file).map_err(io_error)?;
        self.file.sync_all().map_err(io_error)
    }

    // Git and post-commit hooks can update the candidate after it was prepared.
    fn refresh(&mut self, source: &Path) -> Result<(), String> {
        self.file.rewind().map_err(io_error)?;
        let mut before = BufReader::new(&mut self.file);
        let mut after = BufReader::new(File::open(source).map_err(io_error)?);
        loop {
            let old = before.fill_buf().map_err(io_error)?;
            let new = after.fill_buf().map_err(io_error)?;
            let common = old.len().min(new.len());
            if old[..common] != new[..common] || (common == 0 && old.len() != new.len()) {
                break;
            }
            if common == 0 {
                return Ok(());
            }
            before.consume(common);
            after.consume(common);
        }
        self.prepare(source)
    }

    fn publish(mut self) -> Result<(), String> {
        let path = self.path.as_ref().expect("held lock");
        if !self.owns(path) {
            return Err(tr!(STAGING_GIT_INDEX_LOCK_CHANGED).into());
        }
        fs::rename(path, self.index).map_err(io_error)?;
        self.path = None;
        Ok(())
    }

    fn owns(&self, path: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(opened), Ok(current)) = (self.file.metadata(), fs::symlink_metadata(path)) {
                return opened.dev() == current.dev() && opened.ino() == current.ino();
            }
            false
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            };
            let current = File::options()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .and_then(|file| crate::platform::file_id(&file));
            matches!((crate::platform::file_id(&self.file), current), (Ok(a), Ok(b)) if a == b)
        }
        #[cfg(not(any(unix, windows)))]
        {
            path.is_file()
        }
    }

    fn install(mut self, source: &Path) -> Result<(), String> {
        self.prepare(source)?;
        self.publish()
    }
}

impl Drop for IndexLock<'_> {
    fn drop(&mut self) {
        if let Some(path) = &self.path
            && self.owns(path)
        {
            let _ = fs::remove_file(path);
        }
    }
}

fn nul_records(bytes: &[u8]) -> Result<impl Iterator<Item = &[u8]>, String> {
    let body = if bytes.is_empty() {
        bytes
    } else {
        bytes
            .strip_suffix(b"\0")
            .ok_or(tr!(STAGING_GIT_RETURNED_INCOMPLETE_STATUS_RECORD))?
    };
    Ok(body
        .split(|&byte| byte == 0)
        .filter(|record| !record.is_empty()))
}

fn path_bytes(bytes: &[u8]) -> Result<PathBuf, String> {
    let path = PathBuf::from(os_bytes(bytes)?);
    if !is_worktree_path(&path) {
        return Err(tr!(STAGING_GIT_RETURNED_PATH_OUTSIDE_WORKTREE).into());
    }
    Ok(path)
}

fn is_worktree_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn checked_input(command: &mut Command, input: &[u8], task: &str) -> Result<Vec<u8>, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .map_err(|error| tr_format!(StagingFailedRunGit, error))?;
    let mut stdin = child.stdin.take().expect("piped Git stdin");
    let (write, output) = std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output();
        (writer.join().expect("Git stdin writer"), output)
    });
    let output = output.map_err(io_error)?;
    if !output.status.success() {
        return Err(command_error(task, &output));
    }
    write.map_err(io_error)?;
    Ok(output.stdout)
}

fn command_error(task: &str, output: &Output) -> String {
    let error = failure(task, output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        error
    } else {
        format!("{error}\n{}", stdout.trim())
    }
}

fn io_error(error: io::Error) -> String {
    tr_format!(StagingCannotAccessGitIndex, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::WorktreeId;

    fn run_git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .git_output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn batch_fixture() -> (TempDir, WorktreeTarget) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        run_git(&root, &["init", "-b", "main"]);
        run_git(&root, &["config", "user.name", "GitHalo Tester"]);
        run_git(&root, &["config", "user.email", "test@example.invalid"]);
        for name in ["a", "b", "unrelated", "old"] {
            fs::write(root.join(name), name).unwrap();
        }
        run_git(&root, &["add", "."]);
        run_git(&root, &["commit", "-qm", "baseline"]);
        (
            dir,
            WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root,
                path_revision: 1,
            },
        )
    }

    #[test]
    fn stale_batch_rejects_index_replacement_without_publishing_other_paths() {
        let (_dir, target) = batch_fixture();
        for name in ["a", "b"] {
            fs::write(target.root.join(name), "staged").unwrap();
        }
        run_git(&target.root, &["add", "a", "b"]);
        fs::write(target.root.join("a"), "working").unwrap();
        let shown = changes(&target).unwrap();
        run_git(&target.root, &["add", "a"]);
        fs::write(target.root.join("a"), "edited again").unwrap();
        let before = changes(&target).unwrap();
        assert!(batch_unstage_paths(&target, &shown, &["a".into(), "b".into()]).is_err());
        assert!(batch_stage_paths(&target, &shown, &["a".into()]).is_err());
        assert_eq!(changes(&target).unwrap(), before);
        assert_eq!(
            fs::read_to_string(target.root.join("a")).unwrap(),
            "edited again"
        );
    }

    #[test]
    fn batch_pathspec_is_literal_and_round_trips_deletions_and_renames() {
        let (_dir, target) = batch_fixture();
        let root = &target.root;
        fs::rename(root.join("old"), root.join("renamed")).unwrap();
        fs::write(root.join("file[1]"), "brackets").unwrap();
        fs::write(root.join("file1"), "leave alone").unwrap();
        fs::write(root.join("- option"), "space").unwrap();
        fs::remove_file(root.join("a")).unwrap();
        fs::create_dir(root.join("a")).unwrap();
        fs::write(root.join("a/new"), "child").unwrap();
        let paths = ["a", "a/new", "old", "renamed", "file[1]", "- option"].map(PathBuf::from);
        let shown = changes(&target).unwrap();
        fs::write(root.join("unrelated"), "keep").unwrap();
        run_git(root, &["add", "unrelated"]);
        let expected = changes(&target).unwrap();
        let count = batch_stage_paths(&target, &shown, &paths).unwrap();
        assert_eq!(count, paths.len());
        let staged = changes(&target).unwrap();
        assert_eq!(staged.unstaged.len(), 1);
        assert_eq!(staged.unstaged[0].path, Path::new("file1"));
        let pick = staged
            .staged
            .iter()
            .filter(|f| f.path != Path::new("unrelated"))
            .map(|f| f.path.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            batch_unstage_paths(&target, &staged, &pick).unwrap(),
            pick.len()
        );
        assert_eq!(changes(&target).unwrap(), expected);
    }

    #[cfg(unix)]
    #[test]
    fn batch_handles_newlines_and_non_unicode_names() {
        let (_dir, target) = batch_fixture();
        let paths = [PathBuf::from("a\nb"), {
            // APFS rejects invalid UTF-8 before Git can see it.
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::ffi::OsStringExt;
                PathBuf::from(OsString::from_vec(b"bad-\xff".to_vec()))
            }
            #[cfg(not(target_os = "linux"))]
            {
                PathBuf::from("文件\t名称")
            }
        }];
        for path in &paths {
            fs::write(target.root.join(path), "content").unwrap();
        }
        let snap = changes(&target).unwrap();
        assert_eq!(batch_stage_paths(&target, &snap, &paths).unwrap(), 2);
        let staged = changes(&target).unwrap();
        assert_eq!(batch_unstage_paths(&target, &staged, &paths).unwrap(), 2);
        assert_eq!(changes(&target).unwrap(), snap);
    }

    #[test]
    fn published_index_keeps_the_candidate_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let candidate = dir.path().join("candidate");
        fs::write(&candidate, b"index contents").unwrap();
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        OpenOptions::new()
            .write(true)
            .open(&candidate)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let index = dir.path().join("index");
        let path = dir.path().join("index.lock");
        let mut lock = IndexLock {
            file: File::create_new(&path).unwrap(),
            path: Some(path),
            index: &index,
        };
        lock.prepare(&candidate).unwrap();
        lock.publish().unwrap();
        assert_eq!(fs::metadata(&index).unwrap().modified().unwrap(), stamp);
    }

    #[test]
    fn batch_stage_unstage_gitignore_and_quick_commit_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        run_git(&root, &["init", "-b", "main"]);
        run_git(&root, &["config", "user.name", "GitHalo Tester"]);
        run_git(&root, &["config", "user.email", "tester@githalo.dev"]);
        fs::write(root.join("a.txt"), "hello\n").unwrap();
        run_git(&root, &["add", "a.txt"]);
        run_git(&root, &["commit", "-m", "initial"]);

        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.clone(),
            path_revision: 1,
        };

        // Modify a.txt + add two untracked files (one to commit, one to ignore)
        fs::write(root.join("a.txt"), "hello world\n").unwrap();
        fs::create_dir_all(root.join("docs/sub")).unwrap();
        fs::write(root.join("docs/sub/note.md"), "# Note\n").unwrap();
        fs::write(root.join("scratch.log"), "temp\n").unwrap();

        let snap = changes(&target).unwrap();
        assert!(snap.staged.is_empty());
        assert_eq!(snap.unstaged.len(), 3);

        // Batch stage two files
        let staged_count = batch_stage_paths(
            &target,
            &snap,
            &[PathBuf::from("a.txt"), PathBuf::from("docs/sub/note.md")],
        )
        .unwrap();
        assert_eq!(staged_count, 2);

        let snap2 = changes(&target).unwrap();
        assert_eq!(snap2.staged.len(), 2);

        // Batch unstage one file
        let unstaged_count =
            batch_unstage_paths(&target, &snap2, &[PathBuf::from("docs/sub/note.md")]).unwrap();
        assert_eq!(unstaged_count, 1);

        let snap3 = changes(&target).unwrap();
        assert_eq!(snap3.staged.len(), 1);
        assert_eq!(snap3.staged[0].path, PathBuf::from("a.txt"));

        // Add scratch.log to .gitignore (idempotent deduplication)
        assert_eq!(
            add_to_gitignore(&target, &[PathBuf::from("scratch.log")]).unwrap(),
            1
        );
        assert_eq!(
            add_to_gitignore(&target, &[PathBuf::from("scratch.log")]).unwrap(),
            0
        );
        assert!(
            fs::read_to_string(root.join(".gitignore"))
                .unwrap()
                .contains("scratch.log")
        );

        // Quick commit staged changes with sign-off
        let snap4 = changes(&target).unwrap();
        let oid = quick_commit_staged(
            &target,
            &snap4,
            "feat: update greeting",
            CommitOptions {
                sign_off: true,
                no_verify: true,
            },
        )
        .unwrap();
        assert!(oid.len() >= 40);
        let msg = String::from_utf8_lossy(
            &Command::new("git")
                .current_dir(&root)
                .args(["log", "-1", "--pretty=%B"])
                .git_output()
                .unwrap()
                .stdout,
        )
        .into_owned();
        assert!(msg.contains("feat: update greeting"));
        assert!(msg.contains("Signed-off-by: GitHalo Tester <tester@githalo.dev>"));
    }

    #[test]
    fn ignore_whitespace_hides_space_only_working_diff_and_guards_hunk_ops() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        run_git(&root, &["init", "-b", "main"]);
        run_git(&root, &["config", "user.name", "GitHalo Tester"]);
        run_git(&root, &["config", "user.email", "tester@githalo.dev"]);
        fs::write(root.join("a.txt"), "hello world\n").unwrap();
        run_git(&root, &["add", "a.txt"]);
        run_git(&root, &["commit", "-m", "initial"]);

        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: root.clone(),
            path_revision: 1,
        };

        // 仅添加缩进与行尾空格
        fs::write(root.join("a.txt"), "   hello   world  \n").unwrap();
        let snap = changes(&target).unwrap();
        let file = &snap.unstaged[0];

        let normal =
            diff_with_options(&snap, DiffSide::Unstaged, file, DiffQueryOptions::default())
                .unwrap();
        assert!(!normal.ignore_whitespace);
        assert!(!normal.text.trim().is_empty());

        let ignored = diff_with_options(
            &snap,
            DiffSide::Unstaged,
            file,
            DiffQueryOptions {
                full_context: false,
                ignore_whitespace: true,
            },
        )
        .unwrap();
        assert!(ignored.ignore_whitespace);
        assert!(ignored.text.trim().is_empty());

        // 开启忽略空白时拒绝块级局部暂存，但整文件暂存仍可正常工作。
        let block_err = apply_diff_block_to_index(&target, &ignored, 0, false).unwrap_err();
        assert!(block_err.contains("Ignore Whitespace"));
        update_index(&target, &ignored, &[]).unwrap();
        let after = changes(&target).unwrap();
        assert_eq!(after.staged.len(), 1);
    }
}
