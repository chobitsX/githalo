//! All files, refs, hooks, and test commits live in disposable offline repositories.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use githalo::{
    staging::{
        self, ChangeDiff, ChangeKind, ChangesSnapshot, CommitScope, CommitSelection, DiffSide,
    },
    worktree::{WorktreeId, WorktreeTarget},
};
use tempfile::{TempDir, tempdir};

struct Fixture {
    directory: TempDir,
    target: WorktreeTarget,
}

impl Fixture {
    fn from_bundle() -> Self {
        let directory = tempdir().unwrap();
        let root = directory.path().join("差异工作树 [local]");
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git/fixtures/sync.bundle");
        assert_git(
            fixture_git(directory.path())
                .args([
                    "-c",
                    "protocol.file.allow=always",
                    "clone",
                    "--quiet",
                    "--no-tags",
                    "--single-branch",
                    "--branch",
                    "local",
                ])
                .arg(bundle)
                .arg(&root)
                .output()
                .unwrap(),
        );
        Self::configured(directory, root)
    }

    fn empty(format: &str) -> Self {
        let directory = tempdir().unwrap();
        let root = directory.path().join("初始工作树");
        fs::create_dir(&root).unwrap();
        assert_git(
            fixture_git(directory.path())
                .arg("-C")
                .arg(&root)
                .args(["init", "--quiet", "--initial-branch=main"])
                .arg(format!("--object-format={format}"))
                .output()
                .unwrap(),
        );
        Self::configured(directory, root)
    }

    fn configured(directory: TempDir, root: PathBuf) -> Self {
        let fixture = Self {
            directory,
            target: WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root: root.canonicalize().unwrap(),
                path_revision: 0,
            },
        };
        for (key, value) in [
            ("user.name", "Staging Fixture"),
            ("user.email", "staging@example.test"),
            ("commit.gpgSign", "false"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", ".git/hooks"),
            ("status.renames", "true"),
            ("core.excludesFile", "/dev/null"),
        ] {
            fixture.git(&["config", "--local", key, value]);
        }
        fixture
    }

    fn git(&self, args: &[&str]) -> String {
        assert_git(self.git_output(args))
    }

    fn git_output(&self, args: &[&str]) -> Output {
        fixture_git(self.directory.path())
            .arg("-C")
            .arg(&self.target.root)
            .args(args)
            .output()
            .unwrap()
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        fs::write(self.target.root.join(path), contents).unwrap();
    }

    fn read(&self, path: &str) -> Vec<u8> {
        fs::read(self.target.root.join(path)).unwrap()
    }

    fn changes(&self) -> ChangesSnapshot {
        staging::changes(&self.target).unwrap()
    }

    fn diff(&self, side: DiffSide, path: &str) -> ChangeDiff {
        lookup(&self.changes(), side, path)
    }

