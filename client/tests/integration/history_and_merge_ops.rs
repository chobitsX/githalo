use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use async_channel::Receiver;
use githalo::{
    branch_ops,
    history_ops::{self, ResetMode, RevertAbortOutcome, RevertOptions, RevertOutcome},
    merge_ops::{self, MergeAbortOutcome, MergeMode, MergeOutcome, MergeRelation},
    workspace::{Action, RepoOpAction, Update, Workspace, WorktreeId},
    worktree::WorktreeTarget,
};
use tempfile::TempDir;

fn git_cmd(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Ops Author")
        .env("GIT_AUTHOR_EMAIL", "ops@example.invalid")
        .env("GIT_COMMITTER_NAME", "Ops Committer")
        .env("GIT_COMMITTER_EMAIL", "ops@example.invalid")
        .args(["-C"])
        .arg(root);
    cmd
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = git_cmd(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo(dir: &TempDir, name: &str) -> (WorktreeTarget, PathBuf) {
    let root = dir.path().join(name);
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "--initial-branch=main"]);
    for (k, v) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&root, &["config", "--local", k, v]);
    }
    let root = root.canonicalize().unwrap();
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    (target, root)
}

fn commit_file(root: &Path, path: &str, content: &str, message: &str) -> String {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&full, content).unwrap();
    git(root, &["add", "--", path]);
    git(root, &["commit", "-m", message]);
    git(root, &["rev-parse", "HEAD"])
}

#[test]
fn undo_commit_soft_resets_head_and_keeps_changes_staged() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    let first = commit_file(&root, "a.txt", "v1\n", "first");
    // Root commit cannot be undone.
    assert!(history_ops::undo_last_commit(&target, &first).is_err());

    let second = commit_file(&root, "a.txt", "v2\n", "second commit");
    // Non-HEAD commit cannot be undone.
    assert!(history_ops::undo_last_commit(&target, &first).is_err());

    let outcome = history_ops::undo_last_commit(&target, &second).unwrap();
    assert_eq!(outcome.undone_oid, second);
    assert_eq!(outcome.new_head_oid, first);
    assert_eq!(outcome.undone_subject, "second commit");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), first);
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v2\n");
    assert!(git(&root, &["diff", "--cached"]).contains("+v2"));
    assert!(git(&root, &["diff"]).is_empty());
}

#[test]
fn reset_modes_soft_mixed_hard_and_keep_match_git_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    let c1 = commit_file(&root, "file.txt", "v1\n", "c1");
    let c2 = commit_file(&root, "file.txt", "v2\n", "c2");

    // Soft reset: HEAD -> c1, staged diff still has v2.
    let preview = history_ops::preview_reset(&target, &c1).unwrap();
    assert_eq!(
        history_ops::execute_reset(&preview, ResetMode::Soft).unwrap(),
        c1
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), c1);
    assert!(git(&root, &["diff", "--cached"]).contains("+v2"));

    // Restore to c2, test Mixed reset: HEAD -> c1, index reset, worktree keeps v2.
    git(&root, &["reset", "--hard", &c2]);
    let preview = history_ops::preview_reset(&target, &c1).unwrap();
    assert_eq!(
        history_ops::execute_reset(&preview, ResetMode::Mixed).unwrap(),
        c1
    );
    assert!(git(&root, &["diff", "--cached"]).is_empty());
    assert!(git(&root, &["diff"]).contains("+v2"));

    // Restore to c2, add dirty change, test Hard reset: everything reset to c1.
    git(&root, &["reset", "--hard", &c2]);
    fs::write(root.join("file.txt"), "dirty\n").unwrap();
    let preview = history_ops::preview_reset(&target, &c1).unwrap();
    assert_eq!(preview.dirty_files(), 1);
    assert_eq!(
        history_ops::execute_reset(&preview, ResetMode::Hard).unwrap(),
        c1
    );
    assert_eq!(fs::read_to_string(root.join("file.txt")).unwrap(), "v1\n");
    assert!(git(&root, &["status", "--porcelain"]).is_empty());

    // Restore to c2, edit the same file -> Keep must refuse and preserve local edits.
    git(&root, &["reset", "--hard", &c2]);
    fs::write(root.join("file.txt"), "local keep\n").unwrap();
    let preview = history_ops::preview_reset(&target, &c1).unwrap();
    assert!(history_ops::execute_reset(&preview, ResetMode::Keep).is_err());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), c2);
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "local keep\n"
    );
}

#[test]
fn hard_reset_rejects_a_replacement_at_the_same_path_and_head() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    let reset_to = commit_file(&root, "file.txt", "first\n", "first");
    let head = commit_file(&root, "file.txt", "second\n", "second");
    let preview = history_ops::preview_reset(&target, &reset_to).unwrap();

    git(dir.path(), &["clone", "--local", "repo", "replacement"]);
    let replacement = dir.path().join("replacement");
    fs::write(replacement.join("file.txt"), "uncommitted replacement\n").unwrap();
    fs::rename(&root, dir.path().join("original")).unwrap();
    fs::rename(replacement, &root).unwrap();

    assert!(history_ops::execute_reset(&preview, ResetMode::Hard).is_err());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read_to_string(root.join("file.txt")).unwrap(),
        "uncommitted replacement\n"
    );
}

