use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use githalo::{
    branch_ops::{
        self, PullStrategy, PushOptions, RemoteOutcome, preview_pull, preview_pull_branch,
        preview_push, preview_push_branch, read_incoming, run_remote_with_options,
    },
    merge_ops, rebase_ops,
    worktree::{WorktreeId, WorktreeTarget},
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
        .env("GIT_AUTHOR_NAME", "Remote Author")
        .env("GIT_AUTHOR_EMAIL", "remote@example.invalid")
        .env("GIT_COMMITTER_NAME", "Remote Committer")
        .env("GIT_COMMITTER_EMAIL", "remote@example.invalid")
        .args(["-C"])
        .arg(root);
    cmd
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = git_cmd(root)
        .args(args.iter().map(|arg| githalo::platform::git_location(arg)))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn setup_remote_and_clones(dir: &TempDir) -> (PathBuf, WorktreeTarget, PathBuf, PathBuf) {
    let bare = dir.path().join("origin.git");
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "--initial-branch=main"]);
    let bare = bare.canonicalize().unwrap();

    let seed = dir.path().join("seed");
    fs::create_dir_all(&seed).unwrap();
    git(&seed, &["init", "--initial-branch=main"]);
    configure_repo(&seed);
    commit_file(&seed, "shared.txt", "base\n", "base commit");
    git(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&seed, &["push", "-u", "origin", "main"]);

    let local = dir.path().join("local");
    let peer = dir.path().join("peer");
    git(
        dir.path(),
        &["clone", bare.to_str().unwrap(), local.to_str().unwrap()],
    );
    git(
        dir.path(),
        &["clone", bare.to_str().unwrap(), peer.to_str().unwrap()],
    );
    let local = local.canonicalize().unwrap();
    let peer = peer.canonicalize().unwrap();
    configure_repo(&local);
    configure_repo(&peer);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: local.clone(),
        path_revision: 1,
    };
    (bare, target, local, peer)
}

fn configure_repo(root: &Path) {
    for (k, v) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(root, &["config", "--local", k, v]);
    }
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
fn pull_merge_and_rebase_strategies_handle_diverged_history_and_conflicts() {
    // 1. Pull Merge on non-conflicting diverged branches produces a merge commit.
    let dir1 = tempfile::tempdir().unwrap();
    let (_bare, target1, local1, peer1) = setup_remote_and_clones(&dir1);
    commit_file(&local1, "local.txt", "local\n", "local change");
    let peer_tip = commit_file(&peer1, "remote.txt", "remote\n", "remote change");
    git(&peer1, &["push", "origin", "main"]);

    let preview = preview_pull(&target1).unwrap();
    let outcome =
        run_remote_with_options(&preview, PullStrategy::Merge, &PushOptions::default()).unwrap();
    match outcome {
        RemoteOutcome::Pulled { head_oid, fetched } => {
            assert!(fetched.is_some());
            let parents = git(&local1, &["rev-list", "--parents", "-n", "1", &head_oid]);
            assert_eq!(parents.split_whitespace().count(), 3);
            assert!(parents.contains(&peer_tip));
        }
        other => panic!("expected Pulled, got {other:?}"),
    }

    // 2. Pull Rebase replays local commit linearly and preserves dirty worktree via --autostash.
    let dir2 = tempfile::tempdir().unwrap();
    let (_bare, target2, local2, peer2) = setup_remote_and_clones(&dir2);
    commit_file(&local2, "local.txt", "local\n", "local feature");
    fs::write(local2.join("shared.txt"), "base\ndirty-local-edit\n").unwrap();
    let peer_tip2 = commit_file(&peer2, "remote.txt", "remote\n", "remote advance");
    git(&peer2, &["push", "origin", "main"]);

    let preview2 = preview_pull(&target2).unwrap();
    let outcome2 =
        run_remote_with_options(&preview2, PullStrategy::Rebase, &PushOptions::default()).unwrap();
    match outcome2 {
        RemoteOutcome::Pulled { head_oid, .. } => {
            assert_eq!(
                git(&local2, &["rev-parse", &format!("{head_oid}^")]),
                peer_tip2
            );
            assert_eq!(
                fs::read_to_string(local2.join("shared.txt")).unwrap(),
                "base\ndirty-local-edit\n"
            );
        }
        other => panic!("expected Pulled, got {other:?}"),
    }

    // 3. Diverged conflict stops cleanly in Merge / Rebase state so existing banners can recover.
    let dir3 = tempfile::tempdir().unwrap();
    let (_bare, target3, local3, peer3) = setup_remote_and_clones(&dir3);
    commit_file(&local3, "shared.txt", "local-conflict\n", "local edit");
    commit_file(&peer3, "shared.txt", "remote-conflict\n", "remote edit");
    git(&peer3, &["push", "origin", "main"]);

    let preview3 = preview_pull(&target3).unwrap();
    let merge_conflict =
        run_remote_with_options(&preview3, PullStrategy::Merge, &PushOptions::default()).unwrap();
    assert!(matches!(
        merge_conflict,
        RemoteOutcome::PulledWithConflict {
            strategy: PullStrategy::Merge,
            ..
        }
    ));
    let merge_state = merge_ops::read_state(&target3).unwrap().unwrap();
    assert!(!merge_state.conflicts().is_empty());
    merge_ops::abort_merge(&merge_state).unwrap();
    assert!(merge_ops::read_state(&target3).unwrap().is_none());

    let preview4 = preview_pull(&target3).unwrap();
    let rebase_conflict =
        run_remote_with_options(&preview4, PullStrategy::Rebase, &PushOptions::default()).unwrap();
    assert!(matches!(
        rebase_conflict,
        RemoteOutcome::PulledWithConflict {
            strategy: PullStrategy::Rebase,
            ..
        }
    ));
    let rebase_state = rebase_ops::read_state(&target3).unwrap().unwrap();
    assert!(!rebase_state.conflicts().is_empty());
    rebase_ops::abort_rebase(&rebase_state).unwrap();
    assert!(rebase_ops::read_state(&target3).unwrap().is_none());
}