    fn seed(&self, files: &[(&str, &str)]) -> String {
        for (path, contents) in files {
            self.write(path, contents);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", "fixture baseline"]);
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn hook(&self, name: &str, contents: &str) {
        install_hook(&self.target.root.join(".git/hooks"), name, contents);
    }
}

fn install_hook(dir: &Path, name: &str, contents: &str) {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn fixture_git(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_CONFIG_GLOBAL", directory.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    command
}

fn assert_git(output: Output) -> String {
    assert!(
        output.status.success(),
        "Git failed: {} {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn lookup(snapshot: &ChangesSnapshot, side: DiffSide, path: &str) -> ChangeDiff {
    let files = match side {
        DiffSide::Staged => &snapshot.staged,
        DiffSide::Unstaged => &snapshot.unstaged,
    };
    let file = files
        .iter()
        .find(|file| file.path == Path::new(path))
        .unwrap_or_else(|| panic!("missing {side:?} {path:?} in {files:?}"));
    staging::diff(snapshot, side, file).unwrap()
}

fn text_file(edits: &[(usize, &str)]) -> String {
    (1..=45)
        .map(|number| {
            edits.iter().find(|(i, _)| *i == number).map_or_else(
                || format!("line {number:02}\n"),
                |(_, text)| format!("{text}\n"),
            )
        })
        .collect()
}

#[test]
fn status_and_file_actions_preserve_dual_sides_and_use_literal_paths() {
    let fixture = Fixture::from_bundle();
    let old = "旧　files [one].txt";
    let renamed = if cfg!(windows) {
        "-新 名[1].txt"
    } else {
        "-新	名\n.txt"
    };
    let binary = "binary.dat";
    let misleading = if cfg!(windows) {
        "literal[abc].txt"
    } else {
        ":(glob)**"
    };
    fixture.seed(&[
        (old, "original long rename contents\n"),
        (binary, "old data\n"),
        ("gone.txt", "existing\n"),
    ]);
    fixture.git(&["mv", "--", old, renamed]);
    fixture.write(renamed, "original long rename contents\nunstaged detail\n");
    fixture.write(binary, b"\x00new\xffdata");
    fixture.write(misleading, "literal file only\n");
    fs::remove_file(fixture.target.root.join("gone.txt")).unwrap();

    let current = fixture.changes();
    let staged = lookup(&current, DiffSide::Staged, renamed);
    assert_eq!(staged.file.kind, ChangeKind::Renamed);
    assert_eq!(staged.file.previous_path.as_deref(), Some(Path::new(old)));
    assert!(staged.text.contains("rename from"));
    assert!(staged.hunks.is_empty());
    let unstaged = lookup(&current, DiffSide::Unstaged, renamed);
    assert!(unstaged.text.contains("+unstaged detail"));
    let binary_diff = lookup(&current, DiffSide::Unstaged, binary);
    assert!(binary_diff.text.contains("Binary files"));
    assert!(binary_diff.hunks.is_empty());
    let deleted = lookup(&current, DiffSide::Unstaged, "gone.txt");
    assert_eq!(deleted.file.kind, ChangeKind::Deleted);
    assert!(deleted.text.contains("-existing"));
    let untracked = lookup(&current, DiffSide::Unstaged, misleading);
    assert_eq!(untracked.file.kind, ChangeKind::Untracked);
    assert!(untracked.text.contains("+literal file only"));

    staging::update_index(&fixture.target, &untracked, &[]).unwrap();
    staging::update_index(&fixture.target, &binary_diff, &[]).unwrap();
    staging::update_index(&fixture.target, &deleted, &[]).unwrap();
    staging::update_index(&fixture.target, &staged, &[]).unwrap();
    assert_eq!(
        fixture.git(&["show", &format!(":{misleading}")]).trim(),
        "literal file only"
    );
    assert_eq!(fixture.read(binary), b"\x00new\xffdata");
    assert!(!fixture.target.root.join(old).exists());
    assert_eq!(
        fixture.read(renamed),
        b"original long rename contents\nunstaged detail\n"
    );
    let now = fixture.changes();
    assert_eq!(
        lookup(&now, DiffSide::Unstaged, old).file.kind,
        ChangeKind::Deleted
    );
    assert_eq!(
        lookup(&now, DiffSide::Unstaged, renamed).file.kind,
        ChangeKind::Untracked
    );
    assert_eq!(
        lookup(&now, DiffSide::Staged, "gone.txt").file.kind,
        ChangeKind::Deleted
    );
    assert_eq!(
        lookup(&now, DiffSide::Staged, binary).file.kind,
        ChangeKind::Modified
    );
}

#[test]
fn hunk_application_uses_original_coordinates_and_rejects_stale_previews() {
    let fixture = Fixture::empty("sha1");
    let path = "line positions [one].txt";
    let baseline = text_file(&[]);
    fixture.seed(&[(path, &baseline)]);
    let work = text_file(&[
        (3, "first added\nsecond added\nthird added"),
        (36, "final replacement"),
    ]);
    fixture.write(path, &work);

    let preview = fixture.diff(DiffSide::Unstaged, path);
    assert_eq!(preview.hunks.len(), 2);
    assert_ne!(preview.hunks[1].old_start, preview.hunks[1].new_start);
    staging::update_index(&fixture.target, &preview, &[preview.hunks[1].id]).unwrap();
    assert_eq!(
        fixture.git(&["show", &format!(":{path}")]),
        text_file(&[(36, "final replacement")])
    );
    assert_eq!(fixture.read(path), work.as_bytes());

    let staged = fixture.diff(DiffSide::Staged, path);
    staging::update_index(&fixture.target, &staged, &[staged.hunks[0].id]).unwrap();
    assert_eq!(fixture.git(&["show", &format!(":{path}")]), baseline);
    assert!(fixture.changes().staged.is_empty());
    assert_eq!(fixture.read(path), work.as_bytes());

    let preview = fixture.diff(DiffSide::Unstaged, path);
    fixture.write(
        path,
        work.replace("final replacement", "updated from editor"),
    );
    assert!(staging::update_index(&fixture.target, &preview, &[0]).is_err());
    assert!(fixture.changes().staged.is_empty());
    let preview = fixture.diff(DiffSide::Unstaged, path);
    fixture.git(&["switch", "-c", "same-commit"]);
    assert!(staging::update_index(&fixture.target, &preview, &[0]).is_err());
    assert!(fixture.changes().staged.is_empty());
    assert!(!fixture.target.root.join(".git/index.lock").exists());
}

#[test]
fn selected_staged_hunk_keeps_other_staged_and_unstaged_edits_in_same_file() {
    let fixture = Fixture::empty("sha1");
    let base = text_file(&[]);
    let parent = fixture.seed(&[("same.txt", &base), ("other.txt", "original\n")]);
    let in_index = text_file(&[(4, "kept staged"), (23, "picked staged")]);
    let in_worktree = text_file(&[
        (4, "kept staged"),
        (23, "picked staged and then edited"),
        (43, "still only local"),
    ]);
    fixture.write("same.txt", &in_index);
    fixture.write("other.txt", "other staged\n");
    fixture.git(&["add", "same.txt", "other.txt"]);
    fixture.write("same.txt", &in_worktree);
    let current = fixture.changes();
    let diff = lookup(&current, DiffSide::Staged, "same.txt");
    assert_eq!(diff.hunks.len(), 2);
    let preview = staging::prepare_commit(
        &fixture.target,
        &current,
        CommitScope::Selected(vec![CommitSelection::Hunks {
            hunk_ids: vec![diff.hunks[1].id],
            diff,
        }]),
    )
    .unwrap();
    assert_eq!(preview.head.oid.as_deref(), Some(parent.as_str()));
    assert_eq!(preview.files.len(), 1);
    assert!(preview.text.contains("+picked staged\n"));
    assert!(!preview.text.contains("kept staged"));
    assert!(!preview.text.contains("other staged"));

    let oid = staging::commit(
        &fixture.target,
        &preview,
        "picked changes\n\nextra detail\n",
    )
    .unwrap();
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), oid);
    assert_eq!(fixture.git(&["rev-parse", "HEAD^"]).trim(), parent);
    assert_eq!(
        fixture.git(&["show", "HEAD:same.txt"]),
        text_file(&[(23, "picked staged")])
    );
    assert_eq!(fixture.git(&["show", "HEAD:other.txt"]), "original\n");
    assert_eq!(fixture.git(&["show", ":same.txt"]), in_index);
    assert_eq!(fixture.git(&["show", ":other.txt"]), "other staged\n");
    assert_eq!(fixture.read("same.txt"), in_worktree.as_bytes());
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%B"]).trim(),
        "picked changes\n\nextra detail"
    );
}

#[test]
fn selected_unstaged_hunks_compose_with_disjoint_staged_changes_and_reject_overlap() {
    let fixture = Fixture::empty("sha1");
    let base = text_file(&[]);
    fixture.seed(&[("same.txt", &base), ("other.txt", "before\n")]);
    let index = text_file(&[(4, "already staged")]);
    let worktree = text_file(&[
        (4, "already staged"),
        (23, "only commit this"),
        (42, "still local"),
    ]);
    fixture.write("same.txt", &index);
    fixture.write("other.txt", "independent staged\n");
    fixture.git(&["add", "-A"]);
    fixture.write("same.txt", &worktree);
    let current = fixture.changes();
    let diff = lookup(&current, DiffSide::Unstaged, "same.txt");
    assert_eq!(diff.hunks.len(), 2);
    let preview = staging::prepare_commit(
        &fixture.target,
        &current,
        CommitScope::Selected(vec![CommitSelection::Hunks {
            hunk_ids: vec![diff.hunks[0].id],
            diff,
        }]),
    )
    .unwrap();
    assert!(preview.text.contains("+only commit this"));
    assert!(!preview.text.contains("already staged"));
    assert!(!preview.text.contains("still local"));
    staging::commit(&fixture.target, &preview, "direct worktree hunk").unwrap();

    assert_eq!(
        fixture.git(&["show", "HEAD:same.txt"]),
        text_file(&[(23, "only commit this")])
    );
    assert_eq!(
        fixture.git(&["show", ":same.txt"]),
        text_file(&[(4, "already staged"), (23, "only commit this")])
    );
    assert_eq!(fixture.git(&["show", ":other.txt"]), "independent staged\n");
    assert_eq!(fixture.read("same.txt"), worktree.as_bytes());

    fixture.write(
        "same.txt",
        text_file(&[(4, "overlapping"), (23, "only commit this")]),
    );
    let current = fixture.changes();
    let diff = lookup(&current, DiffSide::Unstaged, "same.txt");
    let original = fixture.git(&["write-tree"]);
    let error = staging::prepare_commit(
        &fixture.target,
        &current,
        CommitScope::Selected(vec![CommitSelection::Hunks {
            hunk_ids: vec![diff.hunks[0].id],
            diff,
        }]),
    )
    .unwrap_err();
    assert!(error.contains("Cannot safely separate"), "{error}");
    assert_eq!(fixture.git(&["write-tree"]), original);
}

#[test]
fn selected_root_commit_supports_sha256_and_keeps_unselected_additions() {
    let fixture = Fixture::empty("sha256");
    fixture.write("staged.txt", "keep staged\n");
    fixture.write("new.txt", "commit first\n");
    fixture.git(&["add", "staged.txt"]);
    let current = fixture.changes();
    assert_eq!(current.head.oid, None);
    assert_eq!(
        current.head.branch_ref.as_deref(),
        Some(std::ffi::OsStr::new("refs/heads/main"))
    );
    let new = lookup(&current, DiffSide::Unstaged, "new.txt");
    let preview = staging::prepare_commit(
        &fixture.target,
        &current,
        CommitScope::Selected(vec![CommitSelection::File(new)]),
    )
    .unwrap();
    assert_eq!(preview.files.len(), 1);
    let oid = staging::commit(&fixture.target, &preview, "first selected").unwrap();
    assert_eq!(oid.len(), 64);
    assert_eq!(fixture.git(&["log", "-1", "--format=%P"]).trim(), "");
    assert_eq!(
        fixture.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "new.txt\n"
    );
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "staged.txt\n"
    );
}

#[test]
fn all_staged_confirmation_rejects_external_index_changes_and_ignores_unstaged_edits() {
    let fixture = Fixture::empty("sha1");
    let parent = fixture.seed(&[("a.txt", "original\n"), ("b.txt", "before\n")]);
    fixture.write("a.txt", "staged for confirmation\n");
    fixture.git(&["add", "a.txt"]);
    let current = fixture.changes();
    let preview =
        staging::prepare_commit(&fixture.target, &current, CommitScope::AllStaged).unwrap();
    fixture.write("b.txt", "externally added\n");
    fixture.git(&["add", "b.txt"]);
    let message = staging::commit(&fixture.target, &preview, "must not include b").unwrap_err();
    assert!(message.contains("The index changed"), "{message}");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), parent);
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "a.txt\nb.txt\n"
    );

    let preview =
        staging::prepare_commit(&fixture.target, &fixture.changes(), CommitScope::AllStaged)
            .unwrap();
    fixture.write("a.txt", "changed after preview but not staged\n");
    staging::commit(&fixture.target, &preview, "both staged").unwrap();
    assert_eq!(
        fixture.git(&["show", "HEAD:a.txt"]),
        "staged for confirmation\n"
    );
    assert_eq!(fixture.git(&["show", "HEAD:b.txt"]), "externally added\n");
    assert_eq!(
        fixture.read("a.txt"),
        b"changed after preview but not staged\n"
    );
    assert_eq!(fixture.git(&["diff", "--name-only"]), "a.txt\n");
}

