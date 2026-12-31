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
    history::{ChangedFile, diff_commit_file_with_local},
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
    let blocks = parse_diff_blocks(cmp.diff.as_bytes());
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
    assert_eq!(blocks[1].kind, DiffBlockKind::Added);
    assert_eq!(blocks[2].kind, DiffBlockKind::Removed);

    // 1. Apply block 2 (Removed -> re-insert `line 6: old_helper();`)
    let out_restore =
        apply_diff_block_to_local_file(&root, Path::new("app.js"), &cmp.diff, 2, false).unwrap();
    assert_eq!(
        out_restore.previous_bytes.as_deref(),
        Some(local_v2.as_bytes())
    );
    let content_after_restore = fs::read_to_string(root.join("app.js")).unwrap();
    assert!(content_after_restore.contains("line 6: old_helper();\n"));
    assert!(content_after_restore.contains("line 3.5: local_only_addition();\n"));
    assert!(content_after_restore.contains("\tline 2: new_config = '新配置';\n"));

    // 2. Undo restores exact original bytes
    restore_local_file_bytes(&root, Path::new("app.js"), &out_restore).unwrap();
    assert_eq!(fs::read_to_string(root.join("app.js")).unwrap(), local_v2);

    // 3. Apply block 0 with append = true keeps local line AND appends historical line
    let _ = apply_diff_block_to_local_file(&root, Path::new("app.js"), &cmp.diff, 0, true).unwrap();
    let content_after_append = fs::read_to_string(root.join("app.js")).unwrap();
    assert!(
        content_after_append
            .contains("\tline 2: new_config = '新配置';\n\tline 2: old_config = '旧配置';\n")
    );

    // 4. Re-diff and apply Added block to remove local-only addition
    let cmp2 = diff_commit_file_with_local(&root, &[v1_oid], &file, false, None).unwrap();
    let blocks2 = parse_diff_blocks(cmp2.diff.as_bytes());
    let added_idx = blocks2
        .iter()
        .position(|b| {
            b.kind == DiffBlockKind::Added
                && b.new_lines.iter().any(|l| {
                    l.windows(b"local_only_addition".len())
                        .any(|w| w == b"local_only_addition")
                })
        })
        .expect("find local addition block");
    let _ =
        apply_diff_block_to_local_file(&root, Path::new("app.js"), &cmp2.diff, added_idx, false)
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
    assert_eq!(parse_diff_blocks(unstaged_diff.text.as_bytes()).len(), 2);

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
    assert_eq!(parse_diff_blocks(unstaged_diff2.text.as_bytes()).len(), 1);
    let revert_out = apply_diff_block_to_local_file(
        &root,
        Path::new("notes.txt"),
        &unstaged_diff2.text,
        0,
        false,
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        index_after_stage
    );

    // Undo the working-tree revert
    restore_local_file_bytes(&root, Path::new("notes.txt"), &revert_out).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        modified
    );

    // Finally unstage block 0 from Staged diff (restoring Index to HEAD without touching working tree)
    let snap3 = staging::changes(&target).unwrap();
    let staged_diff = staging::diff(&snap3, DiffSide::Staged, &snap3.staged[0]).unwrap();
    assert_eq!(parse_diff_blocks(staged_diff.text.as_bytes()).len(), 1);
    staging::apply_diff_block_to_index(&target, &staged_diff, 0, false).unwrap();

    let index_after_unstage = git(&root, &["show", ":notes.txt"]);
    assert_eq!(index_after_unstage, base);
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        modified
    );
}

fn blob(root: &Path, spec: &str) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(root)
        .args(["cat-file", "blob", spec])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

fn chinese(text: &str) -> Vec<u8> {
    let (bytes, _, errors) = encoding_rs::GB18030.encode(text);
    assert!(!errors);
    bytes.into_owned()
}

