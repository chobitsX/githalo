use std::{ffi::OsStr, fs, path::Path, process::Command};

use githalo::{
    git, merge_ops, rebase_ops,
    repo_admin::{self, WorktreeOpState, WorktreeSyncOutcome, WorktreeSyncStrategy},
    worktree::{WorktreeId, WorktreeTarget},
};

fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        cmd.env_remove(var);
    }
    let out = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Admin Author")
        .env("GIT_AUTHOR_EMAIL", "admin@example.invalid")
        .env("GIT_COMMITTER_NAME", "Admin Committer")
        .env("GIT_COMMITTER_EMAIL", "admin@example.invalid")
        .args(["-C"])
        .arg(githalo::platform::git_path(root))
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn init_clone_and_remotes_crud_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Init a new repo in a fresh directory
    let init_dir = dir.path().join("fresh-init");
    let init_root = repo_admin::init_repository(&init_dir, Some("main")).unwrap();
    assert_eq!(
        git(&init_root, &["symbolic-ref", "--short", "HEAD"]),
        "main"
    );

    // Create a bare remote & push from init_root
    let bare = dir.path().join("origin.git");
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "--initial-branch=main"]);

    fs::write(init_root.join("README.md"), "# fresh\n").unwrap();
    git(&init_root, &["config", "--local", "user.name", "Admin"]);
    git(
        &init_root,
        &["config", "--local", "user.email", "admin@example.invalid"],
    );
    git(
        &init_root,
        &["config", "--local", "commit.gpgSign", "false"],
    );
    git(&init_root, &["add", "."]);
    git(&init_root, &["commit", "-m", "initial commit"]);

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: init_root.clone(),
        path_revision: 1,
    };

    // 2. Remotes CRUD
    repo_admin::add_remote(&target, "origin", bare.to_str().unwrap()).unwrap();
    let remotes = repo_admin::list_remotes(&target).unwrap();
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    assert_eq!(remotes[0].fetch_url, bare.to_str().unwrap());

    let alt_push = dir.path().join("push-target.git");
    repo_admin::set_remote_url(
        &target,
        "origin",
        bare.to_str().unwrap(),
        Some(alt_push.to_str().unwrap()),
    )
    .unwrap();
    let updated = repo_admin::list_remotes(&target).unwrap();
    assert_eq!(updated[0].push_url, alt_push.to_str().unwrap());

    // Reset push URL back to bare and push main
    repo_admin::set_remote_url(
        &target,
        "origin",
        bare.to_str().unwrap(),
        Some(bare.to_str().unwrap()),
    )
    .unwrap();
    git(&init_root, &["push", "-u", "origin", "main"]);

    repo_admin::add_remote(&target, "upstream", bare.to_str().unwrap()).unwrap();
    assert_eq!(repo_admin::list_remotes(&target).unwrap().len(), 2);
    repo_admin::remove_remote(&target, "upstream").unwrap();
    assert_eq!(repo_admin::list_remotes(&target).unwrap().len(), 1);

    // 3. Clone from bare remote into empty directory
    let clone_dir = dir.path().join("cloned-repo");
    let cloned_root =
        repo_admin::clone_repository(bare.to_str().unwrap(), &clone_dir, Some("main")).unwrap();
    assert_eq!(
        fs::read_to_string(cloned_root.join("README.md"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["# fresh"]
    );
    assert_eq!(
        git(&cloned_root, &["symbolic-ref", "--short", "HEAD"]),
        "main"
    );
}

#[test]
fn linked_worktree_add_lock_unlock_remove_and_prune() {
    let dir = tempfile::tempdir().unwrap();
    let main_dir = dir.path().join("main-repo");
    let main_root = repo_admin::init_repository(&main_dir, Some("main")).unwrap();
    git(&main_root, &["config", "--local", "user.name", "WT"]);
    git(
        &main_root,
        &["config", "--local", "user.email", "wt@example.invalid"],
    );
    git(
        &main_root,
        &["config", "--local", "commit.gpgSign", "false"],
    );
    fs::write(main_root.join("a.txt"), "hello\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "base"]);

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };

    // Add linked worktree with new branch
    let wt_path = dir.path().join("wt-feature");
    let wt_root = repo_admin::add_worktree(&target, &wt_path, Some("feat/wt"), "HEAD").unwrap();
    let list = repo_admin::list_worktrees(&target).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[0].is_main);
    assert!(!list[1].is_main);
    assert_eq!(list[1].path, wt_root);
    assert_eq!(list[1].branch.as_deref(), Some("feat/wt"));

    // Lock & unlock
    repo_admin::lock_worktree(&target, &wt_root, Some("keep on usb")).unwrap();
    let locked = repo_admin::list_worktrees(&target).unwrap();
    assert_eq!(locked[1].locked.as_deref(), Some("keep on usb"));
    // Refuses removing main worktree
    assert!(repo_admin::remove_worktree(&target, &main_root, true).is_err());

    repo_admin::unlock_worktree(&target, &wt_root).unwrap();
    let unlocked = repo_admin::list_worktrees(&target).unwrap();
    assert_eq!(unlocked[1].locked, None);

    // Remove linked worktree
    repo_admin::remove_worktree(&target, &wt_root, false).unwrap();
    assert!(!wt_root.exists());
    assert_eq!(repo_admin::list_worktrees(&target).unwrap().len(), 1);

    // Add another worktree, delete its directory manually, then prune
    let stale_path = dir.path().join("wt-stale");
    let stale_root =
        repo_admin::add_worktree(&target, &stale_path, Some("feat/stale"), "HEAD").unwrap();
    fs::remove_dir_all(&stale_root).unwrap();
    let before_prune = repo_admin::list_worktrees(&target).unwrap();
    assert_eq!(before_prune.len(), 2);
    assert!(before_prune[1].prunable.is_some());

    repo_admin::prune_worktrees(&target).unwrap();
    assert_eq!(repo_admin::list_worktrees(&target).unwrap().len(), 1);
}