#[test]
fn normal_hooks_run_and_cannot_expand_a_confirmed_selection() {
    let fixture = Fixture::empty("sha1");
    let parent = fixture.seed(&[("selected.txt", "one\n"), ("other.txt", "two\n")]);
    fixture.write("selected.txt", "selected\n");
    fixture.write("other.txt", "keep staged\n");
    fixture.git(&["add", "-A"]);
    let current = fixture.changes();
    let preview = staging::prepare_commit(
        &fixture.target,
        &current,
        CommitScope::Selected(vec![CommitSelection::File(lookup(
            &current,
            DiffSide::Staged,
            "selected.txt",
        ))]),
    )
    .unwrap();
    let original = fixture.git(&["write-tree"]);

    fixture.hook(
        "pre-commit",
        "#!/bin/sh\necho custom rejection >&2\nexit 1\n",
    );
    let error = staging::commit(&fixture.target, &preview, "rejected").unwrap_err();
    assert!(error.contains("custom rejection"), "{error}");

    fixture.hook("pre-commit", "#!/bin/sh\ngit add -- other.txt\n");
    let error = staging::commit(&fixture.target, &preview, "unexpected tree").unwrap_err();
    assert!(error.contains("confirm again"), "{error}");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), parent);
    assert_eq!(fixture.git(&["write-tree"]), original);

    fixture.hook(
        "pre-commit",
        "#!/bin/sh\nset -e\ntest \"$(git diff --cached --name-only)\" = selected.txt\n",
    );
    fixture.hook(
        "commit-msg",
        "#!/bin/sh\nprintf '\\nhook trailer\\n' >> \"$1\"\n",
    );
    fixture.hook("reference-transaction", "#!/bin/sh\ncat >/dev/null\n");
    fixture.hook(
        "post-commit",
        "#!/bin/sh\nset -e\ntest \"$(git diff --cached --name-only)\" = other.txt\nprintf 'ran' >hook-ran\n",
    );
    staging::commit(&fixture.target, &preview, "accepted").unwrap();
    assert_eq!(fixture.read("hook-ran"), b"ran");
    assert!(
        fixture
            .git(&["log", "-1", "--format=%B"])
            .contains("hook trailer")
    );
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "other.txt\n"
    );
}

#[test]
fn conflicts_are_visible_and_do_not_offer_text_hunks() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("conflict.txt", "base\n")]);
    fixture.git(&["switch", "-c", "other"]);
    let theirs = fixture.seed(&[("conflict.txt", "their content\n")]);
    fixture.git(&["switch", "main"]);
    let ours = fixture.seed(&[("conflict.txt", "our content\n")]);
    let merge = fixture.git_output(&["merge", "other"]);
    assert!(!merge.status.success());

    let current = fixture.changes();
    let conflict = lookup(&current, DiffSide::Unstaged, "conflict.txt");
    assert_eq!(conflict.file.kind, ChangeKind::Conflicted("UU".into()));
    assert!(conflict.hunks.is_empty());
    assert!(conflict.text.contains("our content"));
    assert!(conflict.text.contains("their content"));
    let unmerged_before = fixture.git(&["ls-files", "-u"]);
    assert!(staging::update_index(&fixture.target, &conflict, &[]).is_err());
    assert!(staging::prepare_commit(&fixture.target, &current, CommitScope::AllStaged).is_err());
    assert_eq!(fixture.git(&["ls-files", "-u"]), unmerged_before);
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), ours);
    assert_eq!(fixture.git(&["rev-parse", "MERGE_HEAD"]).trim(), theirs);
}

#[test]
fn selected_paths_bind_to_linked_worktree_and_support_split_index() {
    let fixture = Fixture::empty("sha1");
    let base = text_file(&[]);
    let parent = fixture.seed(&[("linked [source].txt", &base)]);
    let root = fixture.directory.path().join("关联工作树 [one]");
    fixture.git(&["worktree", "add", "-b", "linked", root.to_str().unwrap()]);
    let linked = WorktreeTarget {
        id: WorktreeId::new(2).unwrap(),
        root: root.canonicalize().unwrap(),
        path_revision: 0,
    };
    fixture.git(&["config", "core.splitIndex", "true"]);
    let path = "linked [source].txt";
    let updated = text_file(&[(6, "linked content")]);
    fs::write(linked.root.join(path), &updated).unwrap();
    let current = staging::changes(&linked).unwrap();
    let diff = lookup(&current, DiffSide::Unstaged, path);
    assert_eq!(diff.hunks.len(), 1);
    assert!(staging::update_index(&fixture.target, &diff, &[0]).is_err());
    staging::update_index(&linked, &diff, &[0]).unwrap();
    assert!(fixture.changes().staged.is_empty());

    let preview = staging::prepare_commit(
        &linked,
        &staging::changes(&linked).unwrap(),
        CommitScope::AllStaged,
    )
    .unwrap();
    assert!(staging::commit(&fixture.target, &preview, "wrong target").is_err());
    let oid = staging::commit(&linked, &preview, "linked branch only").unwrap();
    assert!(staging::changes(&linked).unwrap().staged.is_empty());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), parent);
    assert_eq!(fixture.git(&["rev-parse", "refs/heads/linked"]).trim(), oid);
    assert_eq!(fixture.read(path), base.as_bytes());
    assert_eq!(
        fs::read(linked.root.join(path)).unwrap(),
        updated.as_bytes()
    );
}

#[cfg(unix)]
#[test]
fn checkout_changes_at_the_same_oid_cannot_redirect_a_confirmed_commit() {
    let fixture = Fixture::empty("sha1");
    let parent = fixture.seed(&[("file.txt", "before\n")]);
    fixture.git(&["branch", "same-oid"]);
    fixture.write("file.txt", "selected\n");
    fixture.git(&["add", "file.txt"]);
    let preview =
        staging::prepare_commit(&fixture.target, &fixture.changes(), CommitScope::AllStaged)
            .unwrap();

    // Simulate a low-level checkout change after confirmation and after Git started.
    fixture.hook(
        "pre-commit",
        "#!/bin/sh\ngit symbolic-ref HEAD refs/heads/same-oid\n",
    );
    let error = staging::commit(&fixture.target, &preview, "must stay on main").unwrap_err();
    assert!(error.contains("confirm again"), "{error}");
    assert_eq!(fixture.git(&["rev-parse", "main"]).trim(), parent);
    assert_eq!(fixture.git(&["rev-parse", "same-oid"]).trim(), parent);
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "file.txt\n"
    );
    assert!(!fixture.target.root.join(".git/index.lock").exists());
}

#[cfg(unix)]
#[test]
fn textual_hunk_uses_literal_path_bytes_and_preserves_the_missing_newline() {
    use std::os::unix::ffi::OsStringExt;

    let fixture = Fixture::empty("sha1");
    // APFS permits tabs and newlines but rejects malformed UTF-8 path components.
    let bytes: &[u8] = if cfg!(target_os = "macos") {
        ":(glob)*-line\t\n-符号.txt".as_bytes()
    } else {
        b":(glob)*-line\t\n-\xff.txt"
    };
    let name = std::ffi::OsString::from_vec(bytes.to_vec());
    let path = PathBuf::from(&name);
    let mut baseline = text_file(&[]);
    baseline.pop();
    fs::write(fixture.target.root.join(&path), &baseline).unwrap();
    fixture.git(&["add", "-A"]);
    fixture.git(&["commit", "--quiet", "-m", "literal filename baseline"]);
    let worktree = baseline.replace("line 45", "final line still unterminated");
    fs::write(fixture.target.root.join(&path), &worktree).unwrap();
    let snapshot = fixture.changes();
    let file = snapshot
        .unstaged
        .iter()
        .find(|file| file.path == path)
        .unwrap();
    let preview = staging::diff(&snapshot, DiffSide::Unstaged, file).unwrap();
    assert_eq!(preview.hunks.len(), 1);
    staging::update_index(&fixture.target, &preview, &[0]).unwrap();
    let state = fixture.changes();
    assert!(state.unstaged.is_empty());
    assert_eq!(state.staged[0].path, path);
    let index_diff = staging::diff(&state, DiffSide::Staged, &state.staged[0]).unwrap();
    staging::update_index(&fixture.target, &index_diff, &[0]).unwrap();
    assert_eq!(
        fs::read(fixture.target.root.join(&path)).unwrap(),
        worktree.as_bytes()
    );
    assert!(fixture.changes().staged.is_empty());
}

