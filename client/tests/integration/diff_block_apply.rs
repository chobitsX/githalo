//! End-to-end integration tests against real Git repositories for:
//! 1. Single diff-block accept / append / undo in "Compare with Local" & "Compare Before with Local".
//! 2. Single diff-block revert (to working tree), stage (into index), and unstage (back to HEAD)
//!    in the Commit workspace diff.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use githalo::{
    diff_apply::{
        DiffBlockKind, apply_diff_block_to_local_file, parse_diff_blocks, restore_local_file_bytes,
    },
    diff_text::DiffEncoding,
    history::{self, ChangedFile, diff_commit_file_with_local},
    staging::{self, DiffSide},
    worktree::{WorktreeId, WorktreeTarget},
};

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn setup_repo() -> (tempfile::TempDir, PathBuf, WorktreeTarget) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["config", "user.name", "GitHalo Tester"]);
    git(&root, &["config", "user.email", "tester@githalo.dev"]);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    (dir, root, target)
}

fn gbk(text: &str) -> Vec<u8> {
    let (encoded, _, errors) = encoding_rs::GBK.encode(text);
    assert!(!errors);
    encoded.into_owned()
}

fn index_bytes(root: &Path) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(root)
        .args(["show", ":demo.cpp"])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

fn commit_demo(root: &Path, bytes: &[u8]) {
    git(root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join("demo.cpp"), bytes).unwrap();
    git(root, &["add", "demo.cpp"]);
    git(root, &["commit", "-m", "baseline"]);
}

#[test]
fn gbk_diff_displays_both_sides_and_round_trips_selected_hunks() {
    let (_dir, root, target) = setup_repo();
    let gap = "int x;\n".repeat(10);
    let old = gbk(&format!("// 中文注释\n{gap}// 原文\n"));
    let new = gbk(&format!("// 修改后的中文注释\n{gap}// 新内容\n"));
    assert_eq!(&old[3..11], b"\xd6\xd0\xce\xc4\xd7\xa2\xca\xcd");
    commit_demo(&root, &old);
    fs::write(root.join("demo.cpp"), &new).unwrap();

    let snap = staging::changes(&target).unwrap();
    let diff = staging::diff(&snap, DiffSide::Unstaged, &snap.unstaged[0]).unwrap();
    assert_eq!(diff.hunks.len(), 2);
    for text in [&diff.text, &diff.hunks[0].text] {
        assert!(
            text.contains("-// 中文注释\n+// 修改后的中文注释\n"),
            "{text}"
        );
        assert!(!text.contains('\u{fffd}'));
    }
    staging::update_index(&target, &diff, &[diff.hunks[0].id]).unwrap();
    assert_eq!(
        index_bytes(&root),
        gbk(&format!("// 修改后的中文注释\n{gap}// 原文\n"))
    );

    let snap = staging::changes(&target).unwrap();
    let staged = staging::diff(&snap, DiffSide::Staged, &snap.staged[0]).unwrap();
    assert!(staged.text.contains("+// 修改后的中文注释"));
    staging::update_index(&target, &staged, &[staged.hunks[0].id]).unwrap();
    assert_eq!(index_bytes(&root), old);
    assert_eq!(fs::read(root.join("demo.cpp")).unwrap(), new);
}

#[test]
fn gbk_block_preserves_mixed_line_endings_in_the_index() {
    let (_dir, root, target) = setup_repo();
    let old = gbk("first\n// 旧内容\r\nlast\n");
    let new = gbk("first\n// 新内容\r\nlast\n");
    commit_demo(&root, &old);
    fs::write(root.join("demo.cpp"), &new).unwrap();
    let snap = staging::changes(&target).unwrap();
    let diff = staging::diff(&snap, DiffSide::Unstaged, &snap.unstaged[0]).unwrap();
    staging::apply_diff_block_to_index(&target, &diff, 0, false).unwrap();
    assert_eq!(index_bytes(&root), new);
    let snap = staging::changes(&target).unwrap();
    let diff = staging::diff(&snap, DiffSide::Staged, &snap.staged[0]).unwrap();
    staging::apply_diff_block_to_index(&target, &diff, 0, false).unwrap();
    assert_eq!(index_bytes(&root), old);
}

