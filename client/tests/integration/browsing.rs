use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use githalo::history::{self, ChangedFile};
use githalo::project_files::children;
use tempfile::{TempDir, tempdir};

fn clone_fixture(directory: &TempDir, branch: &str) -> PathBuf {
    let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git/fixtures/sync.bundle");
    let root = directory.path().join(format!("仓库 [{branch}]"));
    let output = Command::new("git")
        .env("GIT_CONFIG_GLOBAL", directory.path().join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args([
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--quiet",
            "--no-tags",
            "--single-branch",
            "--branch",
            branch,
        ])
        .arg(bundle)
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    root.canonicalize().unwrap()
}

fn changed_file(root: &Path, commit: &str, path: &str) -> ChangedFile {
    history::changed_files(root, commit)
        .unwrap()
        .into_iter()
        .find(|entry| entry.path == Path::new(path))
        .unwrap_or_else(|| panic!("missing {path} in {commit}"))
}

#[test]
fn history_and_same_named_diffs_follow_the_selected_worktree() {
    let directory = tempdir().unwrap();
    let local = clone_fixture(&directory, "local");
    let upstream = clone_fixture(&directory, "upstream");

    let local_history = history::recent(&local).unwrap();
    let upstream_history = history::recent(&upstream).unwrap();
    let local_tip = &local_history[0];
    let upstream_tip = &upstream_history[0];
    assert_eq!(local_tip.subject, "feat: test");
    assert_eq!(upstream_tip.subject, "feat: ffmpeg");
    assert_ne!(local_tip.oid, upstream_tip.oid);
    assert!(
        !local_history
            .iter()
            .any(|commit| commit.oid == upstream_tip.oid)
    );
    assert!(
        !upstream_history
            .iter()
            .any(|commit| commit.oid == local_tip.oid)
    );

    let local_file = changed_file(&local, &local_tip.oid, "src/main.rs");
    let upstream_file = changed_file(&upstream, &upstream_tip.oid, "src/main.rs");
    assert_eq!(local_file.status, "M");
    assert_eq!(upstream_file.status, "M");
    let local_diff = history::file_diff(&local, &local_tip.oid, &local_file).unwrap();
    let upstream_diff = history::file_diff(&upstream, &upstream_tip.oid, &upstream_file).unwrap();
    assert!(
        local_diff
            .lines()
            .any(|line| line.starts_with("+use screencapturekit::"))
    );
    assert!(
        upstream_diff
            .lines()
            .any(|line| line == "+extern crate ffmpeg_next;")
    );
    assert_ne!(local_diff, upstream_diff);
}

#[test]
fn root_commit_displays_an_added_file_diff() {
    let directory = tempdir().unwrap();
    let root = clone_fixture(&directory, "base");
    let commits = history::recent(&root).unwrap();
    let commit = commits
        .iter()
        .find(|commit| commit.parents.is_empty())
        .unwrap();
    let file = changed_file(&root, &commit.oid, "README.md");
    assert_eq!(file.status, "A");
    assert_eq!(file.previous_path, None);
    let diff = history::file_diff(&root, &commit.oid, &file).unwrap();
    assert!(diff.lines().any(|line| line == "--- /dev/null"));
    assert!(
        diff.lines()
            .any(|line| line.starts_with("+++ ") && line.ends_with("README.md"))
    );
}

#[test]
fn file_diff_rejects_paths_outside_the_worktree_and_uses_literal_pathspecs() {
    let directory = tempdir().unwrap();
    let root = clone_fixture(&directory, "local");
    let commits = history::recent(&root).unwrap();
    let oid = &commits[0].oid;
    let file = |path: PathBuf| ChangedFile {
        path,
        status: "M".into(),
        previous_path: None,
    };
    let outside = directory.path().join("outside.rs");
    assert!(history::file_diff(&root, oid, &file("../outside.rs".into())).is_err());
    assert!(history::file_diff(&root, oid, &file(outside)).is_err());
    let magic = file(":(glob)**".into());
    assert_eq!(history::file_diff(&root, oid, &magic).unwrap(), "");
}

#[test]
fn snapshot_tree_reads_only_the_selected_revision_and_never_the_checkout() {
    use githalo::commit_tree::{Kind, read_directory, read_file};
    use githalo::project_files::ProjectFileContent;

    let dir = tempdir().unwrap();
    let root = clone_fixture(&dir, "base");
    let head = run_git(&root, &["rev-parse", "HEAD"]);
    let revision = run_git(&root, &["rev-parse", "HEAD~1"]);
    let expected = fs::read_to_string(root.join("README.md")).unwrap();
    fs::write(root.join("README.md"), "dirty version").unwrap();
    fs::write(root.join("new-local-file"), "untracked").unwrap();
    fs::remove_file(root.join("src/main.rs")).unwrap();
    let before = run_git(&root, &["status", "--porcelain"]);
    let tree = read_directory(&root, &revision, || true).unwrap();
    let entries: Vec<_> = (0..tree.len()).map(|i| tree.entry(i).unwrap()).collect();
    assert!(
        entries
            .iter()
            .all(|e| e.name != "new-local-file" && e.name != "main.rs")
    );
    let src = entries.iter().find(|e| e.name == "src").unwrap();
    assert_eq!(src.kind, Kind::Tree);
    let nested = read_directory(&root, src.oid, || true).unwrap();
    let main = (0..nested.len())
        .map(|i| nested.entry(i).unwrap())
        .find(|e| e.name == "main.rs")
        .unwrap();
    assert_eq!(
        main.oid,
        run_git(&root, &["rev-parse", "HEAD~1:src/main.rs"])
    );
    assert_ne!(main.oid, run_git(&root, &["rev-parse", "HEAD:src/main.rs"]));
    let readme = entries.iter().find(|e| e.name == "README.md").unwrap();
    let ProjectFileContent::Text { content, .. } = read_file(&root, readme.oid, || true).unwrap()
    else {
        panic!("expected README text")
    };
    assert_eq!(
        content.replace("\r\n", "\n"),
        expected.replace("\r\n", "\n")
    );
    assert_eq!(run_git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(run_git(&root, &["status", "--porcelain"]), before);
}

#[test]
fn project_directories_follow_the_worktree_and_read_live_changes() {
    let directory = tempdir().unwrap();
    let first = directory.path().join("first");
    let second = directory.path().join("second");
    fs::create_dir_all(first.join("src")).unwrap();
    fs::create_dir_all(second.join("src/目录 [测试]")).unwrap();
    fs::create_dir(second.join(".git")).unwrap();
    fs::write(first.join("src/main.rs"), "first worktree").unwrap();
    fs::write(second.join("src/main.rs"), "second worktree").unwrap();
    let first = first.canonicalize().unwrap();
    let second = second.canonicalize().unwrap();

    let roots = children(&second, Path::new("")).unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].path, Path::new("src"));
    assert!(roots[0].is_dir);

    let original = children(&first, Path::new("src")).unwrap();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].path, Path::new("src/main.rs"));

    let switched = children(&second, Path::new("src")).unwrap();
    assert_eq!(switched.len(), 2);
    assert_eq!(switched[0].path, Path::new("src/目录 [测试]"));
    assert!(switched[0].is_dir);
    assert_eq!(switched[1].path, Path::new("src/main.rs"));
    assert_eq!(switched[1].depth, 1);

    let new_path = Path::new("src/目录 [测试]/read me [new].txt");
    fs::write(second.join(new_path), "new on disk").unwrap();
    fs::remove_file(second.join("src/main.rs")).unwrap();
    let live = children(&second, Path::new("src")).unwrap();
    assert_eq!(live, [switched[0].clone()]);
    let nested = children(&second, Path::new("src/目录 [测试]")).unwrap();
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0].path, new_path);
    assert_eq!(nested[0].depth, 2);
    assert_eq!(children(&first, Path::new("src")).unwrap(), original);

    assert!(children(&second, Path::new("../first")).is_err());
    assert!(children(&second, &first).is_err());
}