#[cfg(unix)]
#[test]
fn configured_signing_failure_keeps_the_original_ref_and_index() {
    let fixture = Fixture::empty("sha1");
    let parent = fixture.seed(&[("file.txt", "before\n")]);
    fixture.write("file.txt", "staged content\n");
    fixture.git(&["add", "file.txt"]);
    let before = fixture.git(&["write-tree"]);
    fixture.hook(
        "fixture-signer",
        "#!/bin/sh\ncat >/dev/null\nprintf 'attempted' >signing-attempt\nexit 1\n",
    );
    fixture.git(&["config", "commit.gpgSign", "true"]);
    fixture.git(&["config", "gpg.format", "openpgp"]);
    let signer = fixture.target.root.join(".git/hooks/fixture-signer");
    fixture.git(&["config", "gpg.program", signer.to_str().unwrap()]);

    let preview =
        staging::prepare_commit(&fixture.target, &fixture.changes(), CommitScope::AllStaged)
            .unwrap();
    let error = staging::commit(&fixture.target, &preview, "should require signing").unwrap_err();
    assert!(error.contains("gpg"), "{error}");
    assert_eq!(fixture.read("signing-attempt"), b"attempted");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), parent);
    assert_eq!(fixture.git(&["write-tree"]), before);
}

#[cfg(unix)]
#[test]
fn index_publish_failure_reports_the_created_commit_and_preserves_recovery_index() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[
        ("other.txt", "original other\n"),
        ("file.txt", "original\n"),
    ]);
    fixture.write("other.txt", "still staged\n");
    fixture.git(&["add", "other.txt"]);
    fixture.write("file.txt", "selected worktree change\n");
    let snapshot = fixture.changes();
    let preview = staging::prepare_commit(
        &fixture.target,
        &snapshot,
        CommitScope::Selected(vec![CommitSelection::File(lookup(
            &snapshot,
            DiffSide::Unstaged,
            "file.txt",
        ))]),
    )
    .unwrap();
    // Simulate an index publication failure after Git already moved the branch.
    fixture.hook(
        "post-commit",
        "#!/bin/sh\nmv .git/index.lock .git/missing-lock-test\n",
    );
    let error = staging::commit(&fixture.target, &preview, "commit reached branch").unwrap_err();
    let oid = fixture.git(&["rev-parse", "HEAD"]);
    assert!(error.contains(oid.trim()), "{error}");
    assert!(error.contains("Recovery index kept at"), "{error}");
    assert_eq!(
        fixture.git(&["show", "HEAD:file.txt"]),
        "selected worktree change\n"
    );
    assert_eq!(fixture.git(&["show", ":file.txt"]), "original\n");
    assert_eq!(fixture.git(&["show", ":other.txt"]), "still staged\n");
    let recovery = fs::read_dir(fixture.target.root.join(".git"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("githalo-")
        })
        .unwrap()
        .join("remaining-index");
    assert!(error.contains(recovery.to_str().unwrap()), "{error}");
    let verified = assert_git(
        fixture_git(fixture.directory.path())
            .arg("-C")
            .arg(&fixture.target.root)
            .env("GIT_INDEX_FILE", &recovery)
            .args(["diff", "--cached", "--name-only"])
            .output()
            .unwrap(),
    );
    assert_eq!(verified, "other.txt\n");
}

#[test]
fn selected_untracked_file_can_be_the_first_commit_without_an_index() {
    let fixture = Fixture::empty("sha1");
    fixture.write("first.txt", "commit me\n");
    fixture.write("left.txt", "leave me untracked\n");
    assert!(!fixture.target.root.join(".git/index").exists());
    let snapshot = fixture.changes();
    let preview = staging::prepare_commit(
        &fixture.target,
        &snapshot,
        CommitScope::Selected(vec![CommitSelection::File(lookup(
            &snapshot,
            DiffSide::Unstaged,
            "first.txt",
        ))]),
    )
    .unwrap();
    assert!(!fixture.target.root.join(".git/index").exists());
    let oid = staging::commit(&fixture.target, &preview, "initial selection").unwrap();
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), oid);
    assert_eq!(
        fixture.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "first.txt\n"
    );
    assert_eq!(fixture.git(&["status", "--porcelain"]), "?? left.txt\n");
}

#[test]
fn file_deletion_does_not_stage_untracked_children_of_its_replacement() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("node", "old file\n")]);
    let path = fixture.target.root.join("node");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fixture.write("node/child", "new child\n");

    let deleted = fixture.diff(DiffSide::Unstaged, "node");
    staging::update_index(&fixture.target, &deleted, &[]).unwrap();
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-status"]),
        "D\tnode\n"
    );
    assert_eq!(
        fixture.git(&["ls-files", "--others", "--exclude-standard"]),
        "node/child\n"
    );

    fixture.git(&["add", "node/child"]);
    let snapshot = fixture.changes();
    let child = lookup(&snapshot, DiffSide::Staged, "node/child");
    let parent = lookup(&snapshot, DiffSide::Staged, "node");
    let preview = staging::prepare_commit(
        &fixture.target,
        &snapshot,
        CommitScope::Selected(vec![
            CommitSelection::File(child),
            CommitSelection::File(parent),
        ]),
    )
    .unwrap();
    staging::commit(&fixture.target, &preview, "select related changes").unwrap();
    assert_eq!(
        fixture.git(&["ls-tree", "-r", "--name-only", "HEAD"]),
        "node/child\n"
    );
    assert_eq!(fixture.read("node/child"), b"new child\n");
    assert!(fixture.changes().staged.is_empty());
}

#[test]
fn embedded_worktree_diff_identifies_the_gitlink_instead_of_its_metadata() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("outer.txt", "before\n")]);
    let nested = fixture.target.root.join("nested");
    // Clone an existing offline fixture locally so the embedded worktree has a HEAD.
    let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git/fixtures/sync.bundle");
    assert_git(
        fixture_git(fixture.directory.path())
            .args([
                "-c",
                "protocol.file.allow=always",
                "clone",
                "--quiet",
                "--single-branch",
                "--branch",
                "base",
            ])
            .arg(bundle)
            .arg(githalo::platform::git_path(&nested))
            .output()
            .unwrap(),
    );
    let oid = assert_git(
        fixture_git(fixture.directory.path())
            .arg("-C")
            .arg(githalo::platform::git_path(&nested))
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap(),
    );
    let preview = fixture.diff(DiffSide::Unstaged, "nested");
    assert_eq!(&*preview.text, format!("Subproject commit {oid}"));
    assert!(preview.hunks.is_empty());
    staging::update_index(&fixture.target, &preview, &[]).unwrap();
    assert_eq!(
        fixture.git(&["ls-files", "--stage", "--", "nested"]),
        format!("160000 {} 0\tnested\n", oid.trim())
    );
}