#[test]
fn revert_clean_and_conflict_continue_and_abort() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    commit_file(&root, "app.txt", "line1\n", "base");
    let add_oid = commit_file(&root, "extra.txt", "added\n", "add extra");

    // Clean revert
    let preview = history_ops::preview_revert(&target, &add_oid).unwrap();
    let outcome = history_ops::execute_revert(&preview, &RevertOptions::default()).unwrap();
    let RevertOutcome::Reverted { new_head_oid } = outcome else {
        panic!("expected Reverted, got {outcome:?}");
    };
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), new_head_oid);
    assert!(!root.join("extra.txt").exists());
    assert_eq!(history_ops::read_revert_state(&target).unwrap(), None);

    // Conflicting revert -> resolve & continue
    let edit1 = commit_file(&root, "app.txt", "v2\n", "edit to v2");
    let edit2 = commit_file(&root, "app.txt", "v3\n", "edit to v3");
    let preview = history_ops::preview_revert(&target, &edit1).unwrap();
    let RevertOutcome::Stopped { status, .. } =
        history_ops::execute_revert(&preview, &RevertOptions::default()).unwrap()
    else {
        panic!("expected revert conflict");
    };
    assert_eq!(status.revert_head(), edit1);
    assert_eq!(status.conflicts(), &[PathBuf::from("app.txt")]);
    assert!(history_ops::continue_revert(&status).is_err());

    fs::write(root.join("app.txt"), "resolved-after-revert\n").unwrap();
    history_ops::mark_revert_resolved(&status, Path::new("app.txt")).unwrap();
    let ready = history_ops::read_revert_state(&target).unwrap().unwrap();
    assert!(ready.conflicts().is_empty());
    let RevertOutcome::Reverted { new_head_oid } = history_ops::continue_revert(&ready).unwrap()
    else {
        panic!("expected Reverted after continue");
    };
    assert_eq!(git(&root, &["rev-parse", "HEAD^"]), edit2);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), new_head_oid);
    assert_eq!(history_ops::read_revert_state(&target).unwrap(), None);

    // Conflicting revert -> abort
    let latest_before_abort = git(&root, &["rev-parse", "HEAD"]);
    let preview = history_ops::preview_revert(&target, &edit1).unwrap();
    let RevertOutcome::Stopped { status, .. } =
        history_ops::execute_revert(&preview, &RevertOptions::default()).unwrap()
    else {
        panic!("expected second revert conflict");
    };
    let RevertAbortOutcome::Aborted { head_oid } = history_ops::abort_revert(&status).unwrap();
    assert_eq!(head_oid, latest_before_abort);
    assert_eq!(history_ops::read_revert_state(&target).unwrap(), None);
}

#[test]
fn tag_create_list_push_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("origin.git");
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "--initial-branch=main"]);

    let (target, root) = init_repo(&dir, "repo");
    let c1 = commit_file(&root, "a.txt", "1\n", "first");
    git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&root, &["push", "-u", "origin", "main"]);

    let light = history_ops::create_tag(&target, &c1, "v0.1.0", None).unwrap();
    assert!(!light.annotated);
    let annotated = history_ops::create_tag(&target, &c1, "v1.0.0", Some("Release 1.0")).unwrap();
    assert!(annotated.annotated);
    assert_eq!(annotated.subject, "Release 1.0");
    // Duplicate tag name must fail.
    assert!(history_ops::create_tag(&target, &c1, "v1.0.0", None).is_err());

    let tags = history_ops::list_tags(&target).unwrap();
    assert_eq!(tags.len(), 2);

    history_ops::push_tag(&target, "origin", "v1.0.0").unwrap();
    assert_eq!(git(&bare, &["rev-parse", "v1.0.0^{commit}"]), c1);

    history_ops::delete_tag(&target, "v1.0.0").unwrap();
    assert_eq!(history_ops::list_tags(&target).unwrap().len(), 1);
    // Remote tag remains intact.
    assert_eq!(git(&bare, &["rev-parse", "v1.0.0^{commit}"]), c1);
}

