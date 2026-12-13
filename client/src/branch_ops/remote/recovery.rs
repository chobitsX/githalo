use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use std::ffi::OsStr;
use std::hash::{DefaultHasher, Hasher};
use std::io::Read;
use std::process::{Command, Stdio};

use super::super::operation_failure;
use super::{
    RemotePreview, WorktreeState, branch_key, branch_name, command_config, use_stored_history,
};
use crate::git::{checked, commit_oid, failure, run};

pub(super) fn fast_forward(preview: &RemotePreview, oid: &str) -> Result<String, String> {
    let state = &preview.state;
    let old = preview.head_oid();
    state.verify()?;
    let before = LocalChanges::read(state, old)?;
    let mut command = state.command();
    let name = branch_name(preview.branch_ref())?;
    let merge_options = branch_key(&name, ".mergeoptions");
    command_config(
        &mut command,
        &[
            (&merge_options, OsStr::new("")),
            (OsStr::new("submodule.recurse"), OsStr::new("false")),
        ],
    );
    use_stored_history(&mut command);
    state.verify()?;
    let output = run(command.args([
        "merge",
        "--ff-only",
        "--no-autostash",
        "--no-overwrite-ignore",
        "--",
        oid,
    ]))?;
    if output.status.success() {
        return commit_oid(&state.target.root, preview.branch_ref());
    }
    let reason = operation_failure(tr!(RECOVERY_FAST_FORWARD_PULL_FAILED), &output);
    let report = match recover(state, old, oid, &before) {
        Ok(false) => reason,
        Ok(true) => tr_format!(RecoveryRestoredIndexWorkingTreeTheirPrePull, reason, old),
        Err(error) => {
            let status = describe_unrestored(state, old, &before);
            tr_format!(
                RecoveryLeftCurrentStateIntactOriginalHeadPullTarget,
                reason,
                status,
                error,
                old,
                oid
            )
        }
    };
    Err(report)
}

fn recover(
    state: &WorktreeState,
    old: &str,
    incoming: &str,
    before: &LocalChanges,
) -> Result<bool, String> {
    state.verify()?;
    if LocalChanges::read(state, old)? == *before {
        return Ok(false);
    }
    let mut ancestry = state.command();
    use_stored_history(&mut ancestry);
    checked(
        ancestry.args(["merge-base", "--is-ancestor", old, incoming]),
        tr!(RECOVERY_FAILED_VERIFY_WHICH_CHANGES_CAME_FAST_FORWARD),
    )?;
    // A rejected ref transaction can leave the checkout at the incoming tree.
    // Only invert this transition if both comparisons show the original edits.
    if LocalChanges::read(state, incoming)? != *before {
        return Err(tr!(RECOVERY_INDEX_OR_WORKING_TREE_CONTAINS_CHANGES_UNRELATED).into());
    }
    state.verify()?;
    let mut rollback = state.command();
    use_stored_history(&mut rollback);
    // Git takes the real index lock and refuses to overwrite conflicting
    // worktree edits or untracked files. Only the checkout is rolled back.
    checked(
        rollback.args([
            "-c",
            "submodule.recurse=false",
            "read-tree",
            "-m",
            "-u",
            incoming,
            old,
        ]),
        tr!(RECOVERY_FAILED_SAFELY_RESTORE_INDEX_WORKING_TREE_THEIR),
    )?;
    state.verify()?;
    if LocalChanges::read(state, old)? != *before {
        return Err(tr!(RECOVERY_LOCAL_CHANGES_REMAIN_AFTER_ROLLBACK).into());
    }
    Ok(true)
}

fn describe_unrestored(state: &WorktreeState, old: &str, before: &LocalChanges) -> String {
    let current = match state.reread() {
        Ok(current) => current,
        Err(reason) => {
            return tr_format!(RecoveryFailedVerifyHeadIndexWorkingTree, reason);
        }
    };
    let branch = current
        .branch_ref
        .as_deref()
        .unwrap_or_else(|| OsStr::new(tr!(COMMON_DETACHED_HEAD)));
    let oid = current
        .head_oid
        .as_deref()
        .unwrap_or(tr!(RECOVERY_NO_COMMITS));
    let head = tr_format!(RecoveryActualHead, oid, branch = branch.to_string_lossy());
    match LocalChanges::read(&current, old) {
        Ok(after) => {
            let index = if after.index == before.index {
                tr!(RECOVERY_INDEX_UNCHANGED)
            } else {
                tr!(RECOVERY_INDEX_CHANGED)
            };
            let worktree = if after.worktree == before.worktree {
                tr!(RECOVERY_TRACKED_FILES_UNCHANGED)
            } else {
                tr!(RECOVERY_TRACKED_FILES_CHANGED)
            };
            tr_format!(RecoveryHeadIndexWorktree, head, index, worktree)
        }
        Err(reason) => tr_format!(RecoveryFailedVerifyIndexWorkingTree, head, reason),
    }
}

#[derive(Eq, PartialEq)]
struct LocalChanges {
    index: (u64, u64),
    worktree: (u64, u64),
}

impl LocalChanges {
    fn read(state: &WorktreeState, tree: &str) -> Result<Self, String> {
        let mut index = diff_command(state);
        let mut worktree = diff_command(state);
        Ok(Self {
            index: fingerprint(index.args(["--cached", "--raw", "--no-abbrev", "-z", tree, "--"]))?,
            worktree: fingerprint(worktree.args(["--full-index", "--patch", tree, "--"]))?,
        })
    }
}

fn diff_command(state: &WorktreeState) -> Command {
    let mut command = state.command();
    use_stored_history(&mut command);
    command.args([
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--ignore-submodules=none",
        "--submodule=short",
    ]);
    command
}

fn fingerprint(command: &mut Command) -> Result<(u64, u64), String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .git_spawn()
        .map_err(|error| tr_format!(RecoveryFailedVerifyLocalChanges, error))?;
    let mut stdout = child.stdout.take().expect("piped Git output");
    let (signature, output) = std::thread::scope(|scope| {
        let reader = scope.spawn(move || -> std::io::Result<_> {
            let mut hasher = DefaultHasher::new();
            let mut length = 0;
            let mut bytes = Vec::with_capacity(8192);
            loop {
                bytes.clear();
                let count = stdout.by_ref().take(8192).read_to_end(&mut bytes)?;
                if count == 0 {
                    return Ok((hasher.finish(), length));
                }
                length += count as u64;
                hasher.write(&bytes);
            }
        });
        let output = child.wait_with_output();
        (reader.join().expect("Git diff reader"), output)
    });
    let output = output.map_err(|error| tr_format!(RecoveryFailedVerifyLocalChanges, error))?;
    if !output.status.success() {
        return Err(failure(
            tr!(RECOVERY_FAILED_VERIFY_LOCAL_CHANGES_RECOVERY),
            &output,
        ));
    }
    signature.map_err(|error| tr_format!(RecoveryFailedVerifyLocalChanges, error))
}
