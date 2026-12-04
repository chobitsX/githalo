use std::{fs, path::Path, process::Command};

use githalo::{
    nested::scan_nested_repos,
    platform::git_path,
    project_files, repo_admin,
    staging::{self, DiffSide},
    worktree::{WorktreeId, WorktreeTarget},
};

#[test]
fn long_unicode_file_stages_crlf_and_preserves_working_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let location = temp.path().join("研发 & O'Brien [工作树]");
    let root = repo_admin::init_repository(&location, Some("main")).unwrap();
    let target = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.clone(),
        path_revision: 1,
    };
    let mut nested = std::path::PathBuf::new();
    while root.join(&nested).as_os_str().len() < 275 {
        nested.push("long directory 0123456789");
    }
    fs::create_dir_all(root.join(&nested)).unwrap();
    let name = nested.join("说明 & [版本].txt");
    fs::write(root.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    fs::write(root.join(&name), b"one\r\ntwo\r\n").unwrap();
    let changes = staging::changes(&target).unwrap();
    let file = changes
        .unstaged
        .iter()
        .find(|file| file.path == name)
        .unwrap();
    let diff = staging::diff(&changes, DiffSide::Unstaged, file).unwrap();
    staging::update_index(&target, &diff, &[]).unwrap();
    let indexed = Command::new("git")
        .args(["-c", "core.longpaths=true", "-C"])
        .arg(git_path(&root))
        .args(["show", &format!(":{}", git_path(&name).to_string_lossy())])
        .output()
        .unwrap();
    assert!(
        indexed.status.success(),
        "{}",
        String::from_utf8_lossy(&indexed.stderr)
    );
    assert_eq!(indexed.stdout, b"one\ntwo\n");
    assert_eq!(fs::read(root.join(name)).unwrap(), b"one\r\ntwo\r\n");
}

#[test]
fn long_worktree_root_matches_native_git_or_reports_its_path_limit() {
    let temp = tempfile::tempdir().unwrap();
    let mut root = temp.path().to_owned();
    while root.as_os_str().len() < 280 {
        root.push("long directory 0123456789");
    }
    fs::create_dir_all(&root).unwrap();
    let native = Command::new("git")
        .args([
            "-c",
            "core.longpaths=true",
            "init",
            "--quiet",
            "--initial-branch=main",
            "--",
        ])
        .arg(git_path(&root))
        .output()
        .unwrap();
    if native.status.success() {
        assert_eq!(
            githalo::git::discover(&root).unwrap(),
            root.canonicalize().unwrap()
        );
    } else {
        assert!(
            repo_admin::init_repository(&root, Some("main"))
                .unwrap_err()
                .contains("仓库根目录")
        );
    }
}

#[test]
fn junctions_do_not_expand_nested_repos_or_delete_the_target_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let outside = temp.path().join("external");
    fs::create_dir(&root).unwrap();
    fs::create_dir_all(outside.join("repo/.git")).unwrap();
    fs::write(outside.join("keep.txt"), b"keep").unwrap();
    let made = Command::new("cmd.exe")
        .current_dir(&root)
        .args(["/d", "/c", "mklink", "/j", "linked", "..\\external"])
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let root = root.canonicalize().unwrap();
    assert!(scan_nested_repos(&root, 8, 25).repos.is_empty());
    assert!(!project_files::children(&root, Path::new("")).unwrap()[0].is_dir);
    assert!(project_files::create_file(&root, Path::new("linked/new")).is_err());
    assert!(project_files::create_file(&root, Path::new(".GIT/new")).is_err());
    project_files::delete_entry(&root, Path::new("linked")).unwrap();
    assert_eq!(fs::read(outside.join("keep.txt")).unwrap(), b"keep");
    assert!(!root.join("linked").exists());
}