#[test]
fn push_force_with_lease_and_push_up_to_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Push first commit, then amend it locally so history diverges from origin/main.
    commit_file(&local, "app.txt", "v1\n", "initial feature");
    let first_push = preview_push(&target).unwrap();
    run_remote_with_options(
        &first_push,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap();
    git(&local, &["fetch", "origin"]);

    fs::write(local.join("app.txt"), "v1-amended\n").unwrap();
    git(&local, &["add", "app.txt"]);
    git(&local, &["commit", "--amend", "-m", "amended feature"]);
    let amended_oid = git(&local, &["rev-parse", "HEAD"]);

    // Normal push must fail on rewritten history.
    let push_preview = preview_push(&target).unwrap();
    assert!(
        run_remote_with_options(
            &push_preview,
            PullStrategy::FastForwardOnly,
            &PushOptions::default()
        )
        .is_err()
    );

    // Force-with-lease succeeds because origin/main matches our tracking ref.
    let lease_opts = PushOptions {
        force_with_lease: true,
        up_to_oid: None,
    };
    let outcome =
        run_remote_with_options(&push_preview, PullStrategy::FastForwardOnly, &lease_opts).unwrap();
    assert_eq!(outcome, RemoteOutcome::Pushed);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), amended_oid);
    git(&local, &["fetch", "origin"]);

    // Peer advances origin/main without local fetching: force-with-lease must refuse!
    git(&peer, &["fetch", "origin"]);
    git(&peer, &["reset", "--hard", "origin/main"]);
    let peer_oid = commit_file(&peer, "peer.txt", "from peer\n", "peer commit");
    git(&peer, &["push", "origin", "main"]);

    fs::write(local.join("app.txt"), "v2-rewrite\n").unwrap();
    git(&local, &["add", "app.txt"]);
    git(&local, &["commit", "--amend", "-m", "another amend"]);
    let stale_lease_preview = preview_push(&target).unwrap();
    assert!(
        run_remote_with_options(
            &stale_lease_preview,
            PullStrategy::FastForwardOnly,
            &lease_opts
        )
        .is_err()
    );
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), peer_oid);

    // Push up to a specific ancestor commit (A) while keeping commit (B) local only.
    git(&local, &["fetch", "origin"]);
    git(&local, &["reset", "--hard", "origin/main"]);
    let commit_a = commit_file(&local, "a.txt", "a\n", "commit A");
    let commit_b = commit_file(&local, "b.txt", "b\n", "commit B");
    assert_ne!(commit_a, commit_b);

    let up_to_preview = preview_push(&target).unwrap();
    let up_to_opts = PushOptions {
        force_with_lease: false,
        up_to_oid: Some(commit_a.clone()),
    };
    let res = run_remote_with_options(&up_to_preview, PullStrategy::FastForwardOnly, &up_to_opts)
        .unwrap();
    assert_eq!(res, RemoteOutcome::Pushed);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), commit_a);
    assert_eq!(git(&local, &["rev-parse", "HEAD"]), commit_b);
}

