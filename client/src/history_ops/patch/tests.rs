use super::*;
use crate::worktree::WorktreeId;
use std::ffi::OsStr;

fn fixture() -> (tempfile::TempDir, WorktreeTarget) {
    let dir = tempfile::tempdir().unwrap();
    // A canonical Windows path can have a verbatim prefix that git clone
    // cannot use as a destination. Resolve the worktree only after cloning.
    let folder = "test & café";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git/fixtures/sync.bundle");
    let out = Command::new("git")
        .current_dir(dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.path().join("empty"))
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.autocrlf=false",
            "clone",
            "-q",
            "-b",
            "base",
        ])
        .arg(crate::platform::git_path(&path))
        .arg(folder)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "fixture clone failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let root = git::discover(&dir.path().join(folder)).unwrap();
    let t = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root,
        path_revision: 1,
    };
    for (key, value) in [
        ("user.name", "Patch Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", "disabled-hooks"),
        ("core.autocrlf", "false"),
    ] {
        git(&t, &["config", key, value]);
    }
    (dir, t)
}
fn git(target: &WorktreeTarget, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git")
        .current_dir(&target.root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}
fn oid(target: &WorktreeTarget, r: &str) -> String {
    git::commit_oid(&target.root, OsStr::new(r)).unwrap()
}
fn series(t: &WorktreeTarget) -> Vec<u8> {
    export(
        t,
        &[oid(t, "origin/local"), oid(t, "origin/local~")],
        &AtomicBool::new(false),
    )
    .unwrap()
}
fn review(t: &WorktreeTarget, path: &Path, content: &[u8]) -> Review {
    save(path, content, false).unwrap();
    Review::open(t.clone(), vec![path.to_owned()], &AtomicBool::new(false)).unwrap()
}
#[test]
fn multi_commit_mailbox_round_trip_preserves_tree_and_authors() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let dest = dir.path().join("series.patch");
    let head = oid(&t, "HEAD");
    let r = review(&t, &dest, &series(&t));
    assert!(r.is_mail());
    assert_eq!(r.messages.len(), 2);
    assert_eq!(r.messages[0].title, "test: windows");
    assert_eq!(r.messages[1].title, "feat: test");
    assert!(r.diff(0, 0).unwrap().starts_with(b"diff --git"));
    let index = git(&t, &["write-tree"]);
    r.check(&cancel).unwrap();
    assert_eq!(git(&t, &["write-tree"]), index);
    assert_eq!(oid(&t, "HEAD"), head);
    r.apply().unwrap();
    assert_eq!(
        git(&t, &["rev-parse", "HEAD^{tree}"]),
        git(&t, &["rev-parse", "origin/local^{tree}"])
    );
    let log = |v: &str| git(&t, &["log", "-2", "--format=%an|%ae|%at|%B", v]);
    assert_eq!(log("HEAD"), log("origin/local"));
    assert!(git(&t, &["status", "--porcelain"]).is_empty());
    assert!(r.apply().is_err());
}
#[test]
fn a_plain_diff_only_edits_the_worktree() {
    let (dir, t) = fixture();
    let head = oid(&t, "HEAD");
    let patch = git(
        &t,
        &[
            "diff",
            "--binary",
            "HEAD",
            "origin/upstream",
            "--",
            "src/main.rs",
        ],
    );
    let r = review(&t, &dir.path().join("one.diff"), &patch);
    assert!(!r.is_mail());
    r.apply().unwrap();
    assert_eq!(head, oid(&t, "HEAD"));
    assert_eq!(
        fs::read(t.root.join("src/main.rs")).unwrap(),
        git(&t, &["show", "origin/upstream:src/main.rs"])
    );
    assert!(git(&t, &["diff", "--cached"]).is_empty());
    assert!(r.check(&AtomicBool::new(false)).is_err());
}
#[test]
fn rechecks_branch_source_cleanliness_and_in_progress_operations() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let path = dir.path().join("review.patch");
    let source = series(&t);
    let r = review(&t, &path, &source);
    r.check(&cancel).unwrap();
    assert!(save(&path, b"something else", false).is_err());
    fs::write(&path, b"different").unwrap();
    assert!(r.apply().is_err());
    fs::write(&path, &source).unwrap();
    git(&t, &["checkout", "-q", "-b", "elsewhere"]);
    assert!(r.apply().is_err());
    git(&t, &["checkout", "-q", "base"]);
    fs::create_dir(t.root.join(".git/rebase-apply")).unwrap();
    assert!(r.apply().is_err());
    fs::remove_dir(t.root.join(".git/rebase-apply")).unwrap();
    fs::write(t.root.join("src/main.rs"), b"keep this local edit").unwrap();
    assert!(r.apply().is_err());
    assert_eq!(
        fs::read(t.root.join("src/main.rs")).unwrap(),
        b"keep this local edit"
    );
    assert_eq!(oid(&t, "HEAD"), oid(&t, "base"));
}
#[test]
fn rejects_invalid_mixed_and_cancelled_input() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let a = dir.path().join("a.patch");
    let b = dir.path().join("b.diff");
    fs::write(&a, b"not a patch").unwrap();
    assert!(Review::open(t.clone(), vec![a.clone()], &cancel).is_err());
    fs::write(&a, series(&t)).unwrap();
    fs::write(&b, b"diff --git a/z b/z\n").unwrap();
    assert!(Review::open(t.clone(), vec![a.clone(), b], &cancel).is_err());
    cancel.store(true, Ordering::Release);
    assert!(Review::open(t.clone(), vec![a], &cancel).is_err());
    assert!(export(&t, &["--all".into()], &AtomicBool::new(false)).is_err());
}