#[test]
fn gbk_partial_block_stage_and_unstage_preserve_original_bytes() {
    let (_dir, root, target) = setup_repo();
    let old = gbk("int x;\r\n// 原文");
    let new = gbk("// 中文注释\r\nint x;\r\n// 修改后的中文注释");
    commit_demo(&root, &old);
    fs::write(root.join("demo.cpp"), &new).unwrap();
    let snap = staging::changes(&target).unwrap();
    let diff = staging::diff(&snap, DiffSide::Unstaged, &snap.unstaged[0]).unwrap();
    assert_eq!(diff.hunks.len(), 1);
    staging::apply_diff_block_to_index(&target, &diff, 0, false).unwrap();
    assert_eq!(index_bytes(&root), gbk("// 中文注释\r\nint x;\r\n// 原文"));

    let snap = staging::changes(&target).unwrap();
    let staged = staging::diff(&snap, DiffSide::Staged, &snap.staged[0]).unwrap();
    staging::apply_diff_block_to_index(&target, &staged, 0, false).unwrap();
    assert_eq!(index_bytes(&root), old);
    assert_eq!(fs::read(root.join("demo.cpp")).unwrap(), new);
}

#[test]
fn gbk_local_compare_history_and_saved_patch_keep_display_separate_from_writes() {
    let (_dir, root, target) = setup_repo();
    let old = gbk("// 中文注释\r\nconst char* s = \"原值\";");
    let new = gbk("// 修改后的中文注释\r\nconst char* s = \"新值\";");
    let path = root.join("demo.cpp");
    commit_demo(&root, &old);
    let base = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(&path, &new).unwrap();
    let file = ChangedFile {
        path: "demo.cpp".into(),
        previous_path: None,
        status: "M".into(),
    };
    let cmp = diff_commit_file_with_local(&root, std::slice::from_ref(&base), &file, false, None)
        .unwrap();
    assert!(cmp.diff.contains("-// 中文注释\r\n"));
    assert!(cmp.diff.contains("+// 修改后的中文注释\r\n"));
    assert!(cmp.diff.contains("\"新值\";"));
    let outcome =
        apply_diff_block_to_local_file(&root, &file.path, &cmp.patch_bytes, 0, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), old);
    restore_local_file_bytes(&root, &file.path, outcome.previous_bytes.as_deref()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), new);

    git(&root, &["commit", "-am", "update"]);
    let oid = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let oids = std::slice::from_ref(&oid);
    let files = std::slice::from_ref(&file);
    for display in [
        history::file_diff(&root, &oid, &file).unwrap(),
        history::compare_file_diff(&root, &base, &oid, &file).unwrap(),
        history::build_files_patch(&root, oids, files, false, None).unwrap(),
    ] {
        assert!(display.contains("-// 中文注释\r\n"));
        assert!(display.contains("+// 修改后的中文注释\r\n"));
    }
    let patch = history::build_files_patch_bytes(&root, oids, files, false, None).unwrap();
    fs::write(root.join("saved.patch"), patch).unwrap();
    git(&root, &["apply", "--reverse", "saved.patch"]);
    assert_eq!(fs::read(&path).unwrap(), old);
    git(&root, &["apply", "saved.patch"]);
    assert_eq!(fs::read(&path).unwrap(), new);
    // External git apply changed the worktree timestamps without updating the index.
    git(&root, &["update-index", "--refresh"]);
    let result =
        githalo::history_ops::apply_commit_file_changes(&target, oids, files, true, None).unwrap();
    assert!(!result.had_conflicts);
    assert_eq!(fs::read(&path).unwrap(), old);
}

#[test]
fn gbk_override_is_display_only_even_for_ambiguous_utf8_and_deleted_files() {
    let (_dir, root, target) = setup_repo();
    let old = gbk("// 隆\n");
    let new = gbk("// 隆隆\n");
    commit_demo(&root, &old);
    let path = root.join("demo.cpp");
    fs::write(&path, &new).unwrap();
    let snap = staging::changes(&target).unwrap();
    let diff = staging::diff(&snap, DiffSide::Unstaged, &snap.unstaged[0]).unwrap();
    let original = diff.clone();
    assert!(diff.text.contains("+// ¡¡"));
    for encoding in [DiffEncoding::Gbk, DiffEncoding::Gb18030] {
        assert!(diff.display_text(encoding).contains("+// 隆隆"));
    }
    assert_eq!(diff.display_text(DiffEncoding::Utf8), diff.text);
    assert_eq!(diff, original);
    assert_eq!(index_bytes(&root), old);
    assert_eq!(fs::read(&path).unwrap(), new);
    staging::apply_diff_block_to_index(&target, &diff, 0, false).unwrap();
    assert_eq!(index_bytes(&root), new);

    fs::remove_file(&path).unwrap();
    let file = ChangedFile {
        path: "demo.cpp".into(),
        previous_path: None,
        status: "D".into(),
    };
    let oid = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    let cmp = diff_commit_file_with_local(&root, &[oid], &file, false, None).unwrap();
    assert!(cmp.diff.contains("+++ /dev/null"));
    apply_diff_block_to_local_file(&root, &file.path, &cmp.patch_bytes, 0, false).unwrap();
    assert_eq!(fs::read(&path).unwrap(), old);
}

