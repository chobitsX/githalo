use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use githalo::{
    shelf::{self, UnshelveOutcome},
    worktree::{WorktreeId, WorktreeTarget},
};
use tempfile::TempDir;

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
        .env("GIT_AUTHOR_NAME", "Shelf Author")
        .env("GIT_AUTHOR_EMAIL", "shelf@example.invalid")
        .env("GIT_COMMITTER_NAME", "Shelf Committer")
        .env("GIT_COMMITTER_EMAIL", "shelf@example.invalid")
        .args(["-C"])
        .arg(root)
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

fn init_repo(dir: &TempDir, name: &str) -> (WorktreeTarget, PathBuf) {
    let root = dir.path().join(name);
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "--initial-branch=main"]);
    for (k, v) in [
        ("user.name", "Shelf User"),
        ("user.email", "shelf@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&root, &["config", "--local", k, v]);
    }
    let root = root.canonicalize().unwrap();
    fs::write(root.join("a.txt"), "base-a\n").unwrap();
    fs::write(root.join("b.txt"), "base-b\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "base"]);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    (target, root)
}

#[test]
fn shelve_selected_files_preserves_remaining_work_and_leaves_git_stash_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");

    fs::write(root.join("a.txt"), "shelved-a\n").unwrap();
    fs::write(root.join("b.txt"), "keep-in-worktree-b\n").unwrap();
    fs::write(root.join("notes.txt"), "new untracked note\n").unwrap();

    // Shelve only a.txt and notes.txt; b.txt must remain untouched.
    let entry = shelf::shelve_files(
        &target,
        "WIP refactor",
        &[PathBuf::from("a.txt"), PathBuf::from("notes.txt")],
        false,
    )
    .unwrap();
    assert_eq!(entry.name, "WIP refactor");
    assert_eq!(entry.files.len(), 2);

    // a.txt reverted, notes.txt removed, b.txt preserved, git stash list empty!
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base-a\n");
    assert!(!root.join("notes.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("b.txt")).unwrap(),
        "keep-in-worktree-b\n"
    );
    assert!(git(&root, &["stash", "list"]).is_empty());

    // Preview per-file diffs
    let diff_a = shelf::file_diff(&target, &entry, &entry.files[0]).unwrap();
    assert!(diff_a.contains("+shelved-a"));
    let diff_notes = shelf::file_diff(&target, &entry, &entry.files[1]).unwrap();
    assert!(diff_notes.contains("+new untracked note"));

    // Unshelve with keep_entry = false restores both files and removes shelf entry
    let snap = shelf::list_shelves(&target).unwrap();
    assert_eq!(snap.entries().len(), 1);
    let outcome = shelf::unshelve(&snap, &snap.entries()[0], false).unwrap();
    assert_eq!(outcome, UnshelveOutcome::Restored { kept: false });
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "shelved-a\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("notes.txt")).unwrap(),
        "new untracked note\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("b.txt")).unwrap(),
        "keep-in-worktree-b\n"
    );
    assert!(shelf::list_shelves(&target).unwrap().entries().is_empty());
    assert!(git(&root, &["stash", "list"]).is_empty());
}

#[test]
fn shelf_keep_entry_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "repo");
    fs::write(root.join("a.txt"), "edited\n").unwrap();

    let entry = shelf::shelve_files(&target, "Keepable patch", &[], false).unwrap();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base-a\n");

    let snap = shelf::list_shelves(&target).unwrap();
    let outcome = shelf::unshelve(&snap, &entry, true).unwrap();
    assert_eq!(outcome, UnshelveOutcome::Restored { kept: true });
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "edited\n");
    assert_eq!(shelf::list_shelves(&target).unwrap().entries().len(), 1);

    let snap = shelf::list_shelves(&target).unwrap();
    shelf::delete_shelf(&snap, &snap.entries()[0]).unwrap();
    assert!(shelf::list_shelves(&target).unwrap().entries().is_empty());
}