#[test]
fn commit_preview_includes_gitlinks_despite_diff_ignore_submodules_and_rejects_a_moved_index() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("ordinary.txt", "before\n")]);
    let original = "1".repeat(40);
    let selected = "2".repeat(40);
    let latest = "3".repeat(40);
    let stage_gitlink = |oid| {
        // Submodule commits belong to the submodule's object database.
        let entry = format!("160000,{oid},submodule");
        fixture.git(&["update-index", "--add", "--cacheinfo", &entry]);
    };
    stage_gitlink(&original);
    fixture.git(&["commit", "-qm", "original submodule pointer"]);

    fixture.git(&["config", "diff.ignoreSubmodules", "all"]);
    fixture.write("ordinary.txt", "include me\n");
    fixture.git(&["add", "ordinary.txt"]);
    stage_gitlink(&selected);
    let current = fixture.changes();
    let gitlink = lookup(&current, DiffSide::Staged, "submodule");
    assert!(gitlink.hunks.is_empty());
    assert!(
        gitlink
            .text
            .contains(&format!("-Subproject commit {original}"))
    );
    assert!(
        gitlink
            .text
            .contains(&format!("+Subproject commit {selected}"))
    );

    let prepared =
        staging::prepare_commit(&fixture.target, &current, CommitScope::AllStaged).unwrap();
    let shown_paths = |preview: &staging::CommitPreview| {
        preview
            .files
            .iter()
            .map(|file| file.path.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(shown_paths(&prepared), ["ordinary.txt", "submodule"]);
    assert!(
        prepared
            .text
            .contains(&format!("+Subproject commit {selected}"))
    );
    stage_gitlink(&latest);
    assert!(
        staging::commit(&fixture.target, &prepared, "stale")
            .unwrap_err()
            .contains("The index changed")
    );
    assert_eq!(
        fixture.git(&["ls-tree", "HEAD", "submodule"]),
        format!("160000 commit {original}\tsubmodule\n"),
    );

    let prepared =
        staging::prepare_commit(&fixture.target, &fixture.changes(), CommitScope::AllStaged)
            .unwrap();
    assert_eq!(shown_paths(&prepared), ["ordinary.txt", "submodule"]);
    assert!(
        prepared
            .text
            .contains(&format!("+Subproject commit {latest}"))
    );
    staging::commit(&fixture.target, &prepared, "include both confirmed files").unwrap();
    assert_eq!(
        fixture.git(&["ls-tree", "HEAD", "submodule"]),
        format!("160000 commit {latest}\tsubmodule\n"),
    );
    assert_eq!(
        fixture.git(&[
            "diff",
            "--ignore-submodules=none",
            "--name-only",
            "HEAD^",
            "HEAD"
        ]),
        "ordinary.txt\nsubmodule\n",
    );
}

#[test]
fn empty_intent_to_add_file_can_be_staged_and_unstaged() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("existing.txt", "initial\n")]);
    fixture.write("empty.txt", "");
    fixture.write("kept-intent.txt", "keep this pending\n");
    fixture.git(&["add", "-N", "empty.txt", "kept-intent.txt"]);
    let new = fixture.diff(DiffSide::Unstaged, "empty.txt");
    assert_eq!(new.file.kind, ChangeKind::Added);
    assert!(fixture.changes().staged.is_empty());
    staging::update_index(&fixture.target, &new, &[]).unwrap();
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "empty.txt\n"
    );
    let staged = fixture.diff(DiffSide::Staged, "empty.txt");
    assert_eq!(staged.file.kind, ChangeKind::Added);
    staging::update_index(&fixture.target, &staged, &[]).unwrap();
    assert!(fixture.changes().staged.is_empty());
    assert_eq!(
        fixture.diff(DiffSide::Unstaged, "empty.txt").file.kind,
        ChangeKind::Untracked
    );
    assert_eq!(
        fixture
            .diff(DiffSide::Unstaged, "kept-intent.txt")
            .file
            .kind,
        ChangeKind::Added
    );
    assert_eq!(fixture.read("empty.txt"), b"");
    assert_eq!(fixture.read("kept-intent.txt"), b"keep this pending\n");
}

#[test]
fn nonempty_intent_to_add_file_can_be_committed_without_other_index_changes() {
    let fixture = Fixture::empty("sha256");
    fixture.seed(&[("existing.txt", "initial\n")]);
    fixture.write("existing.txt", "still staged\n");
    fixture.git(&["add", "existing.txt"]);
    fixture.write("intent.txt", "only commit this\n");
    fixture.write("kept-intent.txt", "keep this pending\n");
    fixture.git(&["add", "-N", "intent.txt", "kept-intent.txt"]);

    let current = fixture.changes();
    let selected = lookup(&current, DiffSide::Unstaged, "intent.txt");
    assert_eq!(selected.file.kind, ChangeKind::Added);
    let preview = staging::prepare_commit(
        &fixture.target,
        &current,
        CommitScope::Selected(vec![CommitSelection::File(selected)]),
    )
    .unwrap();
    assert_eq!(preview.files.len(), 1);
    assert!(preview.text.contains("+only commit this"));
    staging::commit(&fixture.target, &preview, "commit a pending file").unwrap();
    assert_eq!(
        fixture.git(&["show", "HEAD:intent.txt"]),
        "only commit this\n"
    );
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "existing.txt\n"
    );
    assert_eq!(
        fixture
            .diff(DiffSide::Unstaged, "kept-intent.txt")
            .file
            .kind,
        ChangeKind::Added
    );
    assert_eq!(fixture.read("kept-intent.txt"), b"keep this pending\n");
}

#[cfg(unix)]
#[test]
fn file_checks_use_literal_paths_and_keep_rename_detection() {
    let fixture = Fixture::empty("sha1");
    let path = ":(glob)*-selected.txt";
    let baseline = text_file(&[]);
    let older_contents = "unrelated tracked file before\n";
    let newer_contents = "unrelated tracked file after!\n";
    assert_eq!(older_contents.len(), newer_contents.len());
    let marker = fixture.target.root.join(".git/unrelated-filter-ran");
    fixture.hook(
        "scope-audit",
        "#!/bin/sh\nprintf ran >.git/unrelated-filter-ran\ncat\n",
    );
    fixture.git(&[
        "config",
        "filter.scope-audit.clean",
        "sh .git/hooks/scope-audit",
    ]);
    fixture.seed(&[
        (".gitattributes", "unrelated.txt filter=scope-audit\n"),
        ("unrelated.txt", older_contents),
        ("rename-source.txt", "exact contents for the rename\n"),
        (path, &baseline),
    ]);
    fs::remove_file(&marker).unwrap();
    let unrelated = fixture.target.root.join("unrelated.txt");
    let indexed_mtime = unrelated.metadata().unwrap().modified().unwrap();
    fixture.write("unrelated.txt", newer_contents);
    // Git may read paths whose stat data still matches when writing an index.
    // Keep the size but change the mtime so the filter measures read scope.
    fs::File::open(unrelated)
        .unwrap()
        .set_modified(indexed_mtime - std::time::Duration::from_secs(5))
        .unwrap();
    fixture.write(path, text_file(&[(10, "picked hunk")]));
    let current = fixture.changes();
    assert!(
        marker.exists(),
        "control: whole status checks the unrelated file"
    );
    fs::remove_file(&marker).unwrap();

    let selected = lookup(&current, DiffSide::Unstaged, path);
    assert_eq!(selected.hunks.len(), 1);
    assert!(
        !marker.exists(),
        "single-file preview checked an unrelated file"
    );
    staging::update_index(&fixture.target, &selected, &[0]).unwrap();
    assert!(
        !marker.exists(),
        "single-file update checked an unrelated file"
    );
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        format!("{path}\n")
    );
    assert_eq!(fixture.read("unrelated.txt"), newer_contents.as_bytes());
    assert_eq!(
        fixture.git(&["diff", "--name-only", "--", "unrelated.txt"]),
        "unrelated.txt\n"
    );

    fixture.git(&["rm", "rename-source.txt"]);
    let deletion = fixture.diff(DiffSide::Staged, "rename-source.txt");
    assert_eq!(deletion.file.kind, ChangeKind::Deleted);
    fixture.write("rename-target.txt", "exact contents for the rename\n");
    fixture.git(&["add", "rename-target.txt"]);
    let error = staging::update_index(&fixture.target, &deletion, &[]).unwrap_err();
    assert!(error.contains("The file diff changed"), "{error}");
    let rename = fixture.diff(DiffSide::Staged, "rename-target.txt");
    assert_eq!(rename.file.kind, ChangeKind::Renamed);
    assert_eq!(
        rename.file.previous_path.as_deref(),
        Some(Path::new("rename-source.txt"))
    );
    assert!(rename.text.contains("rename from rename-source.txt"));
    assert!(rename.text.contains("rename to rename-target.txt"));
}