#[test]
fn merge_fast_forward_no_ff_squash_and_conflict_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    commit_file(&root, "base.txt", "base\n", "base");

    // 1. Fast-forward merge
    git(&root, &["switch", "-c", "ff-branch"]);
    let ff_tip = commit_file(&root, "ff.txt", "ff\n", "ff commit");
    git(&root, &["switch", "main"]);

    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/ff-branch")).unwrap();
    assert_eq!(preview.relation(), MergeRelation::FastForward);
    let MergeOutcome::FastForwarded { new_head_oid } =
        merge_ops::execute(&preview, MergeMode::Default).unwrap()
    else {
        panic!("expected FastForwarded");
    };
    assert_eq!(new_head_oid, ff_tip);

    // 2. --no-ff merge creates a 2-parent merge commit even when fast-forwardable
    git(&root, &["switch", "-c", "noff-branch"]);
    let noff_tip = commit_file(&root, "noff.txt", "noff\n", "noff commit");
    git(&root, &["switch", "main"]);
    let main_before_noff = git(&root, &["rev-parse", "HEAD"]);

    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/noff-branch")).unwrap();
    let MergeOutcome::Merged { new_head_oid } =
        merge_ops::execute(&preview, MergeMode::NoFastForward).unwrap()
    else {
        panic!("expected Merged");
    };
    let parents = git(&root, &["log", "-1", "--format=%P", &new_head_oid]);
    assert_eq!(parents, format!("{main_before_noff} {noff_tip}"));

    // 3. Conflicting three-way merge -> --ff-only refuses, Default stops with MERGE_HEAD -> resolve & commit
    git(&root, &["switch", "-c", "conflict-branch"]);
    let conflict_tip = commit_file(&root, "base.txt", "branch side\n", "branch edit");
    git(&root, &["switch", "main"]);
    let main_before_conflict = commit_file(&root, "base.txt", "main side\n", "main edit");

    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/conflict-branch")).unwrap();
    assert_eq!(preview.relation(), MergeRelation::ThreeWay);
    assert!(merge_ops::execute(&preview, MergeMode::FastForwardOnly).is_err());
    assert_eq!(merge_ops::read_state(&target).unwrap(), None);

    let MergeOutcome::Stopped { status, .. } =
        merge_ops::execute(&preview, MergeMode::Default).unwrap()
    else {
        panic!("expected merge conflict");
    };
    assert_eq!(status.merge_head(), conflict_tip);
    assert_eq!(status.conflicts(), &[PathBuf::from("base.txt")]);
    assert!(merge_ops::commit_merge(&status, None).is_err());

    fs::write(root.join("base.txt"), "merged both\n").unwrap();
    merge_ops::mark_resolved(&status, Path::new("base.txt")).unwrap();
    let ready = merge_ops::read_state(&target).unwrap().unwrap();
    assert!(ready.conflicts().is_empty());
    let merged_oid = merge_ops::commit_merge(&ready, Some("merge conflict-branch")).unwrap();
    assert_eq!(
        git(&root, &["log", "-1", "--format=%P", &merged_oid]),
        format!("{main_before_conflict} {conflict_tip}")
    );
    assert_eq!(merge_ops::read_state(&target).unwrap(), None);

    // 4. Merge conflict -> abort
    git(&root, &["switch", "-c", "abort-branch"]);
    commit_file(&root, "base.txt", "abort side\n", "abort edit");
    git(&root, &["switch", "main"]);
    let before_abort = commit_file(&root, "base.txt", "main new\n", "main new");
    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/abort-branch")).unwrap();
    let MergeOutcome::Stopped { status, .. } =
        merge_ops::execute(&preview, MergeMode::Default).unwrap()
    else {
        panic!("expected abort conflict");
    };
    let MergeAbortOutcome::Aborted { head_oid } = merge_ops::abort_merge(&status).unwrap();
    assert_eq!(head_oid, before_abort);
    assert_eq!(
        fs::read_to_string(root.join("base.txt")).unwrap(),
        "main new\n"
    );
    assert_eq!(merge_ops::read_state(&target).unwrap(), None);
}

#[test]
fn branch_create_at_commit_rename_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    let c1 = commit_file(&root, "a.txt", "1\n", "c1");
    let _c2 = commit_file(&root, "a.txt", "2\n", "c2");

    branch_ops::create_branch_at_commit(&target, "from-c1", &c1, true).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), c1);
    assert_eq!(git(&root, &["symbolic-ref", "--short", "HEAD"]), "from-c1");

    // Rename current branch
    let snap = branch_ops::read_branches(&target).unwrap();
    branch_ops::rename_branch(&snap, OsStr::new("refs/heads/from-c1"), "renamed-c1").unwrap();
    assert_eq!(
        git(&root, &["symbolic-ref", "--short", "HEAD"]),
        "renamed-c1"
    );

    // Add unmerged commit, switch back to main, verify safe delete refuses & force delete succeeds
    commit_file(&root, "unmerged.txt", "u\n", "unmerged");
    let snap = branch_ops::read_branches(&target).unwrap();
    // Refuses deleting checked-out branch
    assert!(branch_ops::delete_branch(&snap, OsStr::new("refs/heads/renamed-c1"), true).is_err());

    branch_ops::switch_branch(&snap, OsStr::new("refs/heads/main")).unwrap();
    let snap = branch_ops::read_branches(&target).unwrap();
    assert!(branch_ops::delete_branch(&snap, OsStr::new("refs/heads/renamed-c1"), false).is_err());
    branch_ops::delete_branch(&snap, OsStr::new("refs/heads/renamed-c1"), true).unwrap();
    let after = branch_ops::read_branches(&target).unwrap();
    assert!(
        !after
            .branches()
            .iter()
            .any(|b| b.reference == OsStr::new("refs/heads/renamed-c1"))
    );
}