#[test]
fn restoring_one_shelf_file_leaves_other_paths_and_the_original_shelf() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "selective");
    fs::write(root.join("a.txt"), "changed a\n").unwrap();
    fs::write(root.join("b.txt"), "changed b\n").unwrap();
    shelf::shelve_files(&target, "both", &[], false).unwrap();
    let snap = shelf::list_shelves(&target).unwrap();
    let entry = &snap.entries()[0];
    assert!(shelf::unshelve_files(&snap, entry, &[], false).is_err());
    assert!(shelf::unshelve_files(&snap, entry, &["other".into()], false).is_err());
    assert_eq!(
        shelf::unshelve_files(&snap, entry, &["a.txt".into()], false).unwrap(),
        UnshelveOutcome::Restored { kept: true }
    );
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "changed a\n"
    );
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "base-b\n");
    assert_eq!(git(&root, &["show", ":b.txt"]), "base-b");
    assert_eq!(
        shelf::list_shelves(&target).unwrap().entries()[0]
            .files
            .len(),
        2
    );
}

#[test]
fn shelving_an_unborn_mixed_file_preserves_the_worktree_and_index() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    git(&root, &["init", "--initial-branch=main"]);
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    fs::write(root.join("note"), "index version\n").unwrap();
    git(&root, &["add", "note"]);
    fs::write(root.join("note"), "working version\n").unwrap();
    assert!(shelf::shelve_files(&target, "mixed", &[], false).is_err());
    assert_eq!(git(&root, &["show", ":note"]), "index version");
    assert_eq!(
        fs::read_to_string(root.join("note")).unwrap(),
        "working version\n"
    );
    let copy = shelf::shelve_files(&target, "copy", &[], true).unwrap();
    let patch = shelf::file_diff(&target, &copy, &copy.files[0]).unwrap();
    assert!(patch.contains("+working version"));
    assert_eq!(git(&root, &["show", ":note"]), "index version");
    assert_eq!(
        fs::read_to_string(root.join("note")).unwrap(),
        "working version\n"
    );
}

#[test]
fn shelf_preview_decodes_legacy_text_but_unshelve_keeps_the_bytes() {
    use githalo::project_files::TextEncoding;
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "legacy");
    let original = "中文注释\r\n四字节𠀀";
    let (bytes, _, bad) = encoding_rs::GB18030.encode(original);
    assert!(!bad);
    let path = PathBuf::from("a.txt");
    fs::write(root.join(&path), &bytes).unwrap();
    let entry = shelf::shelve_files(&target, "legacy", std::slice::from_ref(&path), false).unwrap();
    let display = shelf::file_diff(&target, &entry, &entry.files[0]).unwrap();
    assert!(display.contains("+中文注释\r\n+四字节𠀀"));
    assert!(
        display
            .display(Some(TextEncoding::Utf8), &|| true)
            .unwrap()
            .1
            .invalid
    );
    assert_eq!(display.block_count(), 0);
    assert_eq!(fs::read(root.join(&path)).unwrap(), b"base-a\n");
    let snapshot = shelf::list_shelves(&target).unwrap();
    shelf::unshelve(&snapshot, &snapshot.entries()[0], false).unwrap();
    assert_eq!(fs::read(root.join(path)).unwrap(), bytes.as_ref());
}

#[test]
fn shelf_large_preview_is_bounded_and_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let (target, root) = init_repo(&dir, "big");
    let mut data = encoding_rs::GBK.encode("中文注释").0.into_owned();
    data.resize(700_000, b'x');
    fs::write(root.join("a.txt"), &data).unwrap();
    let entry = shelf::shelve_files(&target, "big", &[PathBuf::from("a.txt")], false).unwrap();
    let display = shelf::file_diff(&target, &entry, &entry.files[0]).unwrap();
    assert!(display.contains("+中文注释"));
    assert!(display.len() < 512 * 1024 + 256);
    assert!(display.contains("512 KiB"));
    assert_eq!(display.block_count(), 0);
}