#[test]
fn commit_respects_custom_core_hooks_path_and_no_verify_flag() {
    let fixture = Fixture::empty("sha1");
    fixture.write("a.txt", "v1\n");
    fixture.git(&["add", "a.txt"]);
    fixture.git(&["commit", "-m", "init"]);

    // 配置自定义 core.hooksPath 并放入拒绝提交的 pre-commit hook
    let hooks_dir = fixture.target.root.join("custom hooks");
    install_hook(
        &hooks_dir,
        "pre-commit",
        "#!/bin/sh\necho 'blocked by custom hook' >&2\nexit 1\n",
    );
    fixture.git(&["config", "--local", "core.hooksPath", "custom hooks"]);

    fixture.write("a.txt", "v2\n");
    fixture.git(&["add", "a.txt"]);

    let snap = staging::changes(&fixture.target).unwrap();
    let preview = staging::prepare_commit(&fixture.target, &snap, CommitScope::AllStaged).unwrap();

    // 默认开启 hook：必须被 custom-hooks/pre-commit 拦截
    let err = staging::commit(&fixture.target, &preview, "should fail hook").unwrap_err();
    assert!(
        err.contains("blocked by custom hook"),
        "unexpected err: {err}"
    );

    // 显式开启 no_verify：应跳过 hook 并成功提交
    let oid = staging::commit_with_options(
        &fixture.target,
        &preview,
        "bypass hook",
        staging::CommitOptions {
            sign_off: false,
            no_verify: true,
        },
    )
    .unwrap();
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s", &oid]).trim(),
        "bypass hook"
    );
}

#[test]
fn stage_single_block_for_unstaged_deleted_file_removes_index_entry_instead_of_writing_empty_blob()
{
    let fixture = Fixture::empty("sha1");
    fixture.write("multi.txt", "one\ntwo\nthree\n");
    fixture.git(&["add", "multi.txt"]);
    fixture.git(&["commit", "-m", "init"]);

    // 删除工作区文件但不暂存，此时为 Unstaged + Deleted
    fs::remove_file(fixture.target.root.join("multi.txt")).unwrap();
    let diff = fixture.diff(DiffSide::Unstaged, "multi.txt");
    assert_eq!(diff.file.kind, ChangeKind::Deleted);

    // 通过单块应用接口暂存唯一删除块后，索引条目必须被移除（staged 为 Deleted），绝不能写入 0 字节空文件
    staging::apply_diff_block_to_index(&fixture.target, &diff, 0, false).unwrap();
    let after = staging::changes(&fixture.target).unwrap();
    assert!(
        after
            .staged
            .iter()
            .any(|f| f.path == Path::new("multi.txt") && f.kind == ChangeKind::Deleted),
        "expected multi.txt staged as Deleted, got staged={:?}",
        after.staged
    );
    assert!(
        !after
            .unstaged
            .iter()
            .any(|f| f.path == Path::new("multi.txt")),
        "multi.txt should no longer be in unstaged: {:?}",
        after.unstaged
    );
}

#[test]
fn checked_paths_commits_only_selected_untracked_files_without_polluting_other_files() {
    let fixture = Fixture::empty("sha1");
    // Model a filesystem where a same-size edit and the index have the same timestamp.
    fixture.git(&["config", "core.trustctime", "false"]);
    fixture.git(&["config", "core.checkStat", "minimal"]);
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let set_stamp = |name: &str| {
        fs::OpenOptions::new()
            .write(true)
            .open(fixture.target.root.join(name))
            .unwrap()
            .set_modified(stamp)
            .unwrap();
    };
    fixture.write("tracked.txt", "v1\n");
    set_stamp("tracked.txt");
    fixture.git(&["add", "tracked.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "fixture baseline"]);
    set_stamp(".git/index");
    fixture.write("tracked.txt", "v2\n");
    set_stamp("tracked.txt");
    fixture.write("picked.md", "# release\n");
    fixture.write("other-untracked.md", "keep untracked\n");

    let snap = fixture.changes();
    assert!(snap.staged.is_empty());
    assert!(
        snap.unstaged
            .iter()
            .any(|file| file.path == Path::new("tracked.txt"))
    );

    let oid = staging::quick_commit_scope(
        &fixture.target,
        &snap,
        CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("picked.md")],
            include_staged_only: Vec::new(),
        },
        "feat: commit only picked untracked file",
        staging::CommitOptions::default(),
    )
    .unwrap();

    assert_eq!(fixture.git(&["show", "HEAD:picked.md"]), "# release\n");
    assert_eq!(fixture.git(&["show", "HEAD:tracked.txt"]), "v1\n");
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s", &oid]).trim(),
        "feat: commit only picked untracked file"
    );
    // 真实暂存区依然无任何多余暂存项
    assert_eq!(fixture.git(&["diff", "--cached", "--name-only"]), "");
    let after = fixture.changes();
    assert!(after.staged.is_empty());
    assert!(
        after
            .unstaged
            .iter()
            .any(|f| f.path == Path::new("tracked.txt") && f.kind == ChangeKind::Modified)
    );
    assert!(
        after
            .unstaged
            .iter()
            .any(|f| f.path == Path::new("other-untracked.md") && f.kind == ChangeKind::Untracked)
    );
    assert!(
        !after
            .unstaged
            .iter()
            .any(|f| f.path == Path::new("picked.md"))
    );
}

#[test]
fn checked_paths_commits_mixed_full_partial_and_preserves_excluded_staged_entries() {
    let fixture = Fixture::empty("sha256");
    let baseline = text_file(&[]);
    fixture.seed(&[
        ("partial.txt", &baseline),
        ("excluded-staged.txt", "v1\n"),
        ("modified.txt", "old\n"),
    ]);

    // 1. partial.txt 半选（仅前段改动进 staged，后段改动留在 unstaged）
    let staged_partial = baseline.replace("line 05\n", "staged chunk\n");
    fixture.write("partial.txt", &staged_partial);
    fixture.git(&["add", "partial.txt"]);
    let working_partial = staged_partial.replace("line 40\n", "unstaged chunk\n");
    fixture.write("partial.txt", &working_partial);

    // 2. excluded-staged.txt 已在真实 Index 暂存，但在 UI 被用户取消勾选
    fixture.write("excluded-staged.txt", "must stay staged\n");
    fixture.git(&["add", "excluded-staged.txt"]);

    // 3. modified.txt 未暂存修改 & untracked.md 未跟踪文件（均勾选为 full）
    fixture.write("modified.txt", "new\n");
    fixture.write("untracked.md", "doc content\n");

    let snap = fixture.changes();
    let preview = staging::prepare_commit(
        &fixture.target,
        &snap,
        CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("modified.txt"), PathBuf::from("untracked.md")],
            include_staged_only: vec![PathBuf::from("partial.txt")],
        },
    )
    .unwrap();
    let committed_names: Vec<_> = preview
        .files
        .iter()
        .map(|f| f.path.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        committed_names,
        vec!["modified.txt", "partial.txt", "untracked.md"]
    );

    staging::commit(&fixture.target, &preview, "mixed checked commit").unwrap();

    // 验证新提交包含预期内容
    assert_eq!(fixture.git(&["show", "HEAD:modified.txt"]), "new\n");
    assert_eq!(fixture.git(&["show", "HEAD:untracked.md"]), "doc content\n");
    assert_eq!(fixture.git(&["show", "HEAD:partial.txt"]), staged_partial);
    assert_eq!(fixture.git(&["show", "HEAD:excluded-staged.txt"]), "v1\n");

    // 验证被排除的已暂存文件完好保留在 Index；partial.txt 的未暂存改动完好留在工作区
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]).trim(),
        "excluded-staged.txt"
    );
    assert_eq!(
        fixture.git(&["show", ":excluded-staged.txt"]),
        "must stay staged\n"
    );
    assert_eq!(fixture.read("partial.txt"), working_partial.as_bytes());
    let after = fixture.changes();
    assert_eq!(after.staged.len(), 1);
    assert_eq!(after.staged[0].path, Path::new("excluded-staged.txt"));
    assert_eq!(after.unstaged.len(), 1);
    assert_eq!(after.unstaged[0].path, Path::new("partial.txt"));
}