#[test]
fn fast_linked_worktree_count_and_state_stamp_detect_external_changes() {
    let dir = tempfile::tempdir().unwrap();
    let main_dir = dir.path().join("main-repo");
    let main_root = repo_admin::init_repository(&main_dir, Some("main")).unwrap();
    git(&main_root, &["config", "--local", "user.name", "WT"]);
    git(
        &main_root,
        &["config", "--local", "user.email", "wt@example.invalid"],
    );
    git(
        &main_root,
        &["config", "--local", "commit.gpgSign", "false"],
    );
    fs::write(main_root.join("base.txt"), "base\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "base"]);

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };

    let initial = git::read_sync_with_common(&target);
    assert_eq!(initial.linked_worktree_count, 0);
    let stamp_before = initial.stamp.expect("state stamp");
    assert!(stamp_before.is_unchanged());

    // 外部新增 linked worktree 应立刻让 stamp 失效且零子进程计数变为 1
    let wt_path = dir.path().join("wt-external");
    let wt_root = repo_admin::add_worktree(&target, &wt_path, Some("ai/task-1"), "HEAD").unwrap();
    assert!(!stamp_before.is_unchanged());

    let after_add = git::read_sync_with_common(&target);
    assert_eq!(after_add.linked_worktree_count, 1);
    let stamp_after_add = after_add.stamp.expect("state stamp after add");
    assert!(stamp_after_add.is_unchanged());

    // 外部删除目录并 prune 后计数归零且 stamp_after_add 失效
    repo_admin::remove_worktree(&target, &wt_root, false).unwrap();
    assert!(!stamp_after_add.is_unchanged());
    assert_eq!(git::read_sync_with_common(&target).linked_worktree_count, 0);
}