#[test]
fn legacy_chinese_diff_keeps_original_bytes_through_stage_restore_and_undo() {
    use githalo::project_files::TextEncoding;
    let (_dir, root, target) = setup_repo();
    let path = Path::new("demo.cpp");
    let base = chinese("// 中文注释\r\nline\r\nend");
    let edited = chinese("// 修改后的中文注释\r\nline\r\n// 追加中文😀\r\nend");
    let one = chinese("// 修改后的中文注释\r\nline\r\nend");
    fs::write(root.join(path), &base).unwrap();
    git(
        &root,
        &["-c", "core.autocrlf=false", "add", "--", "demo.cpp"],
    );
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["commit", "-m", "legacy"]);
    let oid = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(root.join(path), &edited).unwrap();
    let read = |side, full| {
        let snapshot = staging::changes(&target).unwrap();
        let file = if side == DiffSide::Unstaged {
            &snapshot.unstaged[0]
        } else {
            &snapshot.staged[0]
        };
        staging::diff_with_context(&snapshot, side, file, full).unwrap()
    };
    for full in [false, true] {
        let d = read(DiffSide::Unstaged, full);
        assert_eq!(d.hunks.len(), 1);
        assert_eq!(d.text.block_count(), 2);
        assert!(d.text.contains("-// 中文注释"));
        assert!(d.text.contains("+// 修改后的中文注释"));
        assert!(d.hunks[0].text.contains("// 追加中文😀"));
        assert!(!d.text.contains('�'));
        assert!(
            d.text
                .display(Some(TextEncoding::Utf8), &|| true)
                .unwrap()
                .1
                .invalid
        );
        assert!(
            d.text
                .display(Some(TextEncoding::Gbk), &|| true)
                .unwrap()
                .0
                .contains("追加中文😀")
        );
        staging::apply_diff_block_to_index(&target, &d, 0, false).unwrap();
        assert_eq!(blob(&root, ":demo.cpp"), one);
        staging::apply_diff_block_to_index(&target, &read(DiffSide::Staged, full), 0, false)
            .unwrap();
        assert_eq!(blob(&root, ":demo.cpp"), base);
        staging::apply_diff_block_to_index(&target, &d, 1, false).unwrap();
        assert_eq!(
            blob(&root, ":demo.cpp"),
            chinese("// 中文注释\r\nline\r\n// 追加中文😀\r\nend")
        );
        staging::update_index(&target, &read(DiffSide::Staged, full), &[0]).unwrap();
        staging::update_index(&target, &d, &[0]).unwrap();
        assert_eq!(blob(&root, ":demo.cpp"), edited);
        staging::update_index(&target, &read(DiffSide::Staged, full), &[0]).unwrap();
        assert_eq!(blob(&root, ":demo.cpp"), base);
        assert_eq!(fs::read(root.join(path)).unwrap(), edited);
    }
    let file = ChangedFile {
        path: path.into(),
        status: "M".into(),
        previous_path: None,
    };
    let cmp = diff_commit_file_with_local(&root, &[oid], &file, false, None).unwrap();
    assert!(cmp.diff.contains("修改后的中文注释"));
    let undo = apply_diff_block_to_local_file(&root, path, &cmp.diff, 1, false).unwrap();
    assert_eq!(fs::read(root.join(path)).unwrap(), one);
    restore_local_file_bytes(&root, path, &undo).unwrap();
    assert_eq!(fs::read(root.join(path)).unwrap(), edited);
    let undo = apply_diff_block_to_local_file(&root, path, &cmp.diff, 0, false).unwrap();
    assert_eq!(
        fs::read(root.join(path)).unwrap(),
        chinese("// 中文注释\r\nline\r\n// 追加中文😀\r\nend")
    );
    fs::write(root.join(path), b"external").unwrap();
    assert!(restore_local_file_bytes(&root, path, &undo).is_err());
    assert_eq!(fs::read(root.join(path)).unwrap(), b"external");
}

#[test]
fn raw_preimage_guards_ascii_to_gbk_and_insertions_even_without_target_lines() {
    let (_dir, root, target) = setup_repo();
    let path = Path::new("demo.cpp");
    let base = chinese("// 恢复中文\nfirst\nsecond\nthird\n// 末行");
    fs::write(root.join(path), &base).unwrap();
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", "--", "demo.cpp"]);
    git(&root, &["commit", "-m", "initial"]);
    let read = || {
        let s = staging::changes(&target).unwrap();
        staging::diff(&s, DiffSide::Unstaged, &s.unstaged[0]).unwrap()
    };
    let ascii = b"// ASCII\nfirst\nsecond\nthird\n";
    fs::write(root.join(path), ascii).unwrap();
    let d = read();
    let undo = staging::revert_diff_block_to_worktree(&d, 0, false).unwrap();
    assert_eq!(
        fs::read(root.join(path)).unwrap(),
        chinese("// 恢复中文\nfirst\nsecond\nthird\n")
    );
    restore_local_file_bytes(&root, path, &undo).unwrap();
    let external = b"// external\nfirst\nsecond\nthird\n";
    fs::write(root.join(path), external).unwrap();
    assert!(apply_diff_block_to_local_file(&root, path, &d.text, 1, false).is_err());
    assert!(staging::apply_diff_block_to_index(&target, &d, 0, false).is_err());
    assert_eq!(fs::read(root.join(path)).unwrap(), external);
    fs::write(root.join(path), ascii).unwrap();
    fs::write(root.join(path), b"other staged version\n").unwrap();
    git(&root, &["add", "--", "demo.cpp"]);
    fs::write(root.join(path), ascii).unwrap();
    assert!(staging::revert_diff_block_to_worktree(&d, 0, false).is_err());
    git(&root, &["restore", "--staged", "--", "demo.cpp"]);
    fs::write(root.join(".gitattributes"), b"demo.cpp filter=custom\n").unwrap();
    assert!(apply_diff_block_to_local_file(&root, path, &d.text, 0, false).is_err());
    assert_eq!(fs::read(root.join(path)).unwrap(), ascii);
    assert_eq!(blob(&root, ":demo.cpp"), base);
}