#[cfg(unix)]
#[test]
fn project_file_tree_does_not_descend_into_symlinks() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().unwrap();
    let root = directory.path().join("root");
    let outside = directory.path().join("outside");
    fs::create_dir_all(root.join("real")).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("outside.txt"), "outside the worktree").unwrap();
    let root = root.canonicalize().unwrap();
    symlink(outside, root.join("escape")).unwrap();
    symlink(root.join("real"), root.join("alias")).unwrap();

    let entries = children(&root, Path::new("")).unwrap();
    for link in ["escape", "alias"] {
        let entry = entries
            .iter()
            .find(|entry| entry.path == Path::new(link))
            .unwrap();
        assert!(!entry.is_dir);
        assert!(children(&root, Path::new(link)).is_err());
    }
    assert!(children(&root, Path::new("real")).unwrap().is_empty());
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Tester")
        .env("GIT_AUTHOR_EMAIL", "tester@example.com")
        .env("GIT_COMMITTER_NAME", "Tester")
        .env("GIT_COMMITTER_EMAIL", "tester@example.com")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args(args)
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

#[test]
fn multi_commit_selection_computes_contiguous_net_diff_and_non_contiguous_combined_diff() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("multi-repo");
    fs::create_dir_all(&root).unwrap();
    run_git(&root, &["init", "-b", "main"]);

    fs::write(root.join("alpha.txt"), "line1\n").unwrap();
    run_git(&root, &["add", "alpha.txt"]);
    run_git(&root, &["commit", "-m", "c1: init\n\nDetailed body for c1"]);
    let c1 = run_git(&root, &["rev-parse", "HEAD"]);

    fs::write(root.join("alpha.txt"), "line1\nline2\n").unwrap();
    fs::write(root.join("temp.txt"), "transient\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "c2: add line2 and temp"]);
    let c2 = run_git(&root, &["rev-parse", "HEAD"]);

    fs::remove_file(root.join("temp.txt")).unwrap();
    fs::write(root.join("beta.txt"), "beta\n").unwrap();
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-m", "c3: remove temp and add beta"]);
    let c3 = run_git(&root, &["rev-parse", "HEAD"]);

    fs::write(root.join("alpha.txt"), "line1\nline2\nline3\n").unwrap();
    run_git(&root, &["add", "alpha.txt"]);
    run_git(&root, &["commit", "-m", "c4: add line3"]);
    let c4 = run_git(&root, &["rev-parse", "HEAD"]);

    // 1. Contiguous range [c4, c3, c2]: temp.txt was added in c2 and deleted in c3 -> net change cancels out!
    let contiguous =
        history::changed_files_for_commits(&root, &[c4.clone(), c3.clone(), c2.clone()]).unwrap();
    assert!(contiguous.contiguous);
    let paths: Vec<_> = contiguous
        .files
        .iter()
        .map(|f| f.path.to_string_lossy().into_owned())
        .collect();
    assert_eq!(paths, vec!["alpha.txt", "beta.txt"]);
    let alpha = contiguous
        .files
        .iter()
        .find(|f| f.path == Path::new("alpha.txt"))
        .unwrap();
    let net_diff =
        history::file_diff_for_commits(&root, &[c4.clone(), c3.clone(), c2.clone()], alpha)
            .unwrap();
    assert!(net_diff.contains("+line2"));
    assert!(net_diff.contains("+line3"));

    // 2. Contiguous range reaching root commit [c2, c1] reads body and uses empty tree base.
    let from_root = history::changed_files_for_commits(&root, &[c2.clone(), c1.clone()]).unwrap();
    assert!(from_root.contiguous);
    assert_eq!(
        from_root.bodies.get(&c1).map(String::as_str),
        Some("Detailed body for c1")
    );
    assert!(
        from_root
            .files
            .iter()
            .any(|f| f.path == Path::new("alpha.txt") && f.status == "A")
    );

    // 3. Non-contiguous selection [c4, c2] (skipping c3): combined diff includes both c2 and c4 sections.
    let non_contig = history::changed_files_for_commits(&root, &[c4.clone(), c2.clone()]).unwrap();
    assert!(!non_contig.contiguous);
    assert!(
        non_contig
            .files
            .iter()
            .any(|f| f.path == Path::new("temp.txt"))
    );
    let alpha_nc = non_contig
        .files
        .iter()
        .find(|f| f.path == Path::new("alpha.txt"))
        .unwrap();
    let combined_diff = history::file_diff_for_commits(&root, &[c4, c2], alpha_nc).unwrap();
    assert!(combined_diff.contains("+line2"));
    assert!(combined_diff.contains("+line3"));
    assert!(combined_diff.contains("commit "));
}

