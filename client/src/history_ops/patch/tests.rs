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

fn commit_file(t: &WorktreeTarget, path: &str, bytes: &[u8], message: &str) -> String {
    fs::write(t.root.join(path), bytes).unwrap();
    git(t, &["add", "--", path]);
    git(t, &["commit", "-q", "--cleanup=verbatim", "-m", message]);
    oid(t, "HEAD")
}

fn assert_series(t: &WorktreeTarget, expected: &str) {
    let log = |tip: &str| {
        git(
            t,
            &[
                "log",
                "-z",
                "--format=%T%x00%an%x00%ae%x00%aI%x00%B",
                &format!("base..{tip}"),
            ],
        )
    };
    assert_eq!(log("HEAD"), log(expected));
    assert!(git(t, &["status", "--porcelain"]).is_empty());
    assert!(!t.root.join(".git/rebase-apply").exists());
}

#[test]
fn mail_keeps_blob_crlf_and_mixed_endings_across_transport_and_config() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    git(&t, &["checkout", "-qb", "sender"]);
    let first = commit_file(&t, "win.cmd", b"echo one\r\necho two\r\n", "add script");
    let last = commit_file(
        &t,
        "win.cmd",
        b"echo one\r\nmixed\necho two\r\n",
        "edit script",
    );
    let raw = export(&t, &[last, first], &cancel).unwrap();
    for (branch, keep, transport) in [("raw", "false", false), ("smtp", "true", true)] {
        git(&t, &["checkout", "-qb", branch, "base"]);
        git(&t, &["config", "am.keepcr", keep]);
        let mut data = raw.clone();
        if transport {
            data = String::from_utf8(data)
                .unwrap()
                .replace('\n', "\r\n")
                .into_bytes();
        }
        let path = dir.path().join(format!("{branch}.mbox"));
        let r = review(&t, &path, &data);
        assert!(r.diff(0, 0).unwrap().windows(2).any(|p| p == b"\r\n"));
        r.check(&cancel).unwrap();
        if transport {
            fs::write(&path, &raw).unwrap();
            assert_eq!(
                r.apply().unwrap_err(),
                format!("{} {}", tr!(PATCH_CHANGED), path.display())
            );
            fs::write(&path, data).unwrap();
        }
        r.apply().unwrap();
        assert_series(&t, "sender");
    }
}

#[test]
fn raw_stat_and_unified_diffs_preview_each_file_without_splitting_hunk_text() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let first = b"--- /dev/null\n+++ b/one.txt\n@@ -0,0 +1 @@\n+-- pretend\n";
    let edit = b"--- a/one.txt\n+++ b/one.txt\n@@ -1 +1 @@\n--- pretend\n+++ pretend\n";
    let other = b"--- /dev/null\n+++ b/two.txt\n@@ -0,0 +1 @@\n+second\n";
    let stats = git(
        &t,
        &[
            "diff",
            "--stat",
            "-p",
            "HEAD",
            "origin/upstream",
            "--",
            "src/main.rs",
        ],
    );
    let a = dir.path().join("01.diff");
    let b = dir.path().join("02.diff");
    let c = dir.path().join("03.diff");
    fs::write(&a, stats).unwrap();
    fs::write(&b, first).unwrap();
    fs::write(&c, [edit.as_slice(), other].concat()).unwrap();
    let r = Review::open(t.clone(), vec![c, a, b], &cancel).unwrap();
    assert_eq!(r.file_count(), 4);
    assert!(r.diff(0, 0).unwrap().starts_with(b"diff --git "));
    assert_eq!(r.diff(0, 1).unwrap(), first);
    assert_eq!(r.diff(0, 2).unwrap(), edit);
    assert_eq!(r.diff(0, 3).unwrap(), other);
    let index = git(&t, &["write-tree"]);
    let head = oid(&t, "HEAD");
    r.check(&cancel).unwrap();
    r.apply().unwrap();
    assert_eq!(fs::read(t.root.join("one.txt")).unwrap(), b"++ pretend\n");
    assert_eq!(fs::read(t.root.join("two.txt")).unwrap(), b"second\n");
    assert_eq!(
        fs::read(t.root.join("src/main.rs")).unwrap(),
        git(&t, &["show", "origin/upstream:src/main.rs"])
    );
    assert_eq!(git(&t, &["write-tree"]), index);
    assert_eq!(oid(&t, "HEAD"), head);
}