#[test]
fn gbk_and_utf8_changes_survive_full_context_and_block_revert() {
    let (_dir, root, target) = setup_repo();
    let path = root.join("demo.cpp");
    let prefix = gbk("int function() { // 函数名\n    a();\n    b();\n    c();\n    d();\n");
    let old = [prefix.as_slice(), &gbk("    // 中文注释\n}\n")].concat();
    let new = [prefix.as_slice(), "    // 修改后的中文注释\n}\n".as_bytes()].concat();
    commit_demo(&root, &old);
    fs::write(&path, &new).unwrap();
    let snap = staging::changes(&target).unwrap();
    let diff = staging::diff(&snap, DiffSide::Unstaged, &snap.unstaged[0]).unwrap();
    // Git may trim non-UTF-8 function names before returning the patch.
    assert!(diff.hunks[0].header.contains("int function()"));
    assert!(
        diff.hunks[0]
            .text
            .contains("-    // 中文注释\n+    // 修改后的中文注释")
    );
    let full =
        staging::diff_with_context(&snap, DiffSide::Unstaged, &snap.unstaged[0], true).unwrap();
    assert!(full.text.contains("// 函数名"));
    assert!(full.text.contains("+    // 修改后的中文注释"));
    apply_diff_block_to_local_file(
        &root,
        Path::new("demo.cpp"),
        diff.patch_bytes().unwrap(),
        0,
        false,
    )
    .unwrap();
    assert_eq!(fs::read(&path).unwrap(), old);
}

#[test]
fn local_compare_applies_individual_blocks_with_append_and_undo() {
    let (_dir, root, _target) = setup_repo();

    let v1 = concat!(
        "line 1: header\n",
        "\tline 2: old_config = '旧配置';\n",
        "line 3: keep\n",
        "line 4: keep\n",
        "line 5: keep\n",
        "line 6: old_helper();\n",
        "line 7: footer\n",
    );
    fs::write(root.join("app.js"), v1).unwrap();
    git(&root, &["add", "app.js"]);
    git(&root, &["commit", "-m", "v1"]);
    let v1_oid = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

    // Local working tree differs in 3 distinct blocks:
    // - block 0 (Modified): line 2 changed
    // - block 1 (Added): extra line inserted after line 3
    // - block 2 (Removed): line 6 deleted
    let local_v2 = concat!(
        "line 1: header\n",
        "\tline 2: new_config = '新配置';\n",
        "line 3: keep\n",
        "line 3.5: local_only_addition();\n",
        "line 4: keep\n",
        "line 5: keep\n",
        "line 7: footer\n",
    );
    fs::write(root.join("app.js"), local_v2).unwrap();

    let file = ChangedFile {
        path: PathBuf::from("app.js"),
        status: "M".to_owned(),
        previous_path: None,
    };
    let cmp = diff_commit_file_with_local(&root, std::slice::from_ref(&v1_oid), &file, false, None)
        .unwrap();
    let blocks = parse_diff_blocks(&cmp.diff);
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
    assert_eq!(blocks[1].kind, DiffBlockKind::Added);
    assert_eq!(blocks[2].kind, DiffBlockKind::Removed);

    // 1. Apply block 2 (Removed -> re-insert `line 6: old_helper();`)
    let out_restore =
        apply_diff_block_to_local_file(&root, Path::new("app.js"), &cmp.patch_bytes, 2, false)
            .unwrap();
    assert_eq!(
        out_restore.previous_bytes.as_deref(),
        Some(local_v2.as_bytes())
    );
    let content_after_restore = fs::read_to_string(root.join("app.js")).unwrap();
    assert!(content_after_restore.contains("line 6: old_helper();\n"));
    assert!(content_after_restore.contains("line 3.5: local_only_addition();\n"));
    assert!(content_after_restore.contains("\tline 2: new_config = '新配置';\n"));

    // 2. Undo restores exact original bytes
    restore_local_file_bytes(
        &root,
        Path::new("app.js"),
        out_restore.previous_bytes.as_deref(),
    )
    .unwrap();
    assert_eq!(fs::read_to_string(root.join("app.js")).unwrap(), local_v2);

    // 3. Apply block 0 with append = true keeps local line AND appends historical line
    let _ = apply_diff_block_to_local_file(&root, Path::new("app.js"), &cmp.patch_bytes, 0, true)
        .unwrap();
    let content_after_append = fs::read_to_string(root.join("app.js")).unwrap();
    assert!(
        content_after_append
            .contains("\tline 2: new_config = '新配置';\n\tline 2: old_config = '旧配置';\n")
    );

    // 4. Re-diff and apply Added block to remove local-only addition
    let cmp2 = diff_commit_file_with_local(&root, &[v1_oid], &file, false, None).unwrap();
    let blocks2 = parse_diff_blocks(&cmp2.diff);
    let added_idx = blocks2
        .iter()
        .position(|b| {
            b.kind == DiffBlockKind::Added
                && b.new_lines
                    .iter()
                    .any(|l| l.contains("local_only_addition"))
        })
        .expect("find local addition block");
    let _ = apply_diff_block_to_local_file(
        &root,
        Path::new("app.js"),
        &cmp2.patch_bytes,
        added_idx,
        false,
    )
    .unwrap();
    let final_content = fs::read_to_string(root.join("app.js")).unwrap();
    assert!(!final_content.contains("local_only_addition"));
}