#[test]
fn multi_commit_batch_handles_cross_branch_merge_empty_and_rename_commits() {
    let directory = tempdir().unwrap();
    let root = directory.path().join("cross-branch-repo");
    fs::create_dir_all(&root).unwrap();
    run_git(&root, &["init", "-b", "main"]);

    fs::write(root.join("shared.txt"), "v1\n").unwrap();
    run_git(&root, &["add", "shared.txt"]);
    run_git(&root, &["commit", "-m", "root commit\n\nRoot body"]);
    let c1 = run_git(&root, &["rev-parse", "HEAD"]);

    run_git(&root, &["commit", "--allow-empty", "-m", "empty commit"]);
    let c2 = run_git(&root, &["rev-parse", "HEAD"]);

    fs::rename(root.join("shared.txt"), root.join("renamed.txt")).unwrap();
    fs::write(root.join("main_only.txt"), "main\n").unwrap();
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-m", "rename shared and add main_only"]);
    let c3 = run_git(&root, &["rev-parse", "HEAD"]);

    run_git(&root, &["checkout", "-b", "feat", &c1]);
    fs::write(root.join("feat_only.txt"), "feat\n").unwrap();
    run_git(&root, &["add", "feat_only.txt"]);
    run_git(&root, &["commit", "-m", "feat commit"]);
    let c4 = run_git(&root, &["rev-parse", "HEAD"]);

    run_git(&root, &["checkout", "main"]);
    run_git(&root, &["merge", "--no-ff", "feat", "-m", "merge feat"]);
    let c5 = run_git(&root, &["rev-parse", "HEAD"]);

    // Traverse the mainline before applying the limit, but preserve both
    // parents for merge details. An independent branch tip remains in --all.
    let main = history::recent_for_branch_with_traversal(&root, 3, Some("HEAD"), true).unwrap();
    assert_eq!(
        main.iter().map(|c| &c.oid).collect::<Vec<_>>(),
        [&c5, &c3, &c2]
    );
    assert_eq!(main[0].parents, [c3.clone(), c4.clone()]);
    let all = history::recent_for_branch_with_traversal(&root, 10, None, true).unwrap();
    assert!(all.iter().any(|c| c.oid == c4));
    assert!(
        history::recent_for_branch(&root, 10, Some("HEAD"))
            .unwrap()
            .iter()
            .any(|c| c.oid == c4)
    );

    // The single-process log must exactly match the original two-tree comparison.
    for oid in [&c1, &c2, &c3, &c4, &c5] {
        let single = history::changed_files_for_commits(&root, std::slice::from_ref(oid)).unwrap();
        assert_eq!(single.files, history::changed_files(&root, oid).unwrap());
        assert!(single.contiguous);
        assert_eq!(
            single.bodies.get(oid).map(String::as_str),
            (oid == &c1).then_some("Root body")
        );
    }
    let parents =
        history::changed_files_for_commits_with_parents(&root, std::slice::from_ref(&c5), true)
            .unwrap();
    assert_eq!(parents.parent_groups.len(), 2);
    assert_eq!(parents.parent_groups[0].files, parents.files);
    // Non-contiguous cross-branch selection including merge, feat, rename, empty, and root.
    let selected = vec![c5.clone(), c4.clone(), c3.clone(), c2.clone(), c1.clone()];
    let bundle = history::changed_files_for_commits(&root, &selected).unwrap();
    assert_eq!(
        bundle.bodies.get(&c1).map(String::as_str),
        Some("Root body")
    );
    let paths: Vec<_> = bundle
        .files
        .iter()
        .map(|f| f.path.to_string_lossy().into_owned())
        .collect();
    assert!(paths.contains(&"renamed.txt".to_owned()));
    assert!(paths.contains(&"main_only.txt".to_owned()));
    assert!(paths.contains(&"feat_only.txt".to_owned()));

    let feat_file = bundle
        .files
        .iter()
        .find(|f| f.path == Path::new("feat_only.txt"))
        .unwrap();
    // Selecting non-contiguous [c5, c4] should diff feat_only.txt via single batch diff-tree
    // comparing each commit strictly against its first parent.
    let diff = history::file_diff_for_commits(&root, &[c5, c4], feat_file).unwrap();
    assert!(diff.contains("+feat"));
}