#[test]
fn checked_paths_supports_initial_unborn_branch_commit_without_index() {
    let fixture = Fixture::empty("sha1");
    fixture.write("README.md", "# first\n");
    fixture.write("draft.txt", "leave untracked\n");
    assert!(!fixture.target.root.join(".git/index").exists());

    let snap = fixture.changes();
    let oid = staging::quick_commit_scope(
        &fixture.target,
        &snap,
        CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("README.md")],
            include_staged_only: Vec::new(),
        },
        "chore: initial commit",
        staging::CommitOptions::default(),
    )
    .unwrap();

    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), oid);
    assert_eq!(fixture.git(&["show", "HEAD:README.md"]), "# first\n");
    assert_eq!(
        fixture.git(&["status", "--porcelain"]).trim(),
        "?? draft.txt"
    );
}

#[test]
fn checked_paths_handles_staged_rename_with_edits_and_staged_delete_recreate() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[
        ("old_name.txt", "body line 1\n"),
        ("recreate.txt", "before delete\n"),
    ]);

    // 1. 已暂存重命名 old_name.txt -> new_name.txt 且工作区继续编辑 new_name.txt
    fixture.git(&["mv", "old_name.txt", "new_name.txt"]);
    fixture.write("new_name.txt", "body line 1\nedited in worktree\n");

    // 2. 已暂存删除 recreate.txt 后工作区又创建同名新文件
    fixture.git(&["rm", "recreate.txt"]);
    fixture.write("recreate.txt", "recreated untracked body\n");

    // 先测试全量勾选 new_name.txt 与 recreate.txt
    let snap = fixture.changes();
    staging::quick_commit_scope(
        &fixture.target,
        &snap,
        CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("new_name.txt"), PathBuf::from("recreate.txt")],
            include_staged_only: Vec::new(),
        },
        "commit rename+edit and recreate",
        staging::CommitOptions::default(),
    )
    .unwrap();

    assert!(
        !fixture
            .git(&["ls-tree", "-r", "--name-only", "HEAD"])
            .lines()
            .any(|l| l == "old_name.txt")
    );
    assert_eq!(
        fixture.git(&["show", "HEAD:new_name.txt"]),
        "body line 1\nedited in worktree\n"
    );
    assert_eq!(
        fixture.git(&["show", "HEAD:recreate.txt"]),
        "recreated untracked body\n"
    );
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn checked_paths_rejects_worktree_modification_after_prepare_commit() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("tracked.txt", "v1\n")]);
    fixture.write("new.txt", "before review edit\n");

    let snap = fixture.changes();
    let preview = staging::prepare_commit(
        &fixture.target,
        &snap,
        CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("new.txt")],
            include_staged_only: Vec::new(),
        },
    )
    .unwrap();

    // 审阅弹窗打开期间，外部修改了工作区文件内容
    fixture.write("new.txt", "mutated during review\n");
    let head_before = fixture.git(&["rev-parse", "HEAD"]);
    let err = staging::commit(&fixture.target, &preview, "stale preview").unwrap_err();
    assert!(!err.is_empty());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head_before);
    assert!(fixture.changes().staged.is_empty());
}

#[test]
fn pre_commit_checks_only_checked_files_and_rejects_both_commit_and_amend() {
    let fixture = Fixture::empty("sha1");
    fixture.git(&["config", "--unset", "core.hooksPath"]);
    let head = fixture.seed(&[("file.js", "before\n"), ("keep.txt", "before\n")]);
    fixture.write("file.js", "debugger;\n");
    fixture.write("keep.txt", "already staged\n");
    fixture.git(&["add", "keep.txt"]);
    fixture.hook(
        "pre-commit",
        "#!/bin/sh\nset -e\ngit diff --cached --name-only > checked-files\necho 'lint failed on file.js' >&2\nexit 1\n",
    );
    let scope = CommitScope::CheckedPaths {
        include_full: vec!["file.js".into()],
        include_staged_only: vec![],
    };
    let snapshot = fixture.changes();
    let index = fixture.read(".git/index");
    for amend in [false, true] {
        let result = if amend {
            staging::amend_with_scope(
                &fixture.target,
                &snapshot,
                &head,
                scope.clone(),
                "amend",
                Default::default(),
            )
        } else {
            staging::quick_commit_scope(
                &fixture.target,
                &snapshot,
                scope.clone(),
                "commit",
                Default::default(),
            )
        };
        let error = result.unwrap_err();
        assert!(
            error.lines().next().unwrap().contains("pre-commit"),
            "{error}"
        );
        assert!(error.contains("lint failed on file.js"), "{error}");
        assert_eq!(fixture.read("checked-files"), b"file.js\n");
        fs::remove_file(fixture.target.root.join("checked-files")).unwrap();
        assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), head);
        assert_eq!(fixture.read(".git/index"), index);
        assert_eq!(fixture.read("file.js"), b"debugger;\n");
        assert!(!fixture.target.root.join(".git/index.lock").exists());
    }
}

#[test]
fn a_disappearing_commit_msg_hook_cannot_turn_into_a_successful_check() {
    let fixture = Fixture::empty("sha1");
    let head = fixture.seed(&[("a", "old\n")]);
    fixture.write("a", "new\n");
    fixture.git(&["add", "a"]);
    fixture.hook("commit-msg", "#!/bin/sh\nexit 1\n");
    fixture.hook(
        "prepare-commit-msg",
        "#!/bin/sh\nmv .git/hooks/commit-msg .git/hooks/commit-msg.disabled\n",
    );
    let error = staging::quick_commit_staged(
        &fixture.target,
        &fixture.changes(),
        "check",
        Default::default(),
    )
    .unwrap_err();
    assert!(
        error.lines().next().unwrap().contains("commit-msg"),
        "{error}"
    );
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(fixture.git(&["show", ":a"]), "new\n");
}

#[test]
fn a_linked_worktree_uses_the_shared_default_pre_commit_hook() {
    let fixture = Fixture::empty("sha1");
    let head = fixture.seed(&[("file.js", "old\n")]);
    fixture.git(&["config", "--unset", "core.hooksPath"]);
    let root = fixture.directory.path().join("linked hooks");
    fixture.git(&["worktree", "add", "-b", "linked", root.to_str().unwrap()]);
    let target = WorktreeTarget {
        id: WorktreeId::new(2).unwrap(),
        root: root.canonicalize().unwrap(),
        path_revision: 0,
    };
    fixture.hook(
        "pre-commit",
        "#!/bin/sh\necho shared-hook-failure >&2\nexit 1\n",
    );
    fs::write(target.root.join("file.js"), "bad\n").unwrap();
    let error = staging::quick_commit_scope(
        &target,
        &staging::changes(&target).unwrap(),
        CommitScope::CheckedPaths {
            include_full: vec!["file.js".into()],
            include_staged_only: vec![],
        },
        "blocked",
        Default::default(),
    )
    .unwrap_err();
    assert!(error.contains("shared-hook-failure"), "{error}");
    assert_eq!(
        fixture.git(&["rev-parse", "refs/heads/linked"]).trim(),
        head
    );
}