#[test]
fn set_and_unset_branch_upstream_and_list_remote_branches() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Create a second remote branch origin/release.
    git(&peer, &["switch", "-c", "release"]);
    commit_file(&peer, "rel.txt", "rel\n", "release commit");
    git(&peer, &["push", "origin", "release"]);
    git(&local, &["fetch", "origin"]);

    let remote_branches = branch_ops::list_remote_branches(&target).unwrap();
    assert!(remote_branches.iter().any(|b| b == "origin/main"));
    assert!(remote_branches.iter().any(|b| b == "origin/release"));
    assert!(!remote_branches.iter().any(|b| b.ends_with("/HEAD")));

    // Create local branch without upstream, then set and unset upstream.
    git(&local, &["switch", "-c", "work"]);
    let snap = branch_ops::read_branches(&target).unwrap();
    let work_ref = OsStr::new("refs/heads/work");
    assert!(
        snap.branches()
            .iter()
            .find(|b| b.reference == work_ref)
            .unwrap()
            .upstream
            .is_none()
    );

    branch_ops::set_branch_upstream(&snap, work_ref, Some("origin/release")).unwrap();
    let snap2 = branch_ops::read_branches(&target).unwrap();
    assert_eq!(
        snap2
            .branches()
            .iter()
            .find(|b| b.reference == work_ref)
            .unwrap()
            .upstream
            .as_deref(),
        Some(OsStr::new("refs/remotes/origin/release"))
    );

    branch_ops::set_branch_upstream(&snap2, work_ref, None).unwrap();
    let snap3 = branch_ops::read_branches(&target).unwrap();
    assert!(
        snap3
            .branches()
            .iter()
            .find(|b| b.reference == work_ref)
            .unwrap()
            .upstream
            .is_none()
    );
}

#[test]
fn read_branches_reports_ahead_behind_and_gone() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // 1. Set up remote dev and track it locally, then advance remote dev by 2 commits.
    git(&peer, &["switch", "-c", "dev"]);
    commit_file(&peer, "dev1.txt", "1\n", "dev 1");
    git(&peer, &["push", "-u", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);
    git(&local, &["branch", "--track", "dev", "origin/dev"]);
    commit_file(&peer, "dev2.txt", "2\n", "dev 2");
    commit_file(&peer, "dev3.txt", "3\n", "dev 3");
    git(&peer, &["push", "origin", "dev"]);

    // 2. Advance local main by 1 commit so main is ahead 1.
    commit_file(&local, "local-main.txt", "m\n", "local main ahead");

    // 3. Create tracked branch `gone_branch`, push it, delete on remote, then fetch --prune.
    git(&local, &["switch", "-c", "gone_branch"]);
    git(&local, &["push", "-u", "origin", "gone_branch"]);
    git(&peer, &["push", "origin", ":gone_branch"]);
    git(&local, &["fetch", "--prune", "origin"]);

    let snap = branch_ops::read_branches(&target).unwrap();
    let dev = snap
        .branches()
        .iter()
        .find(|b| b.reference == OsStr::new("refs/heads/dev"))
        .unwrap();
    assert_eq!(dev.ahead, 0);
    assert_eq!(dev.behind, 2);
    assert!(!dev.upstream_gone);

    let main_branch = snap
        .branches()
        .iter()
        .find(|b| b.reference == OsStr::new("refs/heads/main"))
        .unwrap();
    assert_eq!(main_branch.ahead, 1);
    assert_eq!(main_branch.behind, 0);
    assert!(!main_branch.upstream_gone);

    let gone = snap
        .branches()
        .iter()
        .find(|b| b.reference == OsStr::new("refs/heads/gone_branch"))
        .unwrap();
    assert_eq!(gone.ahead, 0);
    assert_eq!(gone.behind, 0);
    assert!(gone.upstream_gone);
}