#[test]
fn mailbox_preserves_header_like_text_separators_and_literal_subjects() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    git(&t, &["checkout", "-qb", "sender"]);
    let messages = [
        "docs: copied mail\n\nFrom: Other Person <other@example.invalid>\n\nMore details",
        "docs: report\n\nSubject: replacement\n\nActual details",
        "notes: two parts\n\nbefore\n\n---\n\nafter",
        "[PATCH] literal title\n\n----\n\nstill here",
        "re: keep this prefix\n\n[PATCH] quoted title\n\nquoted details",
        "docs: tag\n\n[PATCH] quoted title\n\nnot the subject",
        ": preserve punctuation\n\nregular paragraph",
        "ordinary message\n\nregular body",
        "first line\nsecond line\n\n提交说明",
    ];
    let mut ids = Vec::new();
    for (ix, msg) in messages.iter().enumerate() {
        ids.push(commit_file(
            &t,
            "notes.txt",
            format!("line {ix}\n").as_bytes(),
            msg,
        ));
    }
    ids.reverse();
    let data = export(&t, &ids, &cancel).unwrap();
    assert!(requires_keep(&data));
    let path = dir.path().join("metadata.patch");
    git(&t, &["checkout", "-qb", "recipient", "base"]);
    let r = review(&t, &path, &data);
    assert_eq!(r.messages.len(), messages.len());
    for (m, expected) in r.messages.iter().zip(messages) {
        assert_eq!(m.literal_text, None);
        assert_eq!(m.author, "Patch Test <test@example.invalid>");
        let (subject, body) = expected.split_once("\n\n").unwrap();
        assert_eq!(m.title, subject);
        assert_eq!(m.body, body);
    }
    r.check(&cancel).unwrap();
    r.apply().unwrap();
    assert_series(&t, "sender");
    git(&t, &["checkout", "-qb", "cli", "base"]);
    git(&t, &["am", "--keep", "--keep-cr", path.to_str().unwrap()]);
    assert_series(&t, "sender");
}

#[test]
fn body_headers_remain_readable_with_plain_git_and_mixed_mailboxes() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    git(&t, &["checkout", "-qb", "sender"]);
    let header = "From: Other Person <other@example.invalid>\nSubject: false title";
    let first = commit_file(
        &t,
        "notes.txt",
        b"intro\n",
        &format!("docs: email\n\n{header}\n\nreport"),
    );
    let a = dir.path().join("0001.patch");
    let data = export(&t, &[first], &cancel).unwrap();
    assert!(!requires_keep(&data));
    assert!(String::from_utf8_lossy(&data).contains(header));
    save(&a, &data, false).unwrap();
    let last = commit_file(&t, "notes.txt", b"next\n", "[PATCH] literal\n\n正文");
    let b = dir.path().join("0002.patch");
    save(&b, &export(&t, &[last], &cancel).unwrap(), false).unwrap();
    git(&t, &["checkout", "-qb", "cli", "base"]);
    git(&t, &["am", a.to_str().unwrap()]);
    assert_series(&t, "sender~");
    git(&t, &["checkout", "-qb", "recipient", "base"]);
    let r = Review::open(t.clone(), vec![b, a], &cancel).unwrap();
    assert_eq!(r.messages[0].title, "docs: email");
    assert_eq!(r.messages[0].literal_text, None);
    assert!(r.messages[0].body.starts_with(header));
    r.apply().unwrap();
    assert_series(&t, "sender");
}

#[test]
fn forwarded_external_mail_honors_the_in_body_author_and_skips_diffstat() {
    let (dir, t) = fixture();
    git(&t, &["checkout", "-qb", "sender"]);
    commit_file(&t, "forward.txt", b"test\n", "forwarded title\n\nbody");
    let raw = git(
        &t,
        &[
            "format-patch",
            "--stdout",
            "--from=Relay <relay@example.invalid>",
            "-1",
        ],
    );
    git(&t, &["checkout", "-qb", "recipient", "base"]);
    let r = review(&t, &dir.path().join("relay.patch"), &raw);
    assert_eq!(r.messages[0].literal_text, Some(false));
    assert_eq!(r.messages[0].author, "Patch Test <test@example.invalid>");
    assert_eq!(r.messages[0].title, "forwarded title");
    assert_eq!(r.messages[0].body, "body");
    r.apply().unwrap();
    assert_series(&t, "sender");
}

