//! Save the selected checkout, preserving local files while Git cleans up.

use crate::tr;
use crate::tr_format;
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Seek, Write},
    path::Path,
    process::Stdio,
};

use crate::git::{self, checked, os_string, run};

use super::{
    CheckoutIdentity, StashEntry, StashSaveOptions, StashSaveOutcome, StashSnapshot,
    ensure_direct_stash, obstructions, operation_failure, read_entries, with_conflicts,
};

pub fn save_stash(
    snapshot: &StashSnapshot,
    options: &StashSaveOptions,
) -> Result<StashSaveOutcome, String> {
    let identity = &snapshot.identity;
    let head = snapshot
        .head_oid()
        .ok_or(tr!(STASH_SAVE_CANNOT_STASH_CHANGES_BEFORE_FIRST_COMMIT))?;
    if options.message.contains('\0') {
        return Err(tr!(STASH_SAVE_STASH_MESSAGE_CONTAINS_NULL_BYTE).into());
    }
    identity.verify_head(&snapshot.head)?;
    ensure_direct_stash(identity)?;
    let empty_index =
        (!options.include_untracked || options.keep_index) && index_is_empty(identity)?;
    if options.keep_index && !empty_index {
        verify_keep_index(identity)?;
    }
    let before = read_entries(identity)?;
    let mut command = identity.command();
    command.args(["stash", "push"]);
    if !options.message.trim().is_empty() {
        command.arg("--message").arg(&options.message);
    }
    if options.include_untracked {
        command.arg("--include-untracked");
    }
    if options.keep_index {
        command.arg("--keep-index");
    }
    if !options.include_untracked && empty_index {
        // Git rejects a pathspec when there are no index entries to match.
        // Verify every path the native whole-tree form could write first.
        verify_empty_index_paths(identity, head)?;
        if !index_is_empty(identity)? {
            return Err(tr!(STASH_SAVE_INDEX_CHANGED_BEFORE_SAVING_REFRESH_TRY_AGAIN).into());
        }
        command.env_remove("GIT_LITERAL_PATHSPECS");
    } else {
        // The pathspec form removes saved changes with a reverse patch,
        // which refuses to overwrite files obstructing restoration of HEAD.
        command.args(["--", "."]);
    }
    identity.verify_head(&snapshot.head)?;
    let output = run(&mut command)?;
    if output.status.success() && output.stdout.trim_ascii_end() == b"No local changes to save" {
        return Ok(StashSaveOutcome::NoChanges);
    }
    let saved_description = saved_description(&output.stdout);
    let saved = saved_description.as_ref().and_then(|description| {
        identify_saved_entry(&before, read_entries(identity).ok()?, head, description)
    });
    if output.status.success()
        && options.keep_index
        && empty_index
        && let Some(entry) = &saved
    {
        // Some versions of Git skip keep-index checkout for an empty tree.
        restore_saved_index(snapshot, entry).map_err(|error| {
            tr_format!(
                StashSaveSavedStashFailedPreserveOriginalIndex,
                oid = entry.oid,
                error
            )
        })?;
    }
    let recovered = if !output.status.success()
        && output.stderr.trim_ascii()
            == b"error: No valid patches in input (allow with \"--allow-empty\")"
        && let Some(entry) = &saved
    {
        finish_empty_reverse_patch(snapshot, entry, options.keep_index).map_err(|error| {
            tr_format!(
                StashSaveSavedStashGitCouldNotFinishProcessing,
                oid = entry.oid,
                error
            )
        })?
    } else {
        false
    };
    if !output.status.success() && !recovered {
        let context = match (&saved, saved_description) {
            (Some(entry), _) => {
                tr_format!(StashSaveSavedStashGitCouldNotCleanWorking, oid = entry.oid)
            }
            (None, Some(_)) => tr!(STASH_SAVE_GIT_REPORTED_SUCCESS_BUT_NEW_STASH_WAS).into(),
            (None, None) => tr!(STASH_SAVE_FAILED_SAVE_STASH).into(),
        };
        return Err(with_conflicts(
            identity,
            operation_failure(&context, &output),
        ));
    }
    if let Err(error) = identity.verify_head(&snapshot.head) {
        return Err(tr_format!(
            StashSaveGitRanStashOperationCheckStashList,
            error
        ));
    }
    saved
        .map(|entry| StashSaveOutcome::Saved { oid: entry.oid })
        .ok_or_else(|| tr!(STASH_SAVE_FAILED_IDENTIFY_UNIQUE_ENTRY_AFTER_SAVING_REFRESH).into())
}