#[test]
fn read_worktree_metrics_reports_dirty_counts_and_ahead_behind_and_honors_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let main_dir = dir.path().join("main-repo");
    let main_root = repo_admin::init_repository(&main_dir, Some("main")).unwrap();
    git(&main_root, &["config", "--local", "user.name", "WT"]);
    git(
        &main_root,
        &["config", "--local", "user.email", "wt@example.invalid"],
    );
    git(
        &main_root,
        &["config", "--local", "commit.gpgSign", "false"],
    );
    fs::write(main_root.join("base.txt"), "v1\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "base"]);

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };

    let wt_path = dir.path().join("wt-ai");
    let wt_root = repo_admin::add_worktree(&target, &wt_path, Some("ai/metrics"), "HEAD").unwrap();

    // 主工作树前进 1 个提交
    fs::write(main_root.join("main_only.txt"), "m\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "main commit"]);

    // 关联工作树前进 2 个提交并留下 1 个未提交文件
    for i in 1..=2 {
        fs::write(wt_root.join(format!("ai_{i}.txt")), "x\n").unwrap();
        git(&wt_root, &["add", "."]);
        git(&wt_root, &["commit", "-m", &format!("ai commit {i}")]);
    }
    fs::write(wt_root.join("dirty.txt"), "wip\n").unwrap();

    let list = repo_admin::list_worktrees(&target).unwrap();
    let metrics = repo_admin::read_worktree_metrics(&list, 32, || false);

    let main_metrics = metrics.get(&main_root).expect("main worktree metrics");
    assert_eq!(main_metrics.local_changes.map(|c| c.files), Some(0));
    assert_eq!(main_metrics.ahead_behind_main, None);

    let wt_metrics = metrics.get(&wt_root).expect("linked worktree metrics");
    assert_eq!(wt_metrics.local_changes.map(|c| c.files), Some(1));
    assert_eq!(wt_metrics.ahead_behind_main, Some((2, 1)));

    // 取消回调返回 true 时应立即中止并返回空集合
    let cancelled = repo_admin::read_worktree_metrics(&list, 32, || true);
    assert!(cancelled.is_empty());
}

#[test]
fn remove_worktree_with_branch_handles_merged_and_unmerged_branches() {
    let dir = tempfile::tempdir().unwrap();
    let main_dir = dir.path().join("main-repo");
    let main_root = repo_admin::init_repository(&main_dir, Some("main")).unwrap();
    git(&main_root, &["config", "--local", "user.name", "WT"]);
    git(
        &main_root,
        &["config", "--local", "user.email", "wt@example.invalid"],
    );
    git(
        &main_root,
        &["config", "--local", "commit.gpgSign", "false"],
    );
    fs::write(main_root.join("base.txt"), "v1\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "base"]);

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };

    // 1. 已合并分支可随工作树一起删除
    let merged_root = repo_admin::add_worktree(
        &target,
        &dir.path().join("wt-merged"),
        Some("feat/merged"),
        "HEAD",
    )
    .unwrap();
    let outcome = repo_admin::remove_worktree_with_branch(
        &target,
        &merged_root,
        false,
        Some(("feat/merged", false)),
    )
    .unwrap();
    assert!(outcome.branch_deleted);
    assert_eq!(outcome.branch_warning, None);
    assert!(!merged_root.exists());
    assert!(git(&main_root, &["branch", "--list", "feat/merged"]).is_empty());

    // 2. 未合并分支在非强制删分支时保留分支并附带警告
    let unmerged_root = repo_admin::add_worktree(
        &target,
        &dir.path().join("wt-unmerged"),
        Some("feat/unmerged"),
        "HEAD",
    )
    .unwrap();
    fs::write(unmerged_root.join("u.txt"), "unmerged\n").unwrap();
    git(&unmerged_root, &["add", "."]);
    git(&unmerged_root, &["commit", "-m", "unmerged work"]);

    let outcome = repo_admin::remove_worktree_with_branch(
        &target,
        &unmerged_root,
        false,
        Some(("feat/unmerged", false)),
    )
    .unwrap();
    assert!(!outcome.branch_deleted);
    assert!(outcome.branch_warning.is_some());
    assert!(!unmerged_root.exists());
    assert!(!git(&main_root, &["branch", "--list", "feat/unmerged"]).is_empty());

    // 3. 强制删除分支 (-D) 成功清理目录与未合并分支
    let forced_root = repo_admin::add_worktree(
        &target,
        &dir.path().join("wt-forced"),
        Some("feat/unmerged-force"),
        "HEAD",
    )
    .unwrap();
    fs::write(forced_root.join("f.txt"), "force\n").unwrap();
    git(&forced_root, &["add", "."]);
    git(&forced_root, &["commit", "-m", "unmerged work"]);

    let outcome = repo_admin::remove_worktree_with_branch(
        &target,
        &forced_root,
        false,
        Some(("feat/unmerged-force", true)),
    )
    .unwrap();
    assert!(outcome.branch_deleted);
    assert_eq!(outcome.branch_warning, None);
    assert!(git(&main_root, &["branch", "--list", "feat/unmerged-force"]).is_empty());
}