fn wait_workspace(
    ws: &mut Workspace,
    rx: &Receiver<Update>,
    label: &str,
    pred: impl Fn(&Workspace) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !pred(ws) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting to {label}: msg={:?}, daily_err={:?}, repo_ops_err={:?}",
            ws.message,
            ws.daily.error,
            ws.repo_ops.error
        );
        ws.apply(rx.recv_blocking().unwrap());
        while let Ok(u) = rx.try_recv() {
            ws.apply(u);
        }
    }
}

#[test]
fn workspace_merge_conflict_and_tag_flow() {
    let dir = tempfile::tempdir().unwrap();
    let (_, root) = init_repo(&dir, "repo");
    let base_oid = commit_file(&root, "doc.txt", "v0\n", "base");
    git(&root, &["switch", "-c", "feat"]);
    commit_file(&root, "doc.txt", "feat\n", "feat edit");
    git(&root, &["switch", "main"]);
    commit_file(&root, "doc.txt", "main\n", "main edit");

    let (mut ws, rx) = Workspace::new(dir.path().join("ws.sqlite3"));
    wait_workspace(&mut ws, &rx, "ready", |w| w.ready);

    ws.dispatch(Action::AddRepo {
        path: root.clone(),
        group: None,
    });
    wait_workspace(&mut ws, &rx, "register", |w| {
        w.selected.is_some() && !w.history_loading && !w.repo_ops.loading
    });
    let id = ws.selected.unwrap();
    let target = ws.repo(id).unwrap().target.clone();

    // Create a tag via Workspace
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::CreateTag {
        target: target.clone(),
        oid: base_oid,
        name: "v0.9.0".into(),
        message: Some("beta tag".into()),
    })));
    wait_workspace(&mut ws, &rx, "create tag", |w| {
        !w.writing(id) && !w.history_loading
    });
    assert_eq!(history_ops::list_tags(&target).unwrap().len(), 1);

    // Prepare & execute conflicting merge via Workspace
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::PrepareMerge {
        target: target.clone(),
        source_ref: "refs/heads/feat".into(),
    })));
    wait_workspace(&mut ws, &rx, "prepare merge", |w| {
        !w.repo_ops.preparing && w.repo_ops.preview.is_some()
    });
    let preview_id = ws.repo_ops.preview_id;
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::ExecuteMerge {
        preview_id,
        mode: MergeMode::Default,
    })));
    wait_workspace(&mut ws, &rx, "merge conflict", |w| {
        !w.writing(id) && !w.repo_ops.loading && w.repo_ops.merge_status.is_some()
    });

    let status = ws.repo_ops.merge_status.clone().unwrap();
    assert_eq!(status.conflicts(), &[PathBuf::from("doc.txt")]);

    fs::write(root.join("doc.txt"), "resolved\n").unwrap();
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::MarkMergeResolved {
        status,
        path: PathBuf::from("doc.txt"),
    })));
    wait_workspace(&mut ws, &rx, "mark merge resolved", |w| {
        !w.writing(id)
            && !w.repo_ops.loading
            && w.repo_ops
                .merge_status
                .as_ref()
                .is_some_and(|s| s.conflicts().is_empty())
    });

    let ready = ws.repo_ops.merge_status.clone().unwrap();
    wait_workspace(&mut ws, &rx, "review resolved merge", |w| {
        w.merge_review_snapshot(&ready).is_some()
    });
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::CommitMerge {
        snapshot: ws.merge_review_snapshot(&ready).unwrap().clone(),
        message: ready.commit_message().into(),
        status: ready,
    })));
    wait_workspace(&mut ws, &rx, "commit merge", |w| {
        !w.writing(id) && !w.repo_ops.loading && w.repo_ops.merge_status.is_none()
    });
    assert_eq!(
        fs::read_to_string(root.join("doc.txt")).unwrap(),
        "resolved\n"
    );
}