fn saved_description(output: &[u8]) -> Option<Vec<u8>> {
    let description = output.strip_prefix(b"Saved working directory and index state ")?;
    // Git collapses whitespace before storing the reflog message.
    let fields = description
        .split(|byte| byte.is_ascii_whitespace() || *byte == b'\x0b')
        .filter(|field| !field.is_empty());
    let mut message = Vec::new();
    for field in fields {
        if !message.is_empty() {
            message.push(b' ');
        }
        message.extend_from_slice(field);
    }
    Some(message)
}

fn identify_saved_entry(
    before: &[StashEntry],
    after: Vec<StashEntry>,
    head: &str,
    description: &[u8],
) -> Option<StashEntry> {
    let matches = |entry: &StashEntry| entry.base_oid == head && entry.log.message == description;
    // Git may omit a reflog update when saving an identical object as the tip.
    if before == after && after.first().is_some_and(matches) {
        return after.into_iter().next();
    }
    let mut old_counts = HashMap::new();
    for entry in before.iter().filter(|e| matches(e)) {
        *old_counts.entry((&entry.oid, &entry.log)).or_insert(0usize) += 1;
    }
    let mut candidate: Option<&StashEntry> = None;
    for entry in after.iter().rev().filter(|e| matches(e)) {
        if let Some(count) = old_counts.get_mut(&(&entry.oid, &entry.log))
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        if candidate.is_some_and(|other| other.oid != entry.oid) {
            return None;
        }
        candidate = Some(entry);
    }
    candidate.cloned()
}

fn finish_empty_reverse_patch(
    snapshot: &StashSnapshot,
    entry: &StashEntry,
    keep_index: bool,
) -> Result<bool, String> {
    let identity = &snapshot.identity;
    identity.verify_head(&snapshot.head)?;
    if !diff_matches(identity, "diff-tree", &[&entry.base_oid, &entry.oid])?
        || !diff_matches(identity, "diff", &["--cached", &entry.base_oid])?
        || !diff_matches(identity, "diff", &[&entry.base_oid])?
    {
        return Ok(false);
    }
    if entry.parent_count == 3 {
        let untracked = checked(
            identity
                .command()
                .args(["ls-tree", "-z", &format!("{}^3", entry.oid), "--"]),
            tr!(STASH_SAVE_FAILED_VERIFY_SAVED_UNTRACKED_FILES),
        )?;
        if !untracked.is_empty() {
            return Ok(false);
        }
    }
    if keep_index {
        // Git's reverse patch was empty, so its subsequent keep-index
        // checkout did not run. Restore only the saved staged changes.
        restore_saved_index(snapshot, entry)?;
    }
    Ok(true)
}

fn restore_saved_index(snapshot: &StashSnapshot, entry: &StashEntry) -> Result<(), String> {
    let identity = &snapshot.identity;
    identity.verify_head(&snapshot.head)?;
    let index = format!("{}^2", entry.oid);
    if !diff_matches(identity, "diff", &["--cached", &entry.base_oid])?
        || !diff_matches(identity, "diff", &[&entry.base_oid])?
    {
        // Git 2.43 already keeps an empty index. Accept only the exact
        // requested state and never apply the saved patch a second time.
        if diff_matches(identity, "diff", &["--cached", &index])?
            && diff_matches(identity, "diff", &[&index])?
        {
            return Ok(());
        }
        return Err(tr!(STASH_SAVE_INDEX_OR_WORKING_TREE_CHANGED_CHECK_CURRENT).into());
    }
    let patch = checked(
        identity.command().args([
            "diff-tree",
            "-r",
            "--no-commit-id",
            "--binary",
            "--full-index",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
            &entry.base_oid,
            &index,
            "--",
        ]),
        tr!(STASH_SAVE_FAILED_READ_ORIGINAL_STAGED_CHANGES),
    )?;
    if !patch.is_empty() {
        let mut input = tempfile::tempfile().map_err(staged_patch_error)?;
        input
            .write_all(&patch)
            .and_then(|_| input.rewind())
            .map_err(staged_patch_error)?;
        identity.verify_head(&snapshot.head)?;
        checked(
            identity
                .command()
                .args(["apply", "--index", "--whitespace=nowarn", "-"])
                .stdin(Stdio::from(input)),
            tr!(STASH_SAVE_FAILED_RESTORE_ORIGINAL_STAGED_CHANGES),
        )?;
    }
    Ok(())
}

fn diff_matches(identity: &CheckoutIdentity, command: &str, args: &[&str]) -> Result<bool, String> {
    let output = run(identity
        .command()
        .args([
            command,
            "--quiet",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ])
        .args(args)
        .arg("--"))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(operation_failure(
            tr!(STASH_SAVE_FAILED_VERIFY_CHANGES_AFTER_STASH_CLEANUP),
            &output,
        )),
    }
}

fn staged_patch_error(error: io::Error) -> String {
    tr_format!(StashSaveFailedPrepareOriginalStagedChanges, error)
}