#[test]
fn amend_honors_git_no_verify_without_skipping_other_hooks_or_losing_merge_parents() {
    let fixture = Fixture::empty("sha1");
    fixture.seed(&[("base", "base\n")]);
    fixture.git(&["switch", "-c", "side"]);
    fixture.seed(&[("side", "side\n")]);
    fixture.git(&["switch", "main"]);
    fixture.git(&["merge", "--no-ff", "-m", "merge", "side"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let parents = fixture.git(&["show", "-s", "--format=%P"]);
    assert_eq!(parents.split_whitespace().count(), 2);
    fixture.hook(
        "commit-msg",
        "#!/bin/sh\necho 'rejected subject' >&2\nexit 1\n",
    );
    fixture.hook(
        "prepare-commit-msg",
        "#!/bin/sh\nprintf '\\nprepared\\n' >> \"$1\"\n",
    );
    fixture.hook(
        "post-rewrite",
        "#!/bin/sh\ntest \"$1\" = amend && cat > rewrite.txt\n",
    );
    let snapshot = fixture.changes();
    let amend = |no_verify| {
        staging::amend_with_scope(
            &fixture.target,
            &snapshot,
            head.trim(),
            CommitScope::AllStaged,
            "reword",
            staging::CommitOptions {
                sign_off: false,
                no_verify,
            },
        )
    };
    let error = amend(false).unwrap_err();
    assert!(
        error.lines().next().unwrap().contains("commit-msg"),
        "{error}"
    );
    assert!(error.contains("rejected subject"));
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    let oid = amend(true).unwrap();
    assert_eq!(fixture.git(&["show", "-s", "--format=%P"]), parents);
    assert!(
        fixture
            .git(&["show", "-s", "--format=%B"])
            .contains("prepared")
    );
    let rewrites = String::from_utf8(fixture.read("rewrite.txt")).unwrap();
    assert_eq!(rewrites.trim(), format!("{} {oid}", head.trim()));
}

#[test]
fn amend_rejects_a_hook_that_stages_an_excluded_file() {
    let fixture = Fixture::empty("sha1");
    let head = fixture.seed(&[("a", "one\n"), ("b", "two\n")]);
    fixture.write("a", "chosen\n");
    fixture.write("b", "not chosen\n");
    fixture.git(&["add", "a"]);
    fixture.hook("pre-commit", "#!/bin/sh\ngit add -- b\n");
    let index = fixture.read(".git/index");
    let error = staging::amend_with_scope(
        &fixture.target,
        &fixture.changes(),
        &head,
        CommitScope::AllStaged,
        "guarded amend",
        Default::default(),
    )
    .unwrap_err();
    assert!(error.contains("confirm again"), "{error}");
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(fixture.read(".git/index"), index);
    assert_eq!(fixture.read("b"), b"not chosen\n");
}

#[test]
fn failing_hook_can_write_more_than_a_pipe_without_losing_the_final_error() {
    let fixture = Fixture::empty("sha1");
    fixture.write("file.js", "bad\n");
    fixture.git(&["add", "file.js"]);
    fixture.write(".git/large-log", vec![b'x'; 1024 * 1024]);
    fixture.hook(
        "pre-commit",
        "#!/bin/sh\necho started\ncat .git/large-log >&2\necho 'last error' >&2\nexit 1\n",
    );
    let err = staging::quick_commit_staged(
        &fixture.target,
        &fixture.changes(),
        "reject",
        Default::default(),
    )
    .unwrap_err();
    assert!(err.contains("started") && err.contains("last error"));
    assert!(err.len() < 17 * 1024);
    assert!(
        !fixture
            .git_output(&["rev-parse", "--verify", "HEAD"])
            .status
            .success()
    );
}

#[test]
fn amend_with_scope_merges_checked_files_or_updates_message_preserving_excluded_index() {
    let fixture = Fixture::empty("sha1");
    let first = fixture.seed(&[("base.txt", "v1\n"), ("keep.txt", "k1\n")]);
    fixture.write("second.txt", "from second commit\n");
    fixture.git(&["add", "second.txt"]);
    fixture.git(&["commit", "-qm", "second commit"]);
    let second_head = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();

    // keep.txt 已在真实 Index 中暂存（被排除），extra.md 是未跟踪勾选文件，base.txt 是工作区修改
    fixture.write("keep.txt", "k2-staged\n");
    fixture.git(&["add", "keep.txt"]);
    fixture.write("base.txt", "v2-worktree\n");
    fixture.write("extra.md", "amended note\n");

    let snap = fixture.changes();
    let amended_oid = staging::amend_with_scope(
        &fixture.target,
        &snap,
        &second_head,
        CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("base.txt"), PathBuf::from("extra.md")],
            include_staged_only: Vec::new(),
        },
        "feat: amended with checked files",
        staging::CommitOptions::default(),
    )
    .unwrap();

    assert_ne!(amended_oid, second_head);
    assert_eq!(fixture.git(&["rev-parse", "HEAD^"]).trim(), first.trim());
    assert_eq!(fixture.git(&["show", "HEAD:base.txt"]), "v2-worktree\n");
    assert_eq!(fixture.git(&["show", "HEAD:extra.md"]), "amended note\n");
    assert_eq!(fixture.git(&["show", "HEAD:keep.txt"]), "k1\n");
    // keep.txt 仍在真实暂存区
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]).trim(),
        "keep.txt"
    );
    assert_eq!(fixture.git(&["show", ":keep.txt"]), "k2-staged\n");

    // 再次仅修改上次提交说明（空勾选），应保留 keep.txt 的暂存状态不丢
    let snap2 = fixture.changes();
    let reamended_oid = staging::amend_with_scope(
        &fixture.target,
        &snap2,
        &amended_oid,
        CommitScope::CheckedPaths {
            include_full: Vec::new(),
            include_staged_only: Vec::new(),
        },
        "feat: edited message only",
        staging::CommitOptions::default(),
    )
    .unwrap();
    assert_ne!(reamended_oid, amended_oid);
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%s"]).trim(),
        "feat: edited message only"
    );
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]).trim(),
        "keep.txt"
    );
    assert_eq!(fixture.git(&["show", ":keep.txt"]), "k2-staged\n");
}

#[cfg(feature = "desktop")]
mod working_edit {
    use super::*;
    use githalo::staging::WorkingEditSource;
    use std::sync::Arc;

    #[test]
    fn reads_the_index_not_head_and_does_not_mutate_either_side() {
        let f = Fixture::from_bundle();
        let path = "src/main.rs";
        f.write(path, "const VALUE: u32 = 1;\r\n");
        f.git(&["add", "--", path]);
        f.write(path, "const VALUE: u32 = 2;\r\n");
        let index = f.git(&["rev-parse", ":src/main.rs"]);
        let changes = f.changes();
        let staged = Arc::new(lookup(&changes, DiffSide::Staged, path));
        assert!(!staged.can_edit_worktree());
        assert!(WorkingEditSource::prepare(staged).is_err());
        let shown = Arc::new(lookup(&changes, DiffSide::Unstaged, path));
        let edit = WorkingEditSource::prepare(shown.clone()).unwrap();
        assert_eq!(
            edit.texts(),
            ("const VALUE: u32 = 1;\n", "const VALUE: u32 = 2;\n")
        );
        assert_eq!(f.git(&["rev-parse", ":src/main.rs"]), index);
        assert_eq!(f.read(path), b"const VALUE: u32 = 2;\r\n");
        f.write(path, "changed elsewhere\n");
        assert!(WorkingEditSource::prepare(shown).is_err());
    }

    #[test]
    fn untracked_utf8_uses_an_empty_base_and_unsafe_content_stays_read_only() {
        let f = Fixture::from_bundle();
        let path = "测试 [notes].txt";
        f.write(path, "你好\n");
        let edit =
            WorkingEditSource::prepare(Arc::new(lookup(&f.changes(), DiffSide::Unstaged, path)))
                .unwrap();
        assert_eq!(edit.texts(), ("", "你好\n"));
        for contents in [b"\0binary\0".as_slice(), b"\xff\xfe\0\0", b"one\r\ntwo\n"] {
            f.write(path, contents);
            let diff = lookup(&f.changes(), DiffSide::Unstaged, path);
            assert!(WorkingEditSource::prepare(Arc::new(diff)).is_err());
        }
        let tracked = "src/main.rs";
        fs::remove_file(f.target.root.join(tracked)).unwrap();
        let shown = lookup(&f.changes(), DiffSide::Unstaged, tracked);
        assert!(!shown.can_edit_worktree());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_the_same_tree_cannot_edit_its_destination() {
        let f = Fixture::from_bundle();
        std::os::unix::fs::symlink("src/main.rs", f.target.root.join("alias.rs")).unwrap();
        let shown = lookup(&f.changes(), DiffSide::Unstaged, "alias.rs");
        assert!(WorkingEditSource::prepare(Arc::new(shown)).is_err());
    }
}