#[test]
fn working_diff_supports_single_block_stage_unstage_and_revert() {
    let (_dir, root, target) = setup_repo();

    let base = concat!(
        "alpha\n",
        "beta\n",
        "gamma\n",
        "delta\n",
        "epsilon\n",
        "zeta\n",
    );
    fs::write(root.join("notes.txt"), base).unwrap();
    git(&root, &["add", "notes.txt"]);
    git(&root, &["commit", "-m", "base"]);

    // Modify two separate blocks inside the SAME hunk (separated by only 1 context line)
    let modified = concat!(
        "alpha\n",
        "beta-changed\n",
        "gamma\n",
        "delta-changed\n",
        "epsilon\n",
        "zeta\n",
    );
    fs::write(root.join("notes.txt"), modified).unwrap();

    // Verify both blocks are inside 1 hunk, yet staging block 0 stages ONLY `beta-changed`!
    let snap = staging::changes(&target).unwrap();
    let unstaged_file = snap.unstaged[0].clone();
    let unstaged_diff = staging::diff(&snap, DiffSide::Unstaged, &unstaged_file).unwrap();
    assert_eq!(unstaged_diff.hunks.len(), 1);
    assert_eq!(parse_diff_blocks(&unstaged_diff.text).len(), 2);

    // Stage only block 0 (`beta-changed`) into Index
    staging::apply_diff_block_to_index(&target, &unstaged_diff, 0, false).unwrap();

    let index_after_stage = git(&root, &["show", ":notes.txt"]);
    assert_eq!(
        index_after_stage,
        concat!(
            "alpha\n",
            "beta-changed\n",
            "gamma\n",
            "delta\n",
            "epsilon\n",
            "zeta\n",
        )
    );
    // Working tree still untouched
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        modified
    );

    // Now revert remaining unstaged block 0 (`delta-changed`) back to Index
    let snap2 = staging::changes(&target).unwrap();
    let unstaged_diff2 = staging::diff(&snap2, DiffSide::Unstaged, &snap2.unstaged[0]).unwrap();
    assert_eq!(parse_diff_blocks(&unstaged_diff2.text).len(), 1);
    let revert_out = apply_diff_block_to_local_file(
        &root,
        Path::new("notes.txt"),
        unstaged_diff2.patch_bytes().unwrap(),
        0,
        false,
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        index_after_stage
    );

    // Undo the working-tree revert
    restore_local_file_bytes(
        &root,
        Path::new("notes.txt"),
        revert_out.previous_bytes.as_deref(),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        modified
    );

    // Finally unstage block 0 from Staged diff (restoring Index to HEAD without touching working tree)
    let snap3 = staging::changes(&target).unwrap();
    let staged_diff = staging::diff(&snap3, DiffSide::Staged, &snap3.staged[0]).unwrap();
    assert_eq!(parse_diff_blocks(&staged_diff.text).len(), 1);
    staging::apply_diff_block_to_index(&target, &staged_diff, 0, false).unwrap();

    let index_after_unstage = git(&root, &["show", ":notes.txt"]);
    assert_eq!(index_after_unstage, base);
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        modified
    );
}