#[test]
fn pull_non_current_branch_fast_forwards_without_touching_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Create `dev` on remote and track it locally.
    git(&peer, &["switch", "-c", "dev"]);
    commit_file(&peer, "dev.txt", "v1\n", "dev v1");
    git(&peer, &["push", "-u", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);
    git(&local, &["branch", "--track", "dev", "origin/dev"]);

    // Stay on `feature` with uncommitted local edits in the working tree.
    git(&local, &["switch", "-c", "feature"]);
    fs::write(local.join("shared.txt"), "base\ndirty-in-feature\n").unwrap();

    // Advance `origin/dev` from peer.
    let remote_dev_tip = commit_file(&peer, "dev.txt", "v2\n", "dev v2");
    git(&peer, &["push", "origin", "dev"]);

    let preview = preview_pull_branch(&target, OsStr::new("refs/heads/dev")).unwrap();
    assert!(!preview.is_current_branch());
    assert!(!preview.is_known_diverged());
    assert_eq!(preview.branch_ref(), OsStr::new("refs/heads/dev"));

    let outcome = run_remote_with_options(
        &preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap();
    match outcome {
        RemoteOutcome::Pulled { head_oid, fetched } => {
            assert_eq!(head_oid, remote_dev_tip);
            assert!(fetched.is_some());
        }
        other => panic!("expected Pulled, got {other:?}"),
    }

    assert_eq!(
        git(&local, &["rev-parse", "refs/heads/dev"]),
        remote_dev_tip
    );
    assert_eq!(
        git(&local, &["rev-parse", "refs/remotes/origin/dev"]),
        remote_dev_tip
    );
    assert_eq!(git(&local, &["symbolic-ref", "HEAD"]), "refs/heads/feature");
    assert_eq!(
        fs::read_to_string(local.join("shared.txt")).unwrap(),
        "base\ndirty-in-feature\n"
    );
}

#[test]
fn pull_non_current_branch_rejects_diverged_non_ff_and_occupied_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);

    // Prepare diverged `dev` while HEAD is on `feature`.
    git(&peer, &["switch", "-c", "dev"]);
    commit_file(&peer, "dev.txt", "base\n", "dev base");
    git(&peer, &["push", "-u", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);
    git(&local, &["switch", "-c", "dev", "origin/dev"]);
    commit_file(&local, "local-dev.txt", "local\n", "local dev commit");
    git(&local, &["switch", "-c", "feature", "origin/main"]);

    commit_file(&peer, "remote-dev.txt", "remote\n", "remote dev commit");
    git(&peer, &["push", "origin", "dev"]);
    git(&local, &["fetch", "origin"]);

    let preview = preview_pull_branch(&target, OsStr::new("refs/heads/dev")).unwrap();
    assert!(!preview.is_current_branch());
    assert!(preview.is_known_diverged());

    let merge_err = run_remote_with_options(&preview, PullStrategy::Merge, &PushOptions::default())
        .unwrap_err();
    assert!(merge_err.message.contains("Only fast-forward updates"));

    let ff_err = run_remote_with_options(
        &preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap_err();
    assert!(ff_err.message.contains("has diverged"));

    // Branch checked out in another linked worktree cannot be pulled from the main worktree.
    let wt_dir = dir.path().join("wt-branch");
    let wt_out = git_cmd(&local)
        .args(["worktree", "add", "--quiet", "-b", "wt-branch"])
        .arg(githalo::platform::git_path(&wt_dir))
        .arg("origin/main")
        .output()
        .unwrap();
    assert!(
        wt_out.status.success(),
        "git worktree add failed: {}",
        String::from_utf8_lossy(&wt_out.stderr)
    );
    let wt_err = preview_pull_branch(&target, OsStr::new("refs/heads/wt-branch")).unwrap_err();
    assert!(wt_err.contains("worktree"));
    assert!(wt_err.contains("checked out"));
}

#[test]
fn push_non_current_branch_succeeds_without_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, target, local, _peer) = setup_remote_and_clones(&dir);

    git(&local, &["switch", "-c", "dev"]);
    git(&local, &["push", "-u", "origin", "dev"]);
    let dev_new_tip = commit_file(&local, "dev-local.txt", "hello\n", "dev outgoing");
    git(&local, &["switch", "-c", "feature", "origin/main"]);

    let preview = preview_push_branch(&target, OsStr::new("refs/heads/dev")).unwrap();
    assert!(!preview.is_current_branch());
    assert_eq!(preview.branch_ref(), OsStr::new("refs/heads/dev"));
    let outgoing = preview.outgoing().unwrap();
    assert_eq!(outgoing.len(), 1);
    assert_eq!(outgoing[0].0, dev_new_tip);

    let outcome = run_remote_with_options(
        &preview,
        PullStrategy::FastForwardOnly,
        &PushOptions::default(),
    )
    .unwrap();
    assert_eq!(outcome, RemoteOutcome::Pushed);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/dev"]), dev_new_tip);
    assert_eq!(git(&local, &["symbolic-ref", "HEAD"]), "refs/heads/feature");
}