#[test]
fn single_commit_read_preserves_paths_and_rejects_missing_shallow_parents() {
    let directory = tempdir().unwrap();
    let root = clone_fixture(&directory, "local");
    let name = if cfg!(windows) {
        "space ü.txt"
    } else {
        "\nname\tü.txt"
    };
    fs::write(root.join(name), "a").unwrap();
    run_git(&root, &["add", "--", name]);
    run_git(&root, &["commit", "-m", "Title\n\nFirst line\n\nLast line"]);
    let oid = run_git(&root, &["rev-parse", "HEAD"]);
    let one = history::changed_files_for_commits(&root, std::slice::from_ref(&oid)).unwrap();
    assert_eq!(one.bodies[&oid], "First line\n\nLast line");
    assert_eq!(one.files[0].path, Path::new(name));
    let shallow = directory.path().join("shallow");
    let out = Command::new("git")
        .args(["clone", "--no-local", "--depth=1", "--no-tags"])
        .arg(githalo::platform::git_path(&root))
        .arg(githalo::platform::git_path(&shallow))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        run_git(&shallow, &["rev-parse", "--is-shallow-repository"]),
        "true"
    );
    assert!(history::changed_files_for_commits(&shallow, &[oid]).is_err());
}

#[test]
fn batch_cherry_pick_and_batch_revert_apply_multiple_commits() {
    use githalo::cherry_pick::{self, CherryPickOutcome};
    use githalo::history_ops::{self, RevertOutcome};
    use githalo::worktree::{WorktreeId, WorktreeTarget};

    let directory = tempdir().unwrap();
    let root = directory.path().join("batch-ops");
    fs::create_dir_all(&root).unwrap();
    run_git(&root, &["init", "-b", "main"]);
    // The application runs its own Git commands without the fixture helper's environment.
    run_git(&root, &["config", "--local", "user.name", "Tester"]);
    run_git(
        &root,
        &["config", "--local", "user.email", "tester@example.com"],
    );
    run_git(&root, &["config", "--local", "commit.gpgSign", "false"]);

    fs::write(root.join("base.txt"), "base\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "base"]);

    run_git(&root, &["checkout", "-b", "feature"]);
    fs::write(root.join("f1.txt"), "one\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "feat: one"]);
    let f1 = run_git(&root, &["rev-parse", "HEAD"]);

    fs::write(root.join("f2.txt"), "two\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "feat: two"]);
    let f2 = run_git(&root, &["rev-parse", "HEAD"]);

    run_git(&root, &["checkout", "main"]);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.canonicalize().unwrap(),
        path_revision: 1,
    };

    // Batch cherry-pick oldest -> newest onto main
    let outcome = cherry_pick::execute_batch(&target, &[f1, f2], true).unwrap();
    assert!(matches!(outcome, CherryPickOutcome::Applied { .. }));
    assert!(root.join("f1.txt").exists());
    assert!(root.join("f2.txt").exists());

    let main_log = history::recent_for_branch(&root, 20, Some("main")).unwrap();
    assert_eq!(main_log.len(), 3);
    let newest = main_log[0].oid.clone();
    let second = main_log[1].oid.clone();

    // Batch revert newest -> oldest on main
    let rev = history_ops::execute_revert_batch(&target, &[newest, second]).unwrap();
    assert!(matches!(rev, RevertOutcome::Reverted { .. }));
    assert!(!root.join("f1.txt").exists());
    assert!(!root.join("f2.txt").exists());
}

#[test]
fn containing_refs_sorts_head_local_branches_remote_branches_and_tags() {
    use githalo::history::CommitRefKind;

    let directory = tempdir().unwrap();
    let root = directory.path().join("contains-repo");
    fs::create_dir_all(&root).unwrap();
    run_git(&root, &["init", "-b", "main"]);

    fs::write(root.join("a.txt"), "base\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "base"]);
    let base_oid = run_git(&root, &["rev-parse", "HEAD"]);

    run_git(&root, &["branch", "release/31.40"]);
    run_git(&root, &["tag", "v1.0.0"]);

    run_git(&root, &["checkout", "-b", "release/31.41"]);
    fs::write(root.join("b.txt"), "only-41\n").unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "only on 31.41"]);
    let tip_41 = run_git(&root, &["rev-parse", "HEAD"]);
    run_git(
        &root,
        &["update-ref", "refs/remotes/origin/main", &base_oid],
    );

    let base_refs = history::containing_refs(&root, &base_oid).unwrap();
    assert_eq!(
        base_refs
            .iter()
            .map(|r| (r.name.as_str(), r.kind))
            .collect::<Vec<_>>(),
        [
            ("release/31.41", CommitRefKind::Head),
            ("main", CommitRefKind::LocalBranch),
            ("release/31.40", CommitRefKind::LocalBranch),
            ("origin/main", CommitRefKind::RemoteBranch),
            ("v1.0.0", CommitRefKind::Tag),
        ],
    );

    let tip_refs = history::containing_refs(&root, &tip_41).unwrap();
    assert_eq!(tip_refs.len(), 1);
    assert_eq!(tip_refs[0].name, "release/31.41");
    assert_eq!(tip_refs[0].kind, CommitRefKind::Head);
}

#[test]
fn full_context_diff_returns_entire_file_and_supports_staging_single_block() {
    use githalo::staging::{self, DiffSide};
    use githalo::worktree::{WorktreeId, WorktreeTarget};

    let directory = tempdir().unwrap();
    let root = directory.path().join("full-context-repo");
    fs::create_dir_all(&root).unwrap();
    run_git(&root, &["init", "-b", "main"]);
    run_git(&root, &["config", "user.name", "Tester"]);
    run_git(&root, &["config", "user.email", "tester@example.com"]);

    let base_lines: Vec<String> = (1..=30).map(|i| format!("line {i:02}")).collect();
    fs::write(root.join("big.txt"), format!("{}\n", base_lines.join("\n"))).unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "base 30 lines"]);

    let mut commit_lines = base_lines.clone();
    commit_lines[3] = "line 04 commit-edit".to_owned();
    commit_lines[25] = "line 26 commit-edit".to_owned();
    fs::write(
        root.join("big.txt"),
        format!("{}\n", commit_lines.join("\n")),
    )
    .unwrap();
    run_git(&root, &["add", "."]);
    run_git(&root, &["commit", "-m", "two distant edits"]);
    let head_oid = run_git(&root, &["rev-parse", "HEAD"]);
    let file = ChangedFile {
        path: PathBuf::from("big.txt"),
        status: "M".to_owned(),
        previous_path: None,
    };

    let compact = history::file_diff_for_commits_with_context(
        &root,
        std::slice::from_ref(&head_oid),
        &file,
        false,
    )
    .unwrap();
    assert!(!compact.contains(" line 15"));
    assert_eq!(compact.lines().filter(|l| l.starts_with("@@ ")).count(), 2);

    let full =
        history::file_diff_for_commits_with_context(&root, &[head_oid], &file, true).unwrap();
    assert!(full.contains(" line 01"));
    assert!(full.contains(" line 15"));
    assert!(full.contains(" line 30"));
    assert_eq!(full.lines().filter(|l| l.starts_with("@@ ")).count(), 1);

    // 工作区再做两处分散修改，校验全上下文获取和按块暂存并发确认（confirm_diff）
    let mut work_lines = commit_lines;
    work_lines[1] = "line 02 work-edit".to_owned();
    work_lines[27] = "line 28 work-edit".to_owned();
    fs::write(root.join("big.txt"), format!("{}\n", work_lines.join("\n"))).unwrap();

    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.canonicalize().unwrap(),
        path_revision: 1,
    };
    let snap = staging::changes(&target).unwrap();
    let work_file = snap
        .unstaged
        .iter()
        .find(|f| f.path == Path::new("big.txt"))
        .unwrap()
        .clone();

    let compact_work =
        staging::diff_with_context(&snap, DiffSide::Unstaged, &work_file, false).unwrap();
    assert!(!compact_work.full_context);
    assert!(!compact_work.text.contains(" line 15"));

    let full_work =
        staging::diff_with_context(&snap, DiffSide::Unstaged, &work_file, true).unwrap();
    assert!(full_work.full_context);
    assert!(full_work.text.contains(" line 01"));
    assert!(full_work.text.contains(" line 15"));
    assert!(full_work.text.contains(" line 30"));

    // 仅暂存第 2 个修改块（line 28），confirm_diff 须正常识别 full_context 并精准写入暂存区
    staging::apply_diff_block_to_index(&target, &full_work, 1, false).unwrap();

    let after = staging::changes(&target).unwrap();
    let staged_entry = after
        .staged
        .iter()
        .find(|f| f.path == Path::new("big.txt"))
        .expect("line 28 staged")
        .clone();
    let unstaged_entry = after
        .unstaged
        .iter()
        .find(|f| f.path == Path::new("big.txt"))
        .expect("line 02 remains unstaged")
        .clone();

    let staged_diff =
        staging::diff_with_context(&after, DiffSide::Staged, &staged_entry, false).unwrap();
    assert!(staged_diff.text.contains("+line 28 work-edit"));
    assert!(!staged_diff.text.contains("+line 02 work-edit"));

    let remaining_unstaged =
        staging::diff_with_context(&after, DiffSide::Unstaged, &unstaged_entry, false).unwrap();
    assert!(remaining_unstaged.text.contains("+line 02 work-edit"));
    assert!(!remaining_unstaged.text.contains("+line 28 work-edit"));
}