#[test]
fn partial_commit_displays_chinese_and_only_writes_selected_raw_hunk() {
    use staging::{CommitScope, CommitSelection};
    let (_dir, root, target) = setup_repo();
    let path = root.join("demo.cpp");
    let gap = "line\n".repeat(12);
    let old = format!("// old\n{gap}old\n");
    fs::write(&path, old).unwrap();
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", "--", "demo.cpp"]);
    git(&root, &["commit", "-m", "initial"]);
    let changed = chinese(&format!("// 中文注释\n{gap}新行\n"));
    fs::write(&path, &changed).unwrap();
    let snapshot = staging::changes(&target).unwrap();
    let diff = staging::diff(&snapshot, DiffSide::Unstaged, &snapshot.unstaged[0]).unwrap();
    assert_eq!(diff.hunks.len(), 2);
    assert!(staging::update_index(&target, &diff, &[2]).is_err());
    let preview = staging::prepare_commit(
        &target,
        &snapshot,
        CommitScope::Selected(vec![CommitSelection::Hunks {
            diff,
            hunk_ids: vec![0],
        }]),
    )
    .unwrap();
    assert!(preview.text.contains("// 中文注释") && !preview.text.contains("新行"));
    staging::commit(&target, &preview, "legacy partial").unwrap();
    assert_eq!(
        blob(&root, "HEAD:demo.cpp"),
        chinese(&format!("// 中文注释\n{gap}old\n"))
    );
    assert_eq!(fs::read(&path).unwrap(), changed);
}

#[test]
fn normalized_index_and_crlf_worktree_round_trip_without_transcoding() {
    let (_dir, root, target) = setup_repo();
    git(&root, &["config", "core.autocrlf", "true"]);
    let file = root.join("demo.cpp");
    let old = chinese("// 旧版\r\nkeep\r\n");
    let new = chinese("// 新版\r\nkeep\r\n");
    fs::write(&file, &old).unwrap();
    git(&root, &["add", "--", "demo.cpp"]);
    fs::write(&file, &new).unwrap();
    let s = staging::changes(&target).unwrap();
    let d = staging::diff(&s, DiffSide::Unstaged, &s.unstaged[0]).unwrap();
    let undo = staging::revert_diff_block_to_worktree(&d, 0, false).unwrap();
    assert_eq!(fs::read(&file).unwrap(), old);
    restore_local_file_bytes(&root, Path::new("demo.cpp"), &undo).unwrap();
    assert_eq!(fs::read(&file).unwrap(), new);
    staging::apply_diff_block_to_index(&target, &d, 0, false).unwrap();
    assert_eq!(blob(&root, ":demo.cpp"), chinese("// 新版\nkeep\n"));
    assert_eq!(fs::read(&file).unwrap(), new);
}

#[test]
fn export_and_reverse_apply_preserve_commit_patch_bytes() {
    let (_dir, root, target) = setup_repo();
    let path = root.join("demo.cpp");
    git(&root, &["config", "core.autocrlf", "false"]);
    let before = chinese("// 中文注释\n");
    let after = chinese("// 修改后的中文注释\n");
    for data in [&before, &after] {
        fs::write(&path, data).unwrap();
        git(&root, &["add", "--", "demo.cpp"]);
        git(&root, &["commit", "-m", "legacy change"]);
    }
    let oids = [git(&root, &["rev-parse", "HEAD"]).trim().to_owned()];
    let files = [ChangedFile {
        path: "demo.cpp".into(),
        status: "M".into(),
        previous_path: None,
    }];
    let patch = githalo::history::build_files_patch(&root, &oids, &files, false, None).unwrap();
    assert!(!patch.can_copy);
    assert!(patch.preview.contains("修改后的中文注释"));
    assert!(patch.bytes.windows(after.len()).any(|w| w == after));
    assert!(patch.bytes.windows(before.len()).any(|w| w == before));
    let outcome =
        githalo::history_ops::apply_commit_file_changes(&target, &oids, &files, true, None)
            .unwrap();
    assert!(!outcome.had_conflicts);
    assert_eq!(fs::read(path).unwrap(), before);
}