/// Append `count` commits to a branch with a single Git process.
fn import_commits(root: &Path, branch: &str, count: usize) {
    use std::io::Write as _;
    let mut stream = String::new();
    for n in 1..=count {
        let subject = format!("change {n}");
        stream.push_str(&format!(
            "commit refs/heads/{branch}\ncommitter Other Dev <dev@example.invalid> {} +0000\ndata {}\n{subject}\n",
            1_900_000_000 + n,
            subject.len()
        ));
        if n == 1 {
            stream.push_str(&format!("from refs/heads/{branch}^0\n"));
        }
    }
    let mut child = git_cmd(root)
        .args(["fast-import", "--quiet"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn incoming_commits_come_from_local_refs_and_exclude_local_work() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, peer) = setup_remote_and_clones(&dir);
    let read = || {
        let range = preview_pull(&target).unwrap().incoming_range().unwrap();
        read_incoming(&target, &range).unwrap()
    };
    git(&local, &["config", "i18n.logOutputEncoding", "ISO-8859-1"]);
    git(&local, &["config", "push.default", "simple"]);

    let current = read();
    assert_eq!((current.total, current.latest.len()), (Some(0), 0));

    let first = commit_file(&peer, "a.txt", "a\n", "first\tchange · ñ");
    commit_file(&peer, "b.txt", "b\n", "second change\n\nbody");
    let author = "--author=Zoë 开发 <zoe@example.invalid>";
    git(&peer, &["commit", "--amend", "--no-edit", author]);
    let second = git(&peer, &["rev-parse", "HEAD"]);
    git(&peer, &["push", "origin", "main"]);
    // Opening a review must not contact the remote.
    assert_eq!(read().total, Some(0));

    git(&local, &["fetch", "origin"]);
    commit_file(&local, "local.txt", "local\n", "local work");
    assert!(preview_pull(&target).unwrap().is_known_diverged());
    let incoming = read();
    assert_eq!(incoming.total, Some(2));
    let rows: Vec<_> = incoming
        .latest
        .iter()
        .map(|c| (c.oid.as_str(), c.subject.as_str(), c.author.as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (second.as_str(), "second change", "Zoë 开发"),
            (first.as_str(), "first\tchange · ñ", "Remote Author"),
        ]
    );
    assert!(preview_push(&target).unwrap().incoming_range().is_none());
}

#[test]
fn incoming_commits_distinguish_a_missing_tracking_ref_and_support_other_branches() {
    let dir = tempfile::tempdir().unwrap();
    let (_bare, target, local, _peer) = setup_remote_and_clones(&dir);
    git(&local, &["branch", "--track", "dev", "origin/main"]);
    git(&local, &["branch", "--no-track", "source", "main"]);
    git(&local, &["branch", "--track", "offline", "source"]);
    import_commits(&local, "source", 53);
    git(
        &local,
        &["update-ref", "refs/remotes/origin/main", "source~3"],
    );

    let branch = |name: &str| preview_pull_branch(&target, OsStr::new(name)).unwrap();
    let read = |name: &str| {
        let range = branch(name).incoming_range().unwrap();
        read_incoming(&target, &range).unwrap()
    };
    let dev = read("refs/heads/dev");
    assert_eq!((dev.total, dev.latest.len()), (Some(50), 50));

    // An upstream in this repository has no tracking ref, but can be compared.
    assert_eq!(branch("refs/heads/offline").remote(), ".");
    let incoming = read("refs/heads/offline");
    assert_eq!((incoming.total, incoming.latest.len()), (Some(53), 50));
    assert_eq!(incoming.latest[0].subject, "change 53");
    assert_eq!(incoming.latest[49].subject, "change 4");
    assert_eq!(incoming.latest[0].author, "Other Dev");

    git(&local, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert!(branch("refs/heads/dev").incoming_range().is_none());
}