#[test]
fn legacy_mail_can_treat_headers_and_separators_as_text_per_commit() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    git(&t, &["checkout", "-qb", "sender"]);
    let messages = [
        "docs: email\n\nFrom: Sender <someone@example.invalid>\n\nReport",
        "docs: heading\n\nSubject: other\n\nActual message",
        "notes: two parts\n\nbefore\n\n---\n\nafter",
        "ordinary\n\nX-GitHalo-Keep-Subject: 1",
    ];
    for (i, text) in messages.iter().enumerate() {
        commit_file(&t, "legacy.cmd", format!("echo {i}\r\n").as_bytes(), text);
    }
    let raw = git(
        &t,
        &[
            "format-patch",
            "--stdout",
            "--no-signature",
            "--no-stat",
            "-4",
        ],
    );
    git(&t, &["checkout", "-qb", "recipient", "base"]);
    let path = dir.path().join("old.patch");
    let mut r = review(&t, &path, &raw);
    assert!(!r.mailbox.as_ref().unwrap().keep);
    assert_eq!(r.messages[0].author, "Sender <someone@example.invalid>");
    assert_eq!(r.messages[1].title, "other");
    assert_eq!(r.messages[2].body, "before");
    assert_eq!(r.messages[3].literal_text, None);
    assert!(r.reload(Some(3), &cancel).is_err());
    for i in [0, 1, 0, 2, 0] {
        let before = r.messages[i].literal_text.unwrap();
        let next = r.reload(Some(i), &cancel).unwrap();
        assert_eq!(next.messages[i].literal_text, Some(!before));
        for j in 0..messages.len() {
            assert_eq!(r.diff(j, 0), next.diff(j, 0));
        }
        r = next;
    }
    for (m, expected) in r.messages.iter().zip(messages) {
        assert_eq!(m.author, "Patch Test <test@example.invalid>");
        assert_eq!(format!("{}\n\n{}", m.title, m.body), expected);
    }
    fs::write(&path, b"other contents").unwrap();
    let error = r.reload(Some(0), &cancel).unwrap_err();
    assert!(error.starts_with(tr!(PATCH_CHANGED)) && error.contains("old.patch"));
    fs::write(&path, &raw).unwrap();
    let refreshed = r.reload(None, &cancel).unwrap();
    refreshed.check(&cancel).unwrap();
    refreshed.apply().unwrap();
    assert_series(&t, "sender");
}

#[test]
fn legacy_subject_can_retain_the_inner_patch_tag_without_adding_diffstat() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    git(&t, &["checkout", "-qb", "sender"]);
    commit_file(&t, "old.txt", b"test\n", "[PATCH] literal\n\nbody");
    let raw = git(&t, &["format-patch", "--stdout", "-1"]);
    git(&t, &["checkout", "-qb", "recipient", "base"]);
    let r = review(&t, &dir.path().join("old.patch"), &raw);
    let literal = r.reload(Some(0), &cancel).unwrap();
    assert_eq!(literal.messages[0].title, "[PATCH] literal");
    assert_eq!(literal.messages[0].body, "body");
    literal.apply().unwrap();
    assert_series(&t, "sender");
}

#[test]
fn reject_unsafe_or_ambiguous_patch_boundaries_before_any_write() {
    let (dir, t) = fixture();
    let cancel = AtomicBool::new(false);
    let a = dir.path().join("input.patch");
    let before = oid(&t, "HEAD");
    let raw = series(&t);
    let mut broken = raw.clone();
    broken.insert(raw.iter().position(|b| *b == b'\n').unwrap(), b'\r');
    fs::write(&a, broken).unwrap();
    assert!(Review::open(t.clone(), vec![a.clone()], &cancel).is_err());
    let plain = b"--- /dev/null\n+++ b/extra.txt\n@@ -0,0 +1 @@\n+hello\n";
    for prefix in [
        b"arbitrary text\n".as_slice(),
        b" path | +\n missing totals\n\n",
    ] {
        fs::write(&a, [prefix, plain].concat()).unwrap();
        assert!(Review::open(t.clone(), vec![a.clone()], &cancel).is_err());
    }
    assert!(mail::with_subject(b"Subject: one\nSubject: two\n\ncontent", "title").is_err());
    assert_eq!(oid(&t, "HEAD"), before);
    assert!(git(&t, &["status", "--porcelain"]).is_empty());
    let id = commit_file(&t, "one.txt", b"one\n", "title\n\ntrailing spaces  ");
    assert_eq!(
        export(&t, &[id], &cancel).unwrap_err(),
        tr!(PATCH_MESSAGE_UNSAFE)
    );
    let id = commit_file(&t, "one.txt", b"two\n", "title\n\n\nextra blank line");
    assert_eq!(
        export(&t, &[id], &cancel).unwrap_err(),
        tr!(PATCH_MESSAGE_UNSAFE)
    );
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

#[test]
fn gbk_import_previews_readable_text_and_applies_original_payload() {
    let (dir, target) = fixture();
    let text = "--- /dev/null\n+++ b/legacy.txt\n@@ -0,0 +1 @@\n+中文注释\n";
    let (bytes, _, bad) = encoding_rs::GBK.encode(text);
    assert!(!bad);
    let r = review(&target, &dir.path().join("legacy.patch"), &bytes);
    let patch = r.diff(0, 0).unwrap();
    assert_eq!(crate::diff_text::DiffEncoding::Auto.decode(patch), text);
    assert_eq!(patch, bytes.as_ref());
    r.apply().unwrap();
    assert_eq!(
        fs::read(target.root.join("legacy.txt")).unwrap(),
        encoding_rs::GBK.encode("中文注释\n").0.as_ref()
    );
}