mod snapshot_actions {
    use super::*;
    use githalo::history_ops::{FileVersion, RestoreState};
    use githalo::worktree::{WorktreeId, WorktreeTarget};

    fn version(root: &Path, commit: &str, path: &str) -> FileVersion {
        FileVersion {
            target: WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root: root.to_owned(),
                path_revision: 1,
            },
            commit: commit.into(),
            path: path.into(),
            blob: run_git(root, &["rev-parse", &format!("{commit}:{path}")]),
            executable: false,
        }
    }

    #[test]
    fn staged_and_unstaged_edits_are_distinct_and_restore_never_stages() {
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        // The fixture helper ignores system config, but the application honors it.
        // Pin the working-tree conversion for both invocations of Git.
        run_git(&root, &["config", "--local", "core.autocrlf", "false"]);
        let head = run_git(&root, &["rev-parse", "HEAD"]);
        let old = run_git(&root, &["rev-parse", "HEAD~1"]);
        let file = version(&root, &old, "src/main.rs");
        let path = root.join(&file.path);
        assert!(file.review_restore(|| false).is_err());
        assert_eq!(
            file.review_restore(|| true).unwrap().state(),
            RestoreState::Clean
        );
        fs::write(&path, "staged").unwrap();
        run_git(&root, &["add", "--", "src/main.rs"]);
        let index = run_git(&root, &["ls-files", "-s"]);
        assert_eq!(
            file.review_restore(|| true).unwrap().state(),
            RestoreState::Clean
        );
        fs::write(&path, "local one").unwrap();
        let first = file.review_restore(|| true).unwrap();
        assert_eq!(first.state(), RestoreState::Modified);
        fs::write(&path, "local two").unwrap();
        assert!(first.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"local two");
        let next = file.review_restore(|| true).unwrap();
        next.restore().unwrap();
        assert_eq!(run_git(&root, &["hash-object", "src/main.rs"]), file.blob);
        assert_eq!(run_git(&root, &["rev-parse", "HEAD"]), head);
        assert_eq!(run_git(&root, &["ls-files", "-s"]), index);
        assert_eq!(
            file.review_restore(|| true).unwrap().state(),
            RestoreState::Identical
        );
    }

    #[test]
    fn literal_binary_export_and_missing_file_restore_ignore_preview_limits() {
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        let name = "new/档案[1].bin";
        let path = root.join(name);
        fs::create_dir(path.parent().unwrap()).unwrap();
        let mut bytes = vec![0xff; 3 * 1024 * 1024 + 1];
        bytes[..4].copy_from_slice(&[0, 0xff, b'\r', b'\n']);
        fs::write(&path, &bytes).unwrap();
        run_git(&root, &["--literal-pathspecs", "add", "--", name]);
        let tree = run_git(&root, &["write-tree"]);
        let file = version(&root, &tree, name);
        run_git(&root, &["--literal-pathspecs", "reset", "HEAD", "--", name]);
        fs::write(&path, "mine").unwrap();
        let copy = dir.path().join("export.bin");
        file.save_as(&copy).unwrap();
        assert_eq!(fs::read(&copy).unwrap(), bytes);
        assert!(file.save_as(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"mine");
        let untracked = file.review_restore(|| true).unwrap();
        assert_eq!(untracked.state(), RestoreState::Untracked);
        fs::remove_file(&path).unwrap();
        fs::remove_dir(path.parent().unwrap()).unwrap();
        assert!(untracked.restore().is_err());
        let missing = file.review_restore(|| true).unwrap();
        assert_eq!(missing.state(), RestoreState::Missing);
        missing.restore().unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(run_git(&root, &["ls-files", "new"]).is_empty());
    }

    #[test]
    fn rejects_stale_index_and_wrong_blob_or_path_without_modifying_destination() {
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        let old = run_git(&root, &["rev-parse", "HEAD~1"]);
        let mut file = version(&root, &old, "src/main.rs");
        let path = root.join(&file.path);
        fs::write(&path, "draft").unwrap();
        let review = file.review_restore(|| true).unwrap();
        run_git(&root, &["add", "src/main.rs"]);
        assert!(review.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"draft");
        let copy = dir.path().join("existing");
        fs::write(&copy, "keep").unwrap();
        file.blob = run_git(&root, &["rev-parse", "HEAD:README.md"]);
        for path in [
            "src/main.rs",
            ".git/config",
            "../existing",
            "src",
            ":(glob)**",
        ] {
            file.path = path.into();
            assert!(file.review_restore(|| true).is_err());
            assert!(file.save_as(&copy).is_err());
        }
        assert_eq!(fs::read(copy).unwrap(), b"keep");
    }

    #[test]
    fn export_uses_stored_bytes_and_restore_honors_checkout_line_endings() {
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        let head = run_git(&root, &["rev-parse", "HEAD"]);
        let file = version(&root, &head, "README.md");
        let path = root.join(&file.path);
        fs::write(root.join(".gitattributes"), "README.md text eol=crlf\n").unwrap();
        let copy = dir.path().join("alternative.md");
        fs::write(&copy, "previous").unwrap();
        file.save_as(&copy).unwrap();
        let raw = fs::read_to_string(copy).unwrap();
        assert!(raw.contains('\n') && !raw.contains('\r'));
        fs::remove_file(&path).unwrap();
        let review = file.review_restore(|| true).unwrap();
        fs::write(&path, "new arrival").unwrap();
        assert!(review.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"new arrival");
        fs::remove_file(&path).unwrap();
        file.review_restore(|| true).unwrap().restore().unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            raw.replace('\n', "\r\n")
        );
    }

    #[test]
    fn stale_head_or_oversized_local_file_cannot_be_replaced() {
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        let old = run_git(&root, &["rev-parse", "HEAD~1"]);
        let file = version(&root, &old, "src/main.rs");
        let path = root.join(&file.path);
        let review = file.review_restore(|| true).unwrap();
        let before = fs::read(&path).unwrap();
        run_git(&root, &["switch", "-c", "same-commit-different-branch"]);
        assert!(review.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::File::create(&path)
            .unwrap()
            .set_len(256 * 1024 * 1024 + 1)
            .unwrap();
        assert!(file.review_restore(|| true).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_restore_respects_an_existing_writer_and_releases_its_own_handle() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        run_git(&root, &["config", "--local", "core.autocrlf", "true"]);
        let old = run_git(&root, &["rev-parse", "HEAD~1"]);
        let file = version(&root, &old, "src/main.rs");
        let path = root.join(&file.path);
        let before = fs::read(&path).unwrap();
        let review = file.review_restore(|| true).unwrap();
        let writer = fs::File::options()
            .write(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        assert!(review.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        drop(writer);
        review.restore().unwrap();
        assert_eq!(run_git(&root, &["hash-object", "src/main.rs"]), file.blob);
    }

    #[cfg(unix)]
    #[test]
    fn respects_editor_lock_and_restores_executable_bit_for_literal_name() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        run_git(&root, &["config", "--local", "core.autocrlf", "false"]);
        let name = ":(glob)*.sh";
        let path = root.join(name);
        fs::write(&path, "echo ok\n").unwrap();
        fs::write(root.join("other.sh"), "keep").unwrap();
        run_git(
            &root,
            &["--literal-pathspecs", "add", "--chmod=+x", "--", name],
        );
        let tree = run_git(&root, &["write-tree"]);
        let mut file = version(&root, &tree, name);
        file.executable = true;
        fs::write(&path, "modified").unwrap();
        let review = file.review_restore(|| true).unwrap();
        let handle = fs::File::open(&path).unwrap();
        handle.try_lock().unwrap();
        assert!(review.restore().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"modified");
        handle.unlock().unwrap();
        review.restore().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"echo ok\n");
        assert_ne!(path.metadata().unwrap().permissions().mode() & 0o100, 0);
        assert_eq!(fs::read(root.join("other.sh")).unwrap(), b"keep");
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_links_or_writes_into_a_nested_worktree() {
        use std::os::unix::fs::symlink;
        let dir = tempdir().unwrap();
        let root = clone_fixture(&dir, "base");
        let old = run_git(&root, &["rev-parse", "HEAD~1"]);
        let file = version(&root, &old, "src/main.rs");
        let outside = dir.path().join("main.rs");
        fs::write(&outside, "keep").unwrap();
        let review = file.review_restore(|| true).unwrap();
        fs::rename(root.join("src"), root.join("original")).unwrap();
        symlink(dir.path(), root.join("src")).unwrap();
        assert!(review.restore().is_err());
        assert!(file.review_restore(|| true).is_err());
        fs::remove_file(root.join("src")).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        symlink(&outside, root.join(&file.path)).unwrap();
        assert!(file.review_restore(|| true).is_err());
        fs::remove_file(root.join(&file.path)).unwrap();
        fs::create_dir(root.join("src/.git")).unwrap();
        assert!(file.review_restore(|| true).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"keep");
    }
}