#[test]
fn merge_without_committing_keeps_parents_until_completed_or_aborted() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    commit_file(&root, "base.txt", "base\n", "base");
    git(&root, &["switch", "-c", "feat"]);
    let feat_tip = commit_file(&root, "feat.txt", "feat\n", "feat commit");
    git(&root, &["switch", "main"]);
    let main_before = git(&root, &["rev-parse", "HEAD"]);

    let merge = || {
        let preview = merge_ops::preview(&target, OsStr::new("refs/heads/feat")).unwrap();
        // Fast-forwardable, so a missing `--no-ff` would move the branch.
        assert_eq!(preview.relation(), MergeRelation::FastForward);
        assert!(matches!(
            merge_ops::execute(&preview, MergeMode::NoCommit).unwrap(),
            MergeOutcome::Uncommitted { .. }
        ));
        assert_eq!(git(&root, &["rev-parse", "HEAD"]), main_before);
        assert_eq!(git(&root, &["status", "--porcelain"]), "A  feat.txt");
        let status = merge_ops::read_state(&target).unwrap().unwrap();
        assert_eq!(status.merge_head(), feat_tip);
        assert!(status.conflicts().is_empty());
        assert!(!status.is_squash());
        status
    };

    merge_ops::abort_merge(&merge()).unwrap();
    assert_eq!(merge_ops::read_state(&target).unwrap(), None);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), main_before);
    assert!(git(&root, &["status", "--porcelain"]).is_empty());

    let status = merge();
    // Adjustments staged during review belong to the merge commit.
    fs::write(root.join("feat.txt"), "reviewed\n").unwrap();
    git(&root, &["add", "feat.txt"]);
    let oid = merge_ops::commit_merge(&status, None).unwrap();
    assert_eq!(
        git(&root, &["log", "-1", "--format=%P", &oid]),
        format!("{main_before} {feat_tip}")
    );
    assert_eq!(git(&root, &["show", "HEAD:feat.txt"]), "reviewed");
    assert_eq!(merge_ops::read_state(&target).unwrap(), None);
}

#[test]
fn workspace_merge_without_committing_offers_completion() {
    let dir = tempfile::tempdir().unwrap();
    let (_, root) = init_repo(&dir, "repo");
    commit_file(&root, "base.txt", "base\n", "base");
    git(&root, &["switch", "-c", "feat"]);
    let feat_tip = commit_file(&root, "feat.txt", "feat\n", "feat commit");
    git(&root, &["switch", "main"]);
    let main_before = commit_file(&root, "main.txt", "main\n", "main commit");

    let (mut ws, rx) = Workspace::new(dir.path().join("ws.sqlite3"));
    wait_workspace(&mut ws, &rx, "ready", |w| w.ready);
    ws.dispatch(Action::AddRepo {
        path: root.clone(),
        group: None,
    });
    wait_workspace(&mut ws, &rx, "register", |w| {
        w.selected.is_some() && !w.history_loading && !w.repo_ops.loading
    });
    let id = ws.selected.unwrap();
    let target = ws.repo(id).unwrap().target.clone();

    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::PrepareMerge {
        target,
        source_ref: "refs/heads/feat".into(),
    })));
    wait_workspace(&mut ws, &rx, "prepare merge", |w| {
        !w.repo_ops.preparing && w.repo_ops.preview.is_some()
    });
    let preview_id = ws.repo_ops.preview_id;
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::ExecuteMerge {
        preview_id,
        mode: MergeMode::NoCommit,
    })));
    wait_workspace(&mut ws, &rx, "uncommitted merge", |w| {
        !w.writing(id) && !w.repo_ops.loading && w.repo_ops.merge_status.is_some()
    });
    assert_eq!(ws.daily.error, None);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), main_before);

    let status = ws.repo_ops.merge_status.clone().unwrap();
    assert!(status.conflicts().is_empty());
    wait_workspace(&mut ws, &rx, "review merge", |w| {
        w.merge_review_snapshot(&status).is_some()
    });
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::CommitMerge {
        snapshot: ws.merge_review_snapshot(&status).unwrap().clone(),
        message: "Review payments\n\nPreserve both parents".into(),
        status,
    })));
    wait_workspace(&mut ws, &rx, "commit merge", |w| {
        !w.writing(id) && !w.repo_ops.loading && w.repo_ops.merge_status.is_none()
    });
    assert_eq!(
        git(&root, &["log", "-1", "--format=%P"]),
        format!("{main_before} {feat_tip}")
    );
    assert_eq!(
        git(&root, &["log", "-1", "--format=%B"]),
        "Review payments\n\nPreserve both parents"
    );
}

