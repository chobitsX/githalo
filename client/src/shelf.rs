//! Patch-based Shelf storage under `<git-common-dir>/githalo-shelf`: shelve selected files
//! without touching `refs/stash`, preview per-file diffs, unshelve, and delete entries.

use crate::diff_text::DiffEncoding;
use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    git::{self, WorktreeIdentity, checked, failure, os_string, run, worktree_identity},
    staging::{self, ChangeKind, ChangesHead},
    worktree::WorktreeTarget,
};

const SHELF_DIR: &str = "githalo-shelf";
const META_FILE: &str = "meta.txt";
const PATCH_FILE: &str = "changes.patch";
const FILES_FILE: &str = "files.txt";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShelfFile {
    pub path: PathBuf,
    pub status: String,
    pub patch_file: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShelfEntry {
    pub id: String,
    pub name: String,
    pub created_at_secs: u64,
    pub branch: String,
    pub base_oid: String,
    pub files: Vec<ShelfFile>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShelfSnapshot {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    common_dir: PathBuf,
    entries: Vec<ShelfEntry>,
}

impl ShelfSnapshot {
    pub fn worktree(&self) -> &WorktreeTarget {
        &self.worktree
    }

    pub fn entries(&self) -> &[ShelfEntry] {
        &self.entries
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UnshelveOutcome {
    Restored { kept: bool },
}

/// Read all shelved patch bundles stored for the repository containing `target`.
pub fn list_shelves(target: &WorktreeTarget) -> Result<ShelfSnapshot, String> {
    let checkout = Checkout::read(target)?;
    let root = checkout.shelf_root();
    let mut entries = Vec::new();
    if root.is_dir() {
        let dir_entries =
            fs::read_dir(&root).map_err(|e| tr_format!(ShelfFailedReadShelfDirectory, e))?;
        for item in dir_entries {
            let Ok(item) = item else { continue };
            let path = item.path();
            if !path.is_dir() {
                continue;
            }
            if let Ok(entry) = read_entry(&path) {
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| {
        b.created_at_secs
            .cmp(&a.created_at_secs)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(ShelfSnapshot {
        worktree: target.clone(),
        identity: checkout.identity,
        common_dir: checkout.common_dir,
        entries,
    })
}

/// Shelve the selected `paths` (or all current non-conflicted changed paths if `paths` is empty)
/// into a patch bundle under `<git-common-dir>/githalo-shelf` without modifying `refs/stash`.
pub fn shelve_files(
    target: &WorktreeTarget,
    name: &str,
    paths: &[PathBuf],
    keep_local: bool,
) -> Result<ShelfEntry, String> {
    let checkout = Checkout::read(target)?;
    let snapshot = staging::changes(target)?;
    let mut candidates: Vec<(PathBuf, Option<PathBuf>, String, bool)> = Vec::new();

    let requested: Vec<PathBuf> = if paths.is_empty() {
        let mut all = Vec::new();
        for f in snapshot.staged.iter().chain(snapshot.unstaged.iter()) {
            if matches!(f.kind, ChangeKind::Conflicted(_)) {
                return Err(tr!(SHELF_RESOLVE_CONFLICTS_BEFORE_SHELVING_CHANGES).into());
            }
            if !all.contains(&f.path) {
                all.push(f.path.clone());
            }
        }
        all
    } else {
        for p in paths {
            verify_relative_path(p)?;
        }
        paths.to_vec()
    };

    if requested.is_empty() {
        return Err(tr!(SHELF_NO_LOCAL_CHANGES_SHELVE).into());
    }

    for path in &requested {
        let staged = snapshot.staged.iter().find(|f| &f.path == path);
        let unstaged = snapshot.unstaged.iter().find(|f| &f.path == path);
        if staged.is_none() && unstaged.is_none() {
            return Err(tr_format!(
                ShelfFileHasNoChangesShelve,
                path = path.display()
            ));
        }
        if staged.is_some_and(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            || unstaged.is_some_and(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
        {
            return Err(tr_format!(
                ShelfResolveConflictsBeforeShelving,
                path = path.display()
            ));
        }
        let unborn_mixed = snapshot.head.oid.is_none() && staged.is_some() && unstaged.is_some();
        if unborn_mixed && !keep_local {
            return Err(tr_format!(
                ShelfHasDifferentStagedUnstagedVersionsBeforeFirst,
                path = path.display()
            ));
        }
        let is_untracked =
            staged.is_none() && unstaged.is_some_and(|f| matches!(f.kind, ChangeKind::Untracked));
        let prev_path = staged
            .and_then(|f| f.previous_path.clone())
            .or_else(|| unstaged.and_then(|f| f.previous_path.clone()));
        let status = if is_untracked {
            "U".to_owned()
        } else {
            let kind = staged.or(unstaged).map(|f| &f.kind);
            match kind {
                Some(ChangeKind::Added) => "A",
                Some(ChangeKind::Deleted) => "D",
                Some(ChangeKind::Renamed) => "R",
                Some(ChangeKind::Copied) => "C",
                _ => "M",
            }
            .to_owned()
        };
        candidates.push((
            path.clone(),
            prev_path,
            status,
            is_untracked || unborn_mixed,
        ));
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let id = format!("shelf-{}-{}", now.as_secs(), now.subsec_nanos());
    let shelf_dir = checkout.shelf_root().join(&id);
    fs::create_dir_all(&shelf_dir).map_err(|e| tr_format!(ShelfFailedCreateShelfDirectory, e))?;

    let mut combined_patch = Vec::new();
    let mut files = Vec::new();

    for (index, (path, prev_path, status, is_untracked)) in candidates.iter().enumerate() {
        let patch = match checkout.build_file_patch(
            &snapshot.head,
            path,
            prev_path.as_deref(),
            *is_untracked,
        ) {
            Ok(patch) => patch,
            Err(error) => {
                let _ = fs::remove_dir_all(&shelf_dir);
                return Err(error);
            }
        };
        if patch.is_empty() {
            let _ = fs::remove_dir_all(&shelf_dir);
            return Err(tr_format!(
                ShelfFileProducedNoPatchSave,
                path = path.display()
            ));
        }
        let patch_name = format!("file-{index}.patch");
        if let Err(e) = fs::write(shelf_dir.join(&patch_name), &patch) {
            let _ = fs::remove_dir_all(&shelf_dir);
            return Err(tr_format!(CommonFailedWritePatchFile, e));
        }
        combined_patch.extend_from_slice(&patch);
        if !combined_patch.ends_with(b"\n") {
            combined_patch.push(b'\n');
        }
        files.push(ShelfFile {
            path: path.clone(),
            status: status.clone(),
            patch_file: patch_name,
        });
    }

    let branch = snapshot
        .head
        .branch_ref
        .as_deref()
        .map(|r| {
            let s = r.to_string_lossy();
            s.strip_prefix("refs/heads/").unwrap_or(&s).to_owned()
        })
        .unwrap_or_else(|| tr!(COMMON_DETACHED_HEAD).to_owned());
    let base_oid = snapshot.head.oid.clone().unwrap_or_default();
    let title = if name.trim().is_empty() {
        tr_format!(ShelfShelvedChangesFiles, count = files.len(), branch)
    } else {
        name.trim().lines().next().unwrap_or("Shelf").to_owned()
    };

    let entry = ShelfEntry {
        id: id.clone(),
        name: title,
        created_at_secs: now.as_secs(),
        branch,
        base_oid,
        files,
    };

    if let Err(e) = write_entry_files(&shelf_dir, &entry, &combined_patch) {
        let _ = fs::remove_dir_all(&shelf_dir);
        return Err(e);
    }

    if !keep_local {
        for (path, prev_path, _, is_untracked) in &candidates {
            if let Err(err) = checkout.revert_shelved_path(
                &snapshot.head,
                path,
                prev_path.as_deref(),
                *is_untracked,
            ) {
                return Err(tr_format!(
                    ShelfPatchSavedShelfButLocalFileCould,
                    name = entry.name,
                    path = path.display(),
                    err
                ));
            }
        }
    }

    Ok(entry)
}

/// Read the stored unified diff preview for a single file inside a Shelf entry.
pub fn file_diff(
    target: &WorktreeTarget,
    entry: &ShelfEntry,
    file: &ShelfFile,
) -> Result<String, String> {
    verify_single_component(&entry.id, "Shelf ID")?;
    verify_single_component(&file.patch_file, tr!(SHELF_PATCH_FILENAME))?;
    let checkout = Checkout::read(target)?;
    let patch_path = checkout.shelf_root().join(&entry.id).join(&file.patch_file);
    let data = fs::read(&patch_path).map_err(|e| tr_format!(ShelfFailedReadShelfPatch, e))?;
    let limit = 512 * 1024;
    if data.len() > limit {
        let bytes = DiffEncoding::Auto.complete_prefix(&data[..limit]);
        let mut text = DiffEncoding::Auto.decode(bytes).into_owned();
        text.extend(crate::diff_apply::truncation_notice(false));
        Ok(text)
    } else {
        Ok(DiffEncoding::Auto.decode(&data).into_owned())
    }
}

/// Apply a shelved patch bundle back into `target`. Removes the entry on success unless `keep_entry` is true.
pub fn unshelve(
    snapshot: &ShelfSnapshot,
    entry: &ShelfEntry,
    keep_entry: bool,
) -> Result<UnshelveOutcome, String> {
    restore_patch_files(snapshot, entry, None, keep_entry)
}

/// Restore checked files in manifest order. A partial restore always keeps the complete shelf.
pub fn unshelve_files(
    snapshot: &ShelfSnapshot,
    entry: &ShelfEntry,
    paths: &[PathBuf],
    keep_entry: bool,
) -> Result<UnshelveOutcome, String> {
    restore_patch_files(snapshot, entry, Some(paths), keep_entry)
}

fn restore_patch_files(
    snapshot: &ShelfSnapshot,
    entry: &ShelfEntry,
    paths: Option<&[PathBuf]>,
    keep_entry: bool,
) -> Result<UnshelveOutcome, String> {
    verify_single_component(&entry.id, "Shelf ID")?;
    let checkout = Checkout::read(&snapshot.worktree)?;
    if checkout.identity != snapshot.identity || checkout.common_dir != snapshot.common_dir {
        return Err(tr!(SHELF_WORKTREE_CHANGED_REFRESH_SHELF_LIST).into());
    }
    let dir = checkout.shelf_root().join(&entry.id);
    if fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(tr!(SHELF_INVALID_SHELF_DIRECTORY_SYMBOLIC_LINKS_ARE_NOT_ALLOWED).into());
    }
    if !snapshot.entries.contains(entry) || read_entry(&dir)? != *entry {
        return Err(tr!(SHELF_ENTRY_CHANGED_REFRESH_SELECT_FILES_AGAIN).into());
    }
    let selected = paths.map(|paths| paths.iter().collect::<std::collections::BTreeSet<_>>());
    let partial = if let Some(selected) = &selected {
        let matched = entry
            .files
            .iter()
            .filter(|file| selected.contains(&file.path))
            .count();
        if matched == 0 || matched != selected.len() {
            return Err(tr!(SHELF_CHOOSE_VALID_FILES_SHELF_ENTRY).into());
        }
        matched < entry.files.len()
    } else {
        false
    };
    let keep_entry = keep_entry || partial;
    let patch = if partial {
        let mut bytes = Vec::new();
        for file in entry.files.iter().filter(|f| {
            selected
                .as_ref()
                .is_some_and(|paths| paths.contains(&f.path))
        }) {
            verify_single_component(&file.patch_file, tr!(SHELF_PATCH_FILENAME))?;
            bytes.extend(
                fs::read(dir.join(&file.patch_file))
                    .map_err(|e| tr_format!(ShelfFailedReadSelectedPatch, e))?,
            );
            if !bytes.ends_with(b"\n") {
                bytes.push(b'\n');
            }
        }
        bytes
    } else {
        fs::read(dir.join(PATCH_FILE)).map_err(|e| tr_format!(ShelfFailedReadShelfPatch, e))?
    };
    let output = run_input(
        checkout
            .write_command()
            .args(["apply", "--3way", "--whitespace=nowarn", "-"]),
        &patch,
    )?;
    if !output.status.success() {
        return Err(tr_format!(
            ShelfFailedRestoreShelfEntryOriginalEntryWasKept,
            value = operation_details(&output)
        ));
    }
    if !keep_entry {
        fs::remove_dir_all(&dir)
            .map_err(|e| tr_format!(ShelfPatchRestoredWorkingTreeButShelfEntry, e))?;
    }
    Ok(UnshelveOutcome::Restored { kept: keep_entry })
}

/// Delete a stored Shelf entry.
pub fn delete_shelf(snapshot: &ShelfSnapshot, entry: &ShelfEntry) -> Result<(), String> {
    verify_single_component(&entry.id, "Shelf ID")?;
    let checkout = Checkout::read(&snapshot.worktree)?;
    if checkout.identity != snapshot.identity || checkout.common_dir != snapshot.common_dir {
        return Err(tr!(SHELF_WORKTREE_CHANGED_REFRESH_SHELF_LIST).into());
    }
    let dir = checkout.shelf_root().join(&entry.id);
    let meta = fs::symlink_metadata(&dir)
        .map_err(|_| tr!(SHELF_SELECTED_SHELF_ENTRY_NO_LONGER_EXISTS_REFRESH_LIST).to_owned())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(tr!(SHELF_SELECTED_SHELF_ENTRY_INVALID_OR_MISSING_REFRESH_LIST).into());
    }
    fs::remove_dir_all(&dir).map_err(|e| tr_format!(ShelfFailedDeleteShelfEntry, e))
}

struct Checkout {
    worktree: WorktreeTarget,
    identity: WorktreeIdentity,
    common_dir: PathBuf,
}

impl Checkout {
    fn read(target: &WorktreeTarget) -> Result<Self, String> {
        let identity = worktree_identity(&target.root)?;
        let common_dir = git::common_dir(&target.root)?;
        Ok(Self {
            worktree: target.clone(),
            identity,
            common_dir,
        })
    }

    fn shelf_root(&self) -> PathBuf {
        self.common_dir.join(SHELF_DIR)
    }

    fn command(&self) -> Command {
        let mut cmd = git::worktree_command(&self.worktree.root, &self.identity.git_dir);
        cmd.env("GIT_NO_REPLACE_OBJECTS", "1").env("LC_ALL", "C");
        cmd
    }

    fn write_command(&self) -> Command {
        self.command()
    }

    fn build_file_patch(
        &self,
        head: &ChangesHead,
        path: &Path,
        previous_path: Option<&Path>,
        is_untracked: bool,
    ) -> Result<Vec<u8>, String> {
        if is_untracked {
            let output = run(self
                .command()
                .args([
                    "-c",
                    "diff.suppressBlankEmpty=false",
                    "diff",
                    "--no-index",
                    "--binary",
                    "--no-color",
                    "--no-ext-diff",
                    "--src-prefix=a/",
                    "--dst-prefix=b/",
                    "--",
                    "/dev/null",
                ])
                .arg(path))?;
            // `git diff --no-index` returns exit code 1 when files differ.
            if matches!(output.status.code(), Some(0 | 1)) {
                return Ok(output.stdout);
            }
            return Err(failure(
                tr!(SHELF_FAILED_CREATE_SHELF_PATCH_UNTRACKED_FILES),
                &output,
            ));
        }

        let mut cmd = self.command();
        cmd.args([
            "-c",
            "diff.suppressBlankEmpty=false",
            "diff",
            "--binary",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ]);
        if let Some(oid) = &head.oid {
            cmd.arg(oid);
        } else {
            cmd.arg("--cached");
        }
        cmd.arg("--").arg(path);
        if let Some(prev) = previous_path {
            cmd.arg(prev);
        }
        let output = checked(&mut cmd, tr!(SHELF_FAILED_CREATE_SHELF_PATCH))?;
        if !output.is_empty() {
            return Ok(output);
        }
        // Fallback for unborn branch unstaged or staged-only edge cases
        let mut fallback = self.command();
        fallback
            .args([
                "-c",
                "diff.suppressBlankEmpty=false",
                "diff",
                "--cached",
                "--binary",
                "--no-color",
                "--no-ext-diff",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--",
            ])
            .arg(path);
        if let Some(prev) = previous_path {
            fallback.arg(prev);
        }
        checked(&mut fallback, tr!(SHELF_FAILED_CREATE_SHELF_PATCH))
    }

    fn path_exists_in_head(&self, head: &ChangesHead, path: &Path) -> Result<bool, String> {
        let Some(oid) = head.oid.as_deref() else {
            return Ok(false);
        };
        let output = checked(
            self.command().args(["ls-tree", "-z", oid, "--"]).arg(path),
            tr!(COMMON_FAILED_INSPECT_FILE_HEAD),
        )?;
        Ok(!output.is_empty())
    }

    fn revert_shelved_path(
        &self,
        head: &ChangesHead,
        path: &Path,
        previous_path: Option<&Path>,
        is_untracked: bool,
    ) -> Result<(), String> {
        if is_untracked {
            let full = self.worktree.root.join(path);
            let meta = fs::symlink_metadata(&full).map_err(|e| {
                tr_format!(ShelfCannotAccessUntrackedFile, path = path.display(), e)
            })?;
            if meta.file_type().is_symlink() {
                fs::remove_file(&full).map_err(|e| {
                    tr_format!(
                        ShelfFailedRemoveUntrackedSymbolicLink,
                        path = path.display(),
                        e
                    )
                })?;
            } else if meta.is_dir() {
                if contains_nested_git(&full) {
                    return Err(tr!(
                        SHELF_UNTRACKED_FOLDER_CONTAINS_NESTED_GIT_REPOSITORY_AUTOMATIC
                    )
                    .into());
                }
                fs::remove_dir_all(&full).map_err(|e| {
                    tr_format!(ShelfFailedRemoveUntrackedFolder, path = path.display(), e)
                })?;
            } else {
                fs::remove_file(&full).map_err(|e| {
                    tr_format!(ShelfFailedRemoveUntrackedFile, path = path.display(), e)
                })?;
            }
            return Ok(());
        }
        if self.path_exists_in_head(head, path)?
            && let Some(oid) = head.oid.as_deref()
        {
            checked(
                self.write_command()
                    .args(["restore", "--staged", "--worktree"])
                    .arg(format!("--source={oid}"))
                    .arg("--")
                    .arg(path),
                tr!(SHELF_FAILED_RESTORE_SHELVED_TRACKED_FILE),
            )?;
        } else {
            checked(
                self.write_command()
                    .args(["rm", "--force", "--quiet", "--"])
                    .arg(path),
                tr!(SHELF_FAILED_REMOVE_NEWLY_ADDED_SHELVED_FILE),
            )?;
        }
        if let Some(prev) = previous_path
            && self.path_exists_in_head(head, prev)?
            && let Some(oid) = head.oid.as_deref()
        {
            checked(
                self.write_command()
                    .args(["restore", "--staged", "--worktree"])
                    .arg(format!("--source={oid}"))
                    .arg("--")
                    .arg(prev),
                tr!(SHELF_FAILED_RESTORE_ORIGINAL_FILE_BEFORE_RENAME),
            )?;
        }
        Ok(())
    }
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

fn write_entry_files(dir: &Path, entry: &ShelfEntry, combined_patch: &[u8]) -> Result<(), String> {
    fs::write(dir.join(PATCH_FILE), combined_patch)
        .map_err(|e| tr_format!(ShelfFailedWriteCombinedPatch, e))?;

    let mut files_buf = Vec::new();
    for f in &entry.files {
        files_buf.extend_from_slice(f.status.as_bytes());
        files_buf.push(0);
        files_buf.extend_from_slice(f.patch_file.as_bytes());
        files_buf.push(0);
        files_buf.extend_from_slice(f.path.as_os_str().as_encoded_bytes());
        files_buf.push(0);
    }
    fs::write(dir.join(FILES_FILE), files_buf)
        .map_err(|e| tr_format!(ShelfFailedWriteFileList, e))?;

    let meta = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        entry.id, entry.created_at_secs, entry.branch, entry.base_oid, entry.name
    );
    fs::write(dir.join(META_FILE), meta)
        .map_err(|e| tr_format!(ShelfFailedWriteShelfMetadata, e))?;
    Ok(())
}

fn read_entry(dir: &Path) -> Result<ShelfEntry, String> {
    let expected_id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(tr!(SHELF_INVALID_SHELF_DIRECTORY_NAME))?;
    verify_single_component(expected_id, "Shelf ID")?;
    let meta = fs::read_to_string(dir.join(META_FILE)).map_err(|e| e.to_string())?;
    let mut lines = meta.lines();
    let id = lines.next().ok_or(tr!(SHELF_MISSING_ID))?.to_owned();
    verify_single_component(&id, "Shelf ID")?;
    if id != expected_id {
        return Err(tr!(SHELF_ENTRY_ID_DOES_NOT_MATCH_ITS).into());
    }
    let created_at_secs: u64 = lines
        .next()
        .ok_or(tr!(SHELF_MISSING_TIMESTAMP))?
        .parse()
        .map_err(|_| tr!(SHELF_INVALID_TIMESTAMP))?;
    let branch = lines.next().ok_or(tr!(SHELF_MISSING_BRANCH))?.to_owned();
    let base_oid = lines.next().ok_or(tr!(SHELF_MISSING_BASE))?.to_owned();
    let name = lines.next().unwrap_or("Shelf").to_owned();

    let raw_files = fs::read(dir.join(FILES_FILE)).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut iter = raw_files
        .strip_suffix(b"\0")
        .unwrap_or(&raw_files)
        .split(|&b| b == 0);
    if !raw_files.is_empty() {
        while let Some(status) = iter.next() {
            let patch_file = iter.next().ok_or(tr!(SHELF_MISSING_PATCH_NAME))?;
            let path = iter.next().ok_or(tr!(SHELF_MISSING_FILE_PATH))?;
            let patch_name = String::from_utf8_lossy(patch_file).into_owned();
            verify_single_component(&patch_name, tr!(SHELF_PATCH_FILENAME))?;
            files.push(ShelfFile {
                status: String::from_utf8_lossy(status).into_owned(),
                patch_file: patch_name,
                path: PathBuf::from(os_string(path)?),
            });
        }
    }
    Ok(ShelfEntry {
        id,
        name,
        created_at_secs,
        branch,
        base_oid,
        files,
    })
}

fn verify_single_component(name: &str, label: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(tr_format!(ShelfInvalid, label));
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(tr_format!(ShelfInvalid, label)),
    }
}

fn verify_relative_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(tr!(COMMON_FILE_PATH_EMPTY).into());
    }
    for component in path.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(tr!(COMMON_FILE_PATH_MUST_BE_INSIDE_WORKTREE).into());
        }
    }
    Ok(())
}

fn run_input(command: &mut Command, input: &[u8]) -> Result<Output, String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .map_err(|e| tr_format!(ShelfFailedStartGit, e))?;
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
        .map_err(|e| tr_format!(ShelfErrorWaitingGitFinish, e))?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn operation_details(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_owned();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.trim().to_owned()
}