fn verify_keep_index(identity: &CheckoutIdentity) -> Result<(), String> {
    // The keep-index checkout restores missing index paths after the reverse
    // patch. Unlike that patch, checkout may overwrite files in their way.
    verify_assumed_paths(identity)?;
    let deleted = checked(
        identity.command().args([
            "diff-files",
            "--name-only",
            "--diff-filter=D",
            "--ignore-submodules=none",
            "-z",
            "--",
        ]),
        tr!(STASH_SAVE_FAILED_CHECK_PATHS_AFFECTED_KEEP_INDEX),
    )?;
    let root = &identity.worktree.root;
    for path in deleted.split(|&byte| byte == 0).filter(|p| !p.is_empty()) {
        if let Some(obstruction) = obstructions::occupied_path(root, Path::new(&os_string(path)?))?
        {
            return Err(tr_format!(
                StashSaveKeepingIndexWouldOverwriteWorkingTreeMove,
                obstruction = format_args!("{:?}", obstruction)
            ));
        }
    }
    Ok(())
}

fn verify_assumed_paths(identity: &CheckoutIdentity) -> Result<(), String> {
    let flagged = checked(
        identity
            .command()
            .args(["ls-files", "--stage", "-v", "-z", "--"]),
        tr!(STASH_SAVE_FAILED_READ_STAGED_PATH_STATUS),
    )?;
    let mut assumed = flagged
        .split(|&b| b == 0)
        .filter_map(|record| record.strip_prefix(b"h "))
        .peekable();
    if assumed.peek().is_none() {
        return Ok(());
    }
    let unavailable = |error| tr_format!(StashSaveFailedVerifyAssumeUnchangedPaths, error);

    // Keep attribute and index context inside `git_dir` (same filesystem & compatible with `core.splitIndex`).
    let scratch = tempfile::tempdir_in(&identity.git.git_dir).map_err(unavailable)?;
    let index = scratch.path().join("index");
    fs::copy(identity.git.git_dir.join("index"), &index).map_err(unavailable)?;
    let mut input = tempfile::tempfile().map_err(unavailable)?;
    let mut paths = BTreeSet::new();
    for row in assumed {
        let (_, path) = git::split_at_byte(row, b'\t')
            .ok_or(tr!(STASH_SAVE_GIT_RETURNED_INVALID_INDEX_PATH))?;
        paths.insert(path);
        input
            .write_all(row)
            .and_then(|_| input.write_all(&[0]))
            .map_err(unavailable)?;
    }
    input.rewind().map_err(unavailable)?;
    let command = || {
        let mut command = identity.command();
        command
            .env(
                "GIT_INDEX_FILE",
                crate::platform::git_path_for(&identity.worktree.root, &index),
            )
            .args([
                "-c",
                "core.splitIndex=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.ignoreStat=false",
                "-c",
                "core.hooksPath=/dev/null",
            ]);
        command
    };
    checked(
        command()
            .args(["update-index", "-z", "--index-info"])
            .stdin(Stdio::from(input)),
        tr!(STASH_SAVE_FAILED_PREPARE_TEMPORARY_INDEX_VERIFY_ASSUME_UNCHANGED_PATHS),
    )?;
    let changed = checked(
        command().args([
            "diff",
            "--name-only",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "-z",
            "--",
        ]),
        tr!(STASH_SAVE_FAILED_VERIFY_DISK_CONTENTS_ASSUME_UNCHANGED_PATHS),
    )?;
    if let Some(path) = changed.split(|&b| b == 0).find(|path| paths.contains(path)) {
        return Err(tr_format!(
            StashSavePathMarkedAssumeUnchangedDiffersIndexCheck,
            value = format_args!("{:?}", os_string(path)?)
        ));
    }
    Ok(())
}

fn index_is_empty(identity: &CheckoutIdentity) -> Result<bool, String> {
    checked(
        identity
            .command()
            .args(["ls-files", "--cached", "-z", "--"]),
        tr!(STASH_SAVE_FAILED_READ_PATHS_INDEX),
    )
    .map(|paths| paths.is_empty())
}

fn verify_empty_index_paths(identity: &CheckoutIdentity, head: &str) -> Result<(), String> {
    let tracked = checked(
        identity.command().args([
            "ls-tree",
            "--full-tree",
            "--name-only",
            "-r",
            "-z",
            head,
            "--",
        ]),
        tr!(STASH_SAVE_FAILED_READ_FILE_PATHS_CURRENT_COMMIT),
    )?;
    let root = &identity.worktree.root;
    for path in tracked.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        if let Some(obstruction) = obstructions::occupied_path(root, Path::new(&os_string(path)?))?
        {
            return Err(tr_format!(
                StashSaveRestoringBaseEmptyIndexWouldOverwriteMove,
                obstruction = format_args!("{:?}", obstruction)
            ));
        }
    }
    Ok(())
}