#[test]
fn squash_merge_conflict_detect_commit_and_abort() {
    let setup = |dir: &tempfile::TempDir, name: &str| {
        let (target, root) = init_repo(dir, name);
        commit_file(&root, "shared.txt", "base\n", "base");
        git(&root, &["switch", "-c", "feat"]);
        commit_file(&root, "shared.txt", "feat-1\n", "feat step 1");
        commit_file(&root, "extra.txt", "extra\n", "feat step 2");
        git(&root, &["switch", "main"]);
        commit_file(&root, "shared.txt", "main-1\n", "main edit");
        let main_before = git(&root, &["rev-parse", "HEAD"]);
        (target, root, main_before)
    };

    let dir = tempfile::tempdir().unwrap();

    // 1. Squash merge 冲突 -> 被 read_state 识别 -> 解决后完成单父提交
    let (target1, root1, _) = setup(&dir, "squash-commit");
    let preview1 = merge_ops::preview(&target1, OsStr::new("refs/heads/feat")).unwrap();
    let outcome1 = merge_ops::execute(&preview1, MergeMode::Squash).unwrap();
    assert!(
        matches!(outcome1, MergeOutcome::Stopped { .. }),
        "expected Stopped on squash conflict, got {outcome1:?}"
    );
    let status1 = merge_ops::read_state(&target1)
        .unwrap()
        .expect("squash conflict must be detected by read_state");
    assert!(status1.is_squash());
    assert_eq!(status1.conflicts(), &[PathBuf::from("shared.txt")]);

    fs::write(root1.join("shared.txt"), "main-1\nfeat-1\n").unwrap();
    merge_ops::mark_resolved(&status1, Path::new("shared.txt")).unwrap();
    let ready1 = merge_ops::read_state(&target1).unwrap().unwrap();
    assert!(ready1.conflicts().is_empty());
    let oid1 = merge_ops::commit_merge(&ready1, Some("squash: combine feat")).unwrap();
    assert_eq!(merge_ops::read_state(&target1).unwrap(), None);
    // Squash 提交必须是单父提交（不是双父 merge commit）
    let parents = git(&root1, &["rev-list", "--parents", "-n", "1", &oid1]);
    assert_eq!(parents.split_whitespace().count(), 2, "parents={parents}");
    assert_eq!(
        git(&root1, &["log", "-1", "--format=%s"]),
        "squash: combine feat"
    );

    // 2. Squash merge 冲突 -> Abort 清理工作树与 SQUASH_MSG 状态
    let (target2, root2, main_before) = setup(&dir, "squash-abort");
    let preview2 = merge_ops::preview(&target2, OsStr::new("refs/heads/feat")).unwrap();
    let outcome2 = merge_ops::execute(&preview2, MergeMode::Squash).unwrap();
    assert!(matches!(outcome2, MergeOutcome::Stopped { .. }));
    let status2 = merge_ops::read_state(&target2).unwrap().unwrap();
    let MergeAbortOutcome::Aborted {
        head_oid: aborted_head,
    } = merge_ops::abort_merge(&status2).unwrap();
    assert_eq!(aborted_head, main_before);
    assert_eq!(merge_ops::read_state(&target2).unwrap(), None);
    assert!(!root2.join(".git/SQUASH_MSG").exists());
    assert_eq!(
        fs::read_to_string(root2.join("shared.txt")).unwrap(),
        "main-1\n"
    );
    assert!(git(&root2, &["status", "--porcelain"]).is_empty());
}
#[test]
fn merge_review_conflict_requires_resolution_and_abort_restores_head() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    commit_file(&root, "shared.txt", "base\n", "base");
    git(&root, &["switch", "-c", "other"]);
    commit_file(&root, "shared.txt", "theirs\n", "other");
    git(&root, &["switch", "main"]);
    let old = commit_file(&root, "shared.txt", "ours\n", "current");
    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/other")).unwrap();
    let MergeOutcome::Stopped { status, .. } =
        merge_ops::execute(&preview, MergeMode::NoCommit).unwrap()
    else {
        panic!("expected conflicts")
    };
    assert_eq!(status.conflicts(), &[PathBuf::from("shared.txt")]);
    assert!(merge_ops::commit_merge(&status, None).is_err());
    merge_ops::abort_merge(&status).unwrap();
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        fs::read_to_string(root.join("shared.txt")).unwrap(),
        "ours\n"
    );
    assert!(merge_ops::read_state(&target).unwrap().is_none());
    git(&root, &["branch", "--force", "other", "main"]);
    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/other")).unwrap();
    assert_eq!(
        merge_ops::execute(&preview, MergeMode::NoCommit).unwrap(),
        MergeOutcome::AlreadyUpToDate
    );
}

#[test]
#[cfg(unix)]
fn merge_review_pins_source_even_if_the_ref_moves_after_preflight() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    commit_file(&root, "a", "base", "base");
    git(&root, &["switch", "-c", "topic"]);
    let approved = commit_file(&root, "b", "chosen", "approved");
    git(&root, &["switch", "main"]);
    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/topic")).unwrap();
    let wrapper = dir.path().join("moving-ref");
    // A successful exit without an actual pending merge is not a review.
    fs::write(
        &wrapper,
        r#"#!/bin/sh
case " $* " in
    *" merge --no-edit "*) exit 0 ;;