#[test]
fn separate_mail_files_are_sorted_and_non_contiguous_export_never_fills_gaps() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let ids = [oid(&t, "origin/local"), oid(&t, "origin/local~")];
    let a = dir.path().join("0001-first.patch");
    let b = dir.path().join("0002-last.patch");
    save(&a, &export(&t, &ids[1..], &cancel).unwrap(), false).unwrap();
    save(&b, &export(&t, &ids[..1], &cancel).unwrap(), false).unwrap();
    let r = Review::open(t.clone(), vec![b, a], &cancel).unwrap();
    assert_eq!(r.messages[0].title, "test: windows");
    r.check(&cancel).unwrap();
    let wanted = vec![ids[0].clone(), oid(&t, "base~")];
    let skipped = export(&t, &wanted, &cancel).unwrap();
    let found = skipped
        .split(|c| *c == b'\n')
        .filter_map(parse::envelope)
        .collect::<Vec<_>>();
    assert_eq!(found, [wanted[1].as_bytes(), wanted[0].as_bytes()]);
}

#[test]
fn conflict_in_later_mail_leaves_earlier_commits_unapplied() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let source = export(
        &t,
        &[
            oid(&t, "origin/upstream"),
            oid(&t, "origin/local"),
            oid(&t, "origin/local~"),
        ],
        &cancel,
    )
    .unwrap();
    let r = review(&t, &dir.path().join("conflict.patch"), &source);
    let head = oid(&t, "HEAD");
    assert!(r.check(&cancel).is_err());
    assert!(r.apply().is_err());
    assert_eq!(head, oid(&t, "HEAD"));
    assert!(!t.root.join(".git/rebase-apply").exists());
    assert!(git(&t, &["status", "--porcelain"]).is_empty());
}

#[test]
fn root_commit_and_raw_binary_patch_work_without_utf8_conversion() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let root = String::from_utf8(git(&t, &["rev-list", "--max-parents=0", "base"])).unwrap();
    let bytes = export(&t, &[root.trim().into()], &cancel).unwrap();
    assert!(bytes.starts_with(b"From "));
    let path = t.root.join("data.bin");
    let binary = b"\x00\x80\xfeBinary\r\nbytes";
    fs::write(&path, binary).unwrap();
    git(&t, &["add", "--", "data.bin"]);
    let diff = git(&t, &["diff", "--cached", "--binary", "--", "data.bin"]);
    git(&t, &["rm", "-q", "-f", "--", "data.bin"]);
    let r = review(&t, &dir.path().join("data.patch"), &diff);
    assert!(r.messages[0].files[0].added.is_none());
    r.apply().unwrap();
    assert_eq!(fs::read(&path).unwrap(), binary);
}

#[test]
fn large_or_special_files_are_rejected_before_reading() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let path = dir.path().join("big.patch");
    fs::File::create(&path)
        .unwrap()
        .set_len(MAX_BYTES as u64 + 1)
        .unwrap();
    assert_eq!(
        Review::open(t.clone(), vec![path], &cancel).unwrap_err(),
        limit()
    );
    let folder = dir.path().join("not-a-file.diff");
    fs::create_dir(&folder).unwrap();
    assert!(Review::open(t, vec![folder], &cancel).is_err())
}