#[test]
fn worktree_sync_fast_forward_and_autostash_preserve_local_changes() {
    let dir = tempfile::tempdir().unwrap();
    let main_root = repo_admin::init_repository(&dir.path().join("main-ff"), Some("main")).unwrap();
    for (k, v) in [
        ("user.name", "WT"),
        ("user.email", "wt@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&main_root, &["config", "--local", k, v]);
    }
    fs::write(main_root.join("base.txt"), "v1\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "base"]);

    let owner = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };
    let wt_root =
        repo_admin::add_worktree(&owner, &dir.path().join("wt-ff"), Some("ai/ff"), "HEAD").unwrap();
    let wt_target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: wt_root.clone(),
        path_revision: 1,
    };

    // 主工作树前进 2 个提交，关联工作树仅保留 1 处无冲突本地修改
    for i in 1..=2 {
        fs::write(main_root.join(format!("main_{i}.txt")), "m\n").unwrap();
        git(&main_root, &["add", "."]);
        git(&main_root, &["commit", "-m", &format!("main {i}")]);
    }
    fs::write(wt_root.join("base.txt"), "v1 + local wip\n").unwrap();

    let preview = repo_admin::preview_worktree_sync(
        &wt_target,
        Some(OsStr::new("refs/heads/main")),
        None,
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();
    assert_eq!(preview.behind_count, 2);
    assert_eq!(preview.ahead_count, 0);
    assert_eq!(preview.incoming_commits.len(), 2);
    assert_eq!(preview.local_changes.files, 1);
    assert_eq!(preview.recommended, WorktreeSyncStrategy::FastForward);

    let outcome =
        repo_admin::execute_worktree_sync(&preview, WorktreeSyncStrategy::FastForward, true)
            .unwrap();
    assert!(matches!(outcome, WorktreeSyncOutcome::FastForwarded { .. }));
    assert_eq!(
        fs::read_to_string(wt_root.join("base.txt")).unwrap(),
        "v1 + local wip\n"
    );
    assert!(wt_root.join("main_2.txt").is_file());

    let list = repo_admin::list_worktrees(&owner).unwrap();
    let metrics = repo_admin::read_worktree_metrics(&list, 32, || false);
    assert_eq!(metrics[&wt_root].ahead_behind_main, Some((0, 0)));
    assert_eq!(metrics[&wt_root].in_progress, None);
}

#[test]
fn worktree_sync_diverged_rebase_merge_and_remote_alternate_base() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("origin.git");
    fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "--initial-branch=main"]);

    let main_root =
        repo_admin::init_repository(&dir.path().join("main-div"), Some("main")).unwrap();
    for (k, v) in [
        ("user.name", "WT"),
        ("user.email", "wt@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&main_root, &["config", "--local", k, v]);
    }
    fs::write(main_root.join("base.txt"), "base\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "base"]);
    repo_admin::add_remote(
        &WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: main_root.clone(),
            path_revision: 1,
        },
        "origin",
        bare.to_str().unwrap(),
    )
    .unwrap();
    git(&main_root, &["push", "-u", "origin", "main"]);

    // 另一处 clone 向 origin/main 推入新提交，使 origin/main 领先本地 main
    let peer = repo_admin::clone_repository(
        bare.to_str().unwrap(),
        &dir.path().join("peer"),
        Some("main"),
    )
    .unwrap();
    for (k, v) in [
        ("user.name", "Peer"),
        ("user.email", "peer@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&peer, &["config", "--local", k, v]);
    }
    fs::write(peer.join("remote_only.txt"), "from origin\n").unwrap();
    git(&peer, &["add", "."]);
    git(&peer, &["commit", "-m", "origin commit"]);
    git(&peer, &["push", "origin", "main"]);
    git(&main_root, &["fetch", "origin"]);

    let owner = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };
    let wt_root =
        repo_admin::add_worktree(&owner, &dir.path().join("wt-div"), Some("ai/div"), "HEAD")
            .unwrap();
    let wt_target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: wt_root.clone(),
        path_revision: 1,
    };

    // 本地 main 与关联工作树各自推进 1 个不冲突提交
    fs::write(main_root.join("local_main.txt"), "local main\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "local main commit"]);

    fs::write(wt_root.join("ai_work.txt"), "ai work\n").unwrap();
    git(&wt_root, &["add", "."]);
    git(&wt_root, &["commit", "-m", "ai commit"]);

    // 1. 默认以本地 main 为基准：无上游时推荐 Rebase，并检测到远端 alternate_base = origin/main
    let local_preview = repo_admin::preview_worktree_sync(
        &wt_target,
        Some(OsStr::new("refs/heads/main")),
        None,
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();
    assert_eq!(local_preview.behind_count, 1);
    assert_eq!(local_preview.ahead_count, 1);
    assert_eq!(local_preview.recommended, WorktreeSyncStrategy::Rebase);
    let alt_remote = local_preview
        .alternate_base
        .as_ref()
        .expect("origin/main should be offered as alternate base");
    assert!(alt_remote.is_remote);
    assert_eq!(alt_remote.display, "origin/main");

    // 2. 切到远端基准 origin/main 后，应提供本地 main 作为可切回选项
    let remote_preview = repo_admin::preview_worktree_sync(
        &wt_target,
        alt_remote.reference.as_deref(),
        Some(&alt_remote.oid),
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();
    assert!(remote_preview.base.is_remote);
    let back_local = remote_preview
        .alternate_base
        .as_ref()
        .expect("local main should be offered when on remote base");
    assert!(!back_local.is_remote);
    assert_eq!(back_local.display, "main");

    // 3. 给 ai/div 配置上游后，由于不希望强推改历史，推荐策略自动转为 Merge
    git(&wt_root, &["push", "-u", "origin", "ai/div"]);
    let tracked_preview = repo_admin::preview_worktree_sync(
        &wt_target,
        Some(OsStr::new("refs/heads/main")),
        None,
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();
    assert!(tracked_preview.has_upstream);
    assert_eq!(tracked_preview.recommended, WorktreeSyncStrategy::Merge);

    // 执行 Rebase 与本地 main 拉平
    let outcome =
        repo_admin::execute_worktree_sync(&local_preview, WorktreeSyncStrategy::Rebase, false)
            .unwrap();
    assert!(matches!(outcome, WorktreeSyncOutcome::Rebased { .. }));
    assert!(wt_root.join("local_main.txt").is_file());
    assert!(wt_root.join("ai_work.txt").is_file());
    let list = repo_admin::list_worktrees(&owner).unwrap();
    let metrics = repo_admin::read_worktree_metrics(&list, 32, || false);
    assert_eq!(metrics[&wt_root].ahead_behind_main, Some((1, 0)));
}

#[test]
fn worktree_sync_conflicts_and_autostash_conflict_isolated_from_main() {
    let dir = tempfile::tempdir().unwrap();
    let main_root =
        repo_admin::init_repository(&dir.path().join("main-conf"), Some("main")).unwrap();
    for (k, v) in [
        ("user.name", "WT"),
        ("user.email", "wt@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&main_root, &["config", "--local", k, v]);
    }
    fs::write(main_root.join("shared.txt"), "line 1\nline 2\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "initial"]);

    let owner = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: main_root.clone(),
        path_revision: 1,
    };
    let wt_root =
        repo_admin::add_worktree(&owner, &dir.path().join("wt-conf"), Some("ai/conf"), "HEAD")
            .unwrap();
    let wt_target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: wt_root.clone(),
        path_revision: 1,
    };

    // 同时建一个只存在脏改动、无独有提交的工作树测 --autostash 冲突
    let ff_wt_root = repo_admin::add_worktree(
        &owner,
        &dir.path().join("wt-autostash"),
        Some("ai/autostash"),
        "HEAD",
    )
    .unwrap();
    let ff_wt_target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: ff_wt_root.clone(),
        path_revision: 1,
    };
    fs::write(
        ff_wt_root.join("shared.txt"),
        "local wip conflict\nline 2\n",
    )
    .unwrap();

    // 主工作树与 ai/conf 同行冲突修改
    fs::write(main_root.join("shared.txt"), "from main\nline 2\n").unwrap();
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "-m", "main edits shared"]);

    fs::write(wt_root.join("shared.txt"), "from ai worktree\nline 2\n").unwrap();
    git(&wt_root, &["add", "."]);
    git(&wt_root, &["commit", "-m", "ai edits shared"]);

    let preview = repo_admin::preview_worktree_sync(
        &wt_target,
        Some(OsStr::new("refs/heads/main")),
        None,
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();

    // 1. Rebase 冲突：仅停留在 ai/conf，主工作树丝毫不受影响，且 metrics 精确检出进行中操作与冲突
    let rebase_outcome =
        repo_admin::execute_worktree_sync(&preview, WorktreeSyncStrategy::Rebase, false).unwrap();
    let WorktreeSyncOutcome::RebaseConflict { status, .. } = rebase_outcome else {
        panic!("expected RebaseConflict, got {rebase_outcome:?}");
    };
    assert_eq!(
        status.conflicts(),
        &[std::path::PathBuf::from("shared.txt")]
    );
    assert_eq!(
        repo_admin::detect_in_progress_op(&main_root),
        None,
        "main worktree must remain completely idle"
    );
    assert_eq!(
        repo_admin::detect_in_progress_op(&wt_root),
        Some(WorktreeOpState::Rebase)
    );
    let list = repo_admin::list_worktrees(&owner).unwrap();
    let metrics = repo_admin::read_worktree_metrics(&list, 32, || false);
    assert_eq!(metrics[&main_root].in_progress, None);
    assert_eq!(metrics[&wt_root].in_progress, Some(WorktreeOpState::Rebase));
    assert!(metrics[&wt_root].local_changes.unwrap().has_conflicts);

    rebase_ops::abort_rebase(&status).unwrap();
    assert_eq!(repo_admin::detect_in_progress_op(&wt_root), None);
    assert_eq!(
        fs::read_to_string(wt_root.join("shared.txt")).unwrap(),
        "from ai worktree\nline 2\n"
    );

    // 2. Merge 冲突与 Abort 恢复
    let preview2 = repo_admin::preview_worktree_sync(
        &wt_target,
        Some(OsStr::new("refs/heads/main")),
        None,
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();
    let merge_outcome =
        repo_admin::execute_worktree_sync(&preview2, WorktreeSyncStrategy::Merge, false).unwrap();
    let WorktreeSyncOutcome::MergeConflict { status, .. } = merge_outcome else {
        panic!("expected MergeConflict, got {merge_outcome:?}");
    };
    assert_eq!(
        status.conflicts(),
        &[std::path::PathBuf::from("shared.txt")]
    );
    assert_eq!(
        repo_admin::detect_in_progress_op(&wt_root),
        Some(WorktreeOpState::Merge)
    );
    merge_ops::abort_merge(&status).unwrap();
    assert_eq!(repo_admin::detect_in_progress_op(&wt_root), None);
    assert_eq!(
        fs::read_to_string(main_root.join("shared.txt")).unwrap(),
        "from main\nline 2\n"
    );

    // 3. FastForward + --autostash 弹出冲突：返回 AutostashConflict，不报未知失败
    let ff_preview = repo_admin::preview_worktree_sync(
        &ff_wt_target,
        Some(OsStr::new("refs/heads/main")),
        None,
        Some(OsStr::new("refs/heads/main")),
        None,
    )
    .unwrap();
    let ff_outcome =
        repo_admin::execute_worktree_sync(&ff_preview, WorktreeSyncStrategy::FastForward, true)
            .unwrap();
    assert!(
        matches!(ff_outcome, WorktreeSyncOutcome::AutostashConflict { .. }),
        "expected AutostashConflict, got {ff_outcome:?}"
    );
    assert!(
        git::read_local_changes_count(&ff_wt_root)
            .unwrap()
            .has_conflicts
    );
}