esac
exec git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    githalo::git_env::set_test_repo_override(&root, Some(&wrapper));
    let skipped = merge_ops::execute(&preview, MergeMode::NoCommit);
    githalo::git_env::set_test_repo_override(&root, None);
    assert!(skipped.is_err());
    assert!(merge_ops::read_state(&target).unwrap().is_none());
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
case " $* " in
    *" merge --no-edit "*) git -C "$(dirname "$0")/repo" update-ref refs/heads/topic HEAD ;;
esac
exec git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    githalo::git_env::set_test_repo_override(&root, Some(&wrapper));
    let result = merge_ops::execute(&preview, MergeMode::NoCommit);
    githalo::git_env::set_test_repo_override(&root, None);
    let MergeOutcome::Uncommitted { status } = result.unwrap() else {
        panic!("expected paused merge")
    };
    assert_eq!(
        git(&root, &["rev-parse", "topic"]),
        preview.head_oid().unwrap()
    );
    assert_eq!(status.merge_head(), approved);
    assert_eq!(git(&root, &["rev-parse", "MERGE_HEAD"]), approved);
    merge_ops::abort_merge(&status).unwrap();
    assert!(merge_ops::execute(&preview, MergeMode::NoCommit).is_err());
}

#[test]
fn merge_review_revalidates_the_exact_index_and_preserves_working_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    let base = commit_file(&root, "a", "base", "base");
    git(&root, &["switch", "-c", "topic"]);
    let other = commit_file(&root, "b", "original", "topic");
    git(&root, &["switch", "main"]);
    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/topic")).unwrap();
    merge_ops::execute(&preview, MergeMode::NoCommit).unwrap();
    fs::write(
        root.join(".git/MERGE_MSG"),
        "subject\n\nbody\n\n# Conflicts:\n#\\tb\n",
    )
    .unwrap();
    let (mut ws, rx) = Workspace::new(dir.path().join("db"));
    wait_workspace(&mut ws, &rx, "ready", |w| w.ready);
    ws.dispatch(Action::AddRepo {
        path: root.clone(),
        group: None,
    });
    wait_workspace(&mut ws, &rx, "restore merge", |w| {
        w.repo_ops
            .merge_status
            .as_ref()
            .is_some_and(|s| w.merge_review_snapshot(s).is_some())
    });
    let status = ws.repo_ops.merge_status.clone().unwrap();
    let id = status.worktree().id;
    assert_eq!(status.merge_message(), "subject");
    assert_eq!(status.commit_message(), "subject\n\nbody");
    let old = ws.merge_review_snapshot(&status).unwrap().clone();
    ws.dispatch(Action::Daily(
        githalo::workspace::DailyAction::ReloadChanges,
    ));
    assert!(ws.merge_review_snapshot(&status).is_none());
    let submit = |ws: &mut Workspace, snapshot| {
        ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::CommitMerge {
            status: status.clone(),
            snapshot,
            message: "final subject\n\nreviewed details".into(),
        })))
    };
    submit(&mut ws, old.clone());
    assert!(!ws.writing(id));
    wait_workspace(&mut ws, &rx, "first reload", |w| {
        w.merge_review_snapshot(&status).is_some()
    });
    // Same path and status letter, different object. A file-count comparison
    // or a comparison of the two heads alone cannot detect this edit.
    fs::write(root.join("b"), "new staged").unwrap();
    git(&root, &["add", "b"]);
    fs::write(root.join("b"), "keep unstaged").unwrap();
    submit(&mut ws, old.clone());
    assert!(ws.writing(id));
    wait_workspace(&mut ws, &rx, "stale index", |w| {
        !w.writing(id) && w.daily.error.is_some() && w.merge_review_snapshot(&status).is_some()
    });
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(&root, &["rev-parse", "MERGE_HEAD"]), other);
    let refreshed = ws.merge_review_snapshot(&status).unwrap().clone();
    assert!(!std::sync::Arc::ptr_eq(&old, &refreshed));
    submit(&mut ws, old);
    assert!(!ws.writing(id));
    submit(&mut ws, refreshed);
    wait_workspace(&mut ws, &rx, "finish reviewed merge", |w| {
        !w.writing(id) && !w.repo_ops.loading && w.repo_ops.merge_status.is_none()
    });
    assert_eq!(git(&root, &["show", "HEAD:b"]), "new staged");
    assert_eq!(fs::read_to_string(root.join("b")).unwrap(), "keep unstaged");
    assert_eq!(
        git(&root, &["log", "-1", "--format=%B"]),
        "final subject\n\nreviewed details"
    );
    assert_eq!(
        git(&root, &["log", "-1", "--format=%P"]),
        format!("{base} {other}")
    );
}

#[test]
fn merge_review_rejects_hook_changes_to_the_approved_tree() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "guard");
    let base = commit_file(&root, "a", "base", "base");
    git(&root, &["switch", "-c", "topic"]);
    let tip = commit_file(&root, "b", "reviewed", "topic");
    git(&root, &["switch", "main"]);
    let preview = merge_ops::preview(&target, OsStr::new("refs/heads/topic")).unwrap();
    merge_ops::execute(&preview, MergeMode::NoCommit).unwrap();
    git(&root, &["config", "core.hooksPath", ".git/hooks"]);
    fs::create_dir_all(root.join(".git/hooks")).unwrap();
    let hook = root.join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nset -e\necho changed > b\ngit add b\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (mut ws, rx) = Workspace::new(dir.path().join("test.sqlite3"));
    wait_workspace(&mut ws, &rx, "ready", |w| w.ready);
    ws.dispatch(Action::AddRepo {
        path: root.clone(),
        group: None,
    });
    wait_workspace(&mut ws, &rx, "read paused merge", |w| {
        w.repo_ops
            .merge_status
            .as_ref()
            .is_some_and(|m| w.merge_review_snapshot(m).is_some())
    });
    let status = ws.repo_ops.merge_status.clone().unwrap();
    let id = status.worktree().id;
    ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::CommitMerge {
        snapshot: ws.merge_review_snapshot(&status).unwrap().clone(),
        message: "approved".into(),
        status,
    })));
    wait_workspace(&mut ws, &rx, "reject changed commit", |w| !w.writing(id));
    assert!(ws.daily.error.is_some());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(&root, &["rev-parse", "MERGE_HEAD"]), tip);
    assert_eq!(git(&root, &["show", ":b"]), "reviewed");
    assert_eq!(
        fs::read_to_string(root.join("b")).unwrap().trim(),
        "changed"
    );
}

#[test]
fn comparison_lists_and_previews_follow_the_latest_range_and_disk_version() {
    let dir = tempfile::tempdir().unwrap();
    let (_, root) = init_repo(&dir, "repo");
    let base = commit_file(&root, "README.md", "base\n", "base");
    let first = commit_file(&root, "src/a.rs", "alpha\n", "first");
    let last = commit_file(&root, "src/b.rs", "beta\n", "second");
    let (mut ws, rx) = Workspace::new(dir.path().join("ws.sqlite3"));
    wait_workspace(&mut ws, &rx, "ready", |w| w.ready);
    ws.dispatch(Action::AddRepo {
        path: root.clone(),
        group: None,
    });
    wait_workspace(&mut ws, &rx, "register", |w| {
        w.selected.is_some() && !w.history_loading && !w.repo_ops.loading
    });
    let target = ws.active_target().unwrap().clone();
    for to_oid in [first, last.clone()] {
        ws.dispatch(Action::RepoOp(Box::new(
            RepoOpAction::LoadCompareRevisions {
                target: target.clone(),
                from_oid: base.clone(),
                to_oid,
            },
        )));
    }
    wait_workspace(&mut ws, &rx, "compare files", |w| {
        !w.repo_ops.compare_loading
    });
    let data = ws.repo_ops.compare.as_ref().unwrap();
    assert_eq!(data.to_oid, last);
    assert_eq!(data.tree.len(), 3);
    assert_eq!(data.tree.row_for_file(1), Some(2));
    let files = data.files.clone();
    for index in [0, 1, 0] {
        ws.dispatch(Action::RepoOp(Box::new(RepoOpAction::LoadCompareDiff {
            target: target.clone(),
            from_oid: base.clone(),
            to_oid: last.clone(),
            file: files[index].clone(),
        })));
    }
    wait_workspace(&mut ws, &rx, "comparison diff", |w| {
        !w.repo_ops.compare_diff_loading
    });
    let data = ws.repo_ops.compare.as_ref().unwrap();
    assert_eq!(data.selected_file.as_ref(), Some(&files[0]));
    assert!(data.diff.as_ref().unwrap().contains("+alpha"));
    assert!(!data.diff_failed);
    ws.dispatch(Action::RepoOp(Box::new(
        RepoOpAction::LoadCompareWorkingTree {
            target: target.clone(),
            from_oid: base.clone(),
        },
    )));
    wait_workspace(&mut ws, &rx, "working tree", |w| {
        !w.repo_ops.compare_loading
    });
    let data = ws.repo_ops.compare.as_ref().unwrap();
    assert!(data.to_working_tree && data.diff.is_none());
    assert_eq!(data.tree.row_for_file(0), Some(1));
    for text in ["disk one", "disk two"] {
        fs::write(root.join("src/a.rs"), format!("{text}\n")).unwrap();
        ws.dispatch(Action::RepoOp(Box::new(
            RepoOpAction::LoadCompareWorkingTreeDiff {
                target: target.clone(),
                from_oid: base.clone(),
                file: files[0].clone(),
            },
        )));
        wait_workspace(&mut ws, &rx, "fresh disk diff", |w| {
            !w.repo_ops.compare_diff_loading
        });
        assert!(
            ws.repo_ops
                .compare
                .as_ref()
                .unwrap()
                .diff
                .as_ref()
                .unwrap()
                .contains(text)
        );
    }
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), last);
}
