use async_channel::{Receiver, TryRecvError};
use githalo::{
    branch_ops::RemoteOperation,
    staging::{CommitOptions, CommitScope, DiffSide},
    workspace::{Action, DailyAction, Incoming, Panel, ReviewKind, Update, Workspace, WorktreeId},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const BUNDLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/git/fixtures/sync.bundle");

fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    let out = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(["-c", "init.templateDir=", "-C"])
        .arg(root)
        .args(args.iter().map(|arg| githalo::platform::git_location(arg)))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .trim_end_matches('\n')
        .to_owned()
}

struct Case {
    _temp: TempDir,
    root: PathBuf,
    remote: PathBuf,
    ws: Workspace,
    events: Receiver<Update>,
}

impl Case {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        git(&root, &["clone", "-q", "--bare", BUNDLE, "upstream.git"]);
        let remote = root.join("upstream.git");
        let (ws, events) = Workspace::new(root.join("workspace.sqlite3"));
        let mut c = Self {
            _temp: temp,
            root,
            remote,
            ws,
            events,
        };
        c.wait(|w| w.ready);
        c
    }
    fn add(&mut self, name: &str) -> (WorktreeId, PathBuf) {
        git(
            &self.root,
            &[
                "clone",
                "-q",
                "--no-local",
                "--branch",
                "base",
                self.remote.to_str().unwrap(),
                name,
            ],
        );
        let path = self.root.join(name);
        for (key, value) in [
            ("user.name", "Workspace Test"),
            ("user.email", "qa@example.invalid"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("core.hooksPath", ".git/hooks"),
        ] {
            git(&path, &["config", "--local", key, value]);
        }
        self.ws.dispatch(Action::AddRepo {
            path: path.clone(),
            group: None,
        });
        self.wait(|w| w.repos.iter().any(|r| r.target.root == path && !r.loading));
        (
            self.ws
                .repos
                .iter()
                .find(|r| r.target.root == path)
                .unwrap()
                .target
                .id,
            path,
        )
    }
    fn wait(&mut self, done: impl Fn(&Workspace) -> bool) {
        let end = Instant::now() + Duration::from_secs(25);
        while !done(&self.ws) {
            assert!(
                Instant::now() < end,
                "wait timed out: selection={:?}, message={:?}, error={:?}, notice={:?}",
                self.ws.selected,
                self.ws.message,
                self.ws.daily.error,
                self.ws.daily.notice
            );
            match self.events.try_recv() {
                Ok(e) => self.ws.apply(e),
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
                Err(TryRecvError::Closed) => panic!("workspace closed"),
            }
        }
    }
    fn action(&mut self, action: DailyAction) {
        self.ws.dispatch(Action::Daily(action));
    }
    fn open_file(&mut self, side: DiffSide, path: &str) {
        let snapshot = self.ws.daily.changes.clone().unwrap();
        self.action(DailyAction::OpenChange {
            snapshot,
            side,
            path: path.into(),
        });
        self.wait(|w| {
            !w.daily.diff_loading
                && w.daily
                    .diff
                    .as_ref()
                    .is_some_and(|d| d.file.path == Path::new(path))
        });
    }
    fn remote_review(&mut self, id: WorktreeId, kind: RemoteOperation) -> u64 {
        let target = self.ws.repo(id).unwrap().target.clone();
        self.action(DailyAction::PrepareRemote {
            target,
            kind,
            branch_ref: None,
        });
        self.wait(|w| !w.daily.preparing);
        self.ws.daily.review.as_ref().expect("remote review").id
    }
}

#[test]
fn a_slow_rejected_hook_does_not_block_switching_or_report_success_in_another_worktree() {
    let mut c = Case::new();
    let (a, path) = c.add("A");
    let (b, _) = c.add("B");
    let head = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("lint.js"), "debugger;\n").unwrap();
    git(&path, &["add", "lint.js"]);
    let hooks = path.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    fs::write(
        &hook,
        "#!/bin/sh\ntouch .git/checking\ni=0\nwhile [ ! -f .git/release-check ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done\necho lint-rejected >&2\nexit 1\n",
    ).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| !w.daily.changes_loading && w.daily.changes.is_some());
    c.action(DailyAction::QuickCommit {
        snapshot: c.ws.daily.changes.clone().unwrap(),
        scope: CommitScope::AllStaged,
        message: "pending lint".into(),
        options: CommitOptions::default(),
    });
    c.wait(|w| path.join(".git/checking").exists() || !w.writing(a));
    assert!(c.ws.writing(a));
    c.ws.dispatch(Action::Select(b));
    c.wait(|w| w.daily.changes.as_ref().is_some_and(|s| s.worktree.id == b));
    assert!(c.ws.writing(a));
    fs::write(path.join(".git/release-check"), "").unwrap();
    c.wait(|w| !w.writing(a));
    assert!(c.ws.last_commit.is_none());
    assert!(c.ws.daily.error.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&path, &["diff", "--cached", "--name-only"]), "lint.js");
    c.ws.dispatch(Action::Select(a));
    assert!(
        c.ws.daily
            .error
            .as_deref()
            .is_some_and(|s| s.contains("lint-rejected"))
    );
}

#[test]
fn chosen_unstaged_hunk_commits_only_to_its_reviewed_worktree() {
    let mut c = Case::new();
    let (a, pa) = c.add("A");
    let (b, pb) = c.add("B");
    let b_head = git(&pb, &["rev-parse", "HEAD"]);
    let baseline = (0..90)
        .map(|n| format!("line-{n:02}\n"))
        .collect::<String>();
    fs::write(pa.join("review.txt"), &baseline).unwrap();
    git(&pa, &["add", "--", "review.txt"]);
    git(&pa, &["commit", "-qm", "temporary review fixture"]);
    let original = git(&pa, &["rev-parse", "HEAD"]);
    let staged = baseline.replace("line-04", "already-staged-04");
    let chosen = staged.replace("line-36", "chosen-36");
    let working = chosen.replace("line-74", "still-working-74");
    fs::write(pa.join("review.txt"), &staged).unwrap();
    fs::write(pa.join("another.txt"), "staged separately\n").unwrap();
    git(&pa, &["add", "--", "review.txt", "another.txt"]);
    fs::write(pa.join("review.txt"), &working).unwrap();

    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    c.open_file(DiffSide::Unstaged, "review.txt");
    let diff = c.ws.daily.diff.clone().unwrap();
    assert_eq!(diff.hunks.len(), 2);
    c.action(DailyAction::ReloadChanges);
    c.wait(|w| !w.daily.changes_loading && !w.daily.diff_loading);
    assert!(Arc::ptr_eq(&diff, c.ws.daily.diff.as_ref().unwrap()));
    let part = diff
        .hunks
        .iter()
        .find(|h| h.text.contains("+chosen-36"))
        .unwrap()
        .id;
    c.action(DailyAction::PrepareCommit {
        snapshot: c.ws.daily.changes.clone().unwrap(),
        diff: Some(diff),
        hunks: vec![part],
        message: "selected hunk\n\nbody".into(),
    });
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    let ReviewKind::Commit { preview, .. } = &review.kind else {
        panic!("expected commit review");
    };
    assert_eq!(preview.files.len(), 1);
    assert!(preview.text.contains("+chosen-36"));
    assert!(
        !preview.text.contains("already-staged-04") && !preview.text.contains("still-working-74")
    );
    let id = review.id;
    c.action(DailyAction::Confirm(id));
    c.action(DailyAction::Confirm(id));
    assert!(c.ws.writing(a));
    c.ws.dispatch(Action::Select(b));
    c.wait(|w| !w.writing(a) && w.daily.changes.as_ref().is_some_and(|s| s.worktree.id == b));
    assert_eq!(c.ws.selected, Some(b));
    assert_eq!(c.ws.daily.notice, None);
    assert_eq!(c.ws.last_commit.as_ref().unwrap().worktree.id, a);
    assert_eq!(git(&pa, &["rev-parse", "HEAD^"]), original);
    assert_eq!(
        git(&pa, &["log", "-1", "--format=%B"]),
        "selected hunk\n\nbody"
    );
    assert_eq!(
        git(&pa, &["show", "HEAD:review.txt"]),
        baseline.replace("line-36", "chosen-36").trim_end()
    );
    assert_eq!(git(&pa, &["show", ":review.txt"]), chosen.trim_end());
    assert_eq!(fs::read_to_string(pa.join("review.txt")).unwrap(), working);
    assert_eq!(
        git(&pa, &["diff", "--cached", "--name-only"]),
        "another.txt\nreview.txt"
    );
    assert_eq!(git(&pb, &["rev-parse", "HEAD"]), b_head);
    assert_eq!(git(&pb, &["status", "--porcelain"]), "");
}

#[test]
fn index_actions_refresh_the_diff_and_reject_the_old_hunk_selection() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    let original = (0..70)
        .map(|i| format!("unchanged {i}\n"))
        .collect::<String>();
    fs::write(path.join("split.txt"), &original).unwrap();
    git(&path, &["add", "--", "split.txt"]);
    git(&path, &["commit", "-qm", "temporary index fixture"]);
    let head = git(&path, &["rev-parse", "HEAD"]);
    let content = original
        .replace("unchanged 12\n", "first edit\n")
        .replace("unchanged 54\n", "second edit\n");
    fs::write(path.join("split.txt"), &content).unwrap();
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    c.open_file(DiffSide::Unstaged, "split.txt");
    let diff = c.ws.daily.diff.clone().unwrap();
    let hunk = diff
        .hunks
        .iter()
        .find(|h| h.text.contains("+first edit"))
        .unwrap()
        .id;
    c.action(DailyAction::UpdateIndex {
        diff: diff.clone(),
        hunks: vec![hunk],
    });
    c.wait(|w| {
        !w.writing(id)
            && !w.daily.changes_loading
            && !w.daily.diff_loading
            && w.daily.diff.as_ref().is_some_and(|d| d.hunks.len() == 1)
    });
    let indexed = git(&path, &["show", ":split.txt"]);
    assert!(indexed.contains("first edit") && !indexed.contains("second edit"));
    c.action(DailyAction::UpdateIndex {
        diff,
        hunks: vec![hunk],
    });
    assert!(!c.ws.writing(id) && c.ws.daily.error.is_some());
    assert_eq!(git(&path, &["show", ":split.txt"]), indexed);
    c.open_file(DiffSide::Staged, "split.txt");
    let staged = c.ws.daily.diff.clone().unwrap();
    c.action(DailyAction::UpdateIndex {
        hunks: vec![staged.hunks[0].id],
        diff: staged,
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["diff", "--cached"]), "");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read_to_string(path.join("split.txt")).unwrap(), content);
}

#[test]
fn switching_worktrees_or_changing_the_index_invalidates_a_commit_review() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    let (b, pb) = c.add("B");
    let head = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("a.txt"), "first\n").unwrap();
    git(&path, &["add", "--", "a.txt"]);
    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);

    let prepare = |c: &mut Case| {
        c.action(DailyAction::PrepareCommit {
            snapshot: c.ws.daily.changes.clone().unwrap(),
            diff: None,
            hunks: vec![],
            message: "old review".into(),
        })
    };
    prepare(&mut c);
    c.wait(|w| !w.daily.preparing);
    let stale = c.ws.daily.review.as_ref().unwrap().id;
    c.ws.dispatch(Action::Select(b));
    c.action(DailyAction::Confirm(stale));
    assert!(!c.ws.writing(id) && !c.ws.writing(b));
    assert_eq!(git(&pb, &["rev-parse", "HEAD"]), head);
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| {
        !w.daily.changes_loading
            && w.daily
                .changes
                .as_ref()
                .is_some_and(|s| s.worktree.id == id)
    });
    prepare(&mut c);
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap().id;
    fs::write(path.join("b.txt"), "staged after preview\n").unwrap();
    git(&path, &["add", "--", "b.txt"]);
    c.action(DailyAction::Confirm(review));
    c.wait(|w| !w.writing(id));
    assert!(c.ws.daily.error.is_some());
    assert!(c.ws.last_commit.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "a.txt\nb.txt"
    );
}

#[test]
fn sidebar_pull_reviews_only_the_selected_worktree_and_requires_confirmation() {
    let mut c = Case::new();
    let (a, path) = c.add("a");
    let (b, other) = c.add("b");
    c.ws.dispatch(Action::Select(a));
    c.wait(|w| w.selected == Some(a) && !w.daily.branches_loading);
    let before = git(&other, &["rev-parse", "HEAD"]);
    let new = git(&c.remote, &["rev-parse", "refs/heads/upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &new, &before]);
    let request = c.ws.sidebar_pull(b).unwrap();
    c.action(DailyAction::PrepareSidebarPull(Box::new(request.clone())));
    assert!(c.ws.daily.review.is_none() && !c.ws.daily.preparing);
    assert!(c.ws.daily.error.is_some());
    c.ws.dispatch(Action::Select(b));
    c.action(DailyAction::PrepareSidebarPull(Box::new(request.clone())));
    c.wait(|w| !w.daily.preparing);
    let ReviewKind::Remote(preview) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(preview.worktree(), request.target());
    assert_eq!(preview.kind(), RemoteOperation::Pull);
    assert!(preview.is_current_branch());
    assert_eq!(git(&other, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        git(&other, &["rev-parse", "refs/remotes/origin/base"]),
        before
    );
    c.action(DailyAction::CancelReview);
    assert!(c.ws.daily.review.is_none());
    c.action(DailyAction::PrepareSidebarPull(Box::new(request)));
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap().id;
    c.action(DailyAction::Confirm(review));
    c.wait(|w| !w.writing(b) && w.repo(b).unwrap().last_fetch.is_some());
    assert_eq!(git(&other, &["rev-parse", "HEAD"]), new);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), before);
}

#[test]
fn sidebar_pull_rejects_changed_branch_or_upstream_and_late_previews() {
    let mut c = Case::new();
    let (a, path) = c.add("a");
    let (b, _) = c.add("b");
    c.ws.dispatch(Action::Select(a));
    c.wait(|w| w.selected == Some(a) && !w.daily.branches_loading);
    let request = c.ws.sidebar_pull(a).unwrap();
    let original = git(&path, &["rev-parse", "HEAD"]);
    git(
        &path,
        &["switch", "-q", "-c", "other", "--track", "origin/base"],
    );
    c.action(DailyAction::PrepareSidebarPull(Box::new(request.clone())));
    c.wait(|w| !w.daily.preparing);
    assert!(c.ws.daily.review.is_none() && c.ws.daily.error.is_some());
    git(&path, &["switch", "-q", "base"]);
    git(
        &path,
        &["config", "branch.base.merge", "refs/heads/upstream"],
    );
    c.action(DailyAction::PrepareSidebarPull(Box::new(request.clone())));
    c.wait(|w| !w.daily.preparing);
    assert!(c.ws.daily.review.is_none() && c.ws.daily.error.is_some());
    git(&path, &["config", "branch.base.merge", "refs/heads/base"]);
    c.action(DailyAction::PrepareSidebarPull(Box::new(request)));
    assert!(c.ws.daily.preparing);
    c.ws.dispatch(Action::Select(b));
    c.wait(|w| w.selected == Some(b) && !w.daily.branches_loading && !w.daily.changes_loading);
    assert!(c.ws.daily.review.is_none() && !c.ws.daily.preparing);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), original);
}

#[test]
fn preview_and_execute_use_separate_pull_and_push_destinations() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    git(&c.root, &["clone", "-q", "--bare", BUNDLE, "fork.git"]);
    let fork = c.root.join("fork.git");
    git(&path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    git(&path, &["config", "branch.base.pushRemote", "fork"]);
    let old = git(&path, &["rev-parse", "HEAD"]);
    let new = git(&c.remote, &["rev-parse", "refs/heads/upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &new, &old]);

    let pull = c.remote_review(id, RemoteOperation::Pull);
    let ReviewKind::Remote(preview) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(preview.remote(), "origin");
    assert_eq!(preview.remote_ref(), "refs/heads/base");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), old);
    c.action(DailyAction::Confirm(pull));
    c.wait(|w| !w.writing(id) && w.repo(id).unwrap().last_fetch.is_some());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), new);
    assert_eq!(git(&fork, &["rev-parse", "refs/heads/base"]), old);

    let push = c.remote_review(id, RemoteOperation::Push);
    let ReviewKind::Remote(preview) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(preview.remote(), "fork");
    assert_eq!(preview.remote_ref(), "refs/heads/base");
    c.action(DailyAction::Confirm(push));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&fork, &["rev-parse", "refs/heads/base"]), new);
    assert_eq!(git(&path, &["status", "--porcelain"]), "");

    c.action(DailyAction::LoadBranches);
    c.wait(|w| !w.daily.branches_loading && w.daily.branches.is_some());
    let snapshot = c.ws.daily.branches.clone().unwrap();
    c.action(DailyAction::CreateBranch {
        snapshot,
        name: "daily/topic".into(),
        checkout: true,
    });
    c.wait(|w| {
        !w.writing(id)
            && w.daily
                .branches
                .as_ref()
                .is_some_and(|s| s.branch_ref() == Some("refs/heads/daily/topic".as_ref()))
    });
    let snapshot = c.ws.daily.branches.clone().unwrap();
    c.action(DailyAction::SwitchBranch {
        snapshot,
        reference: "refs/heads/base".into(),
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["symbolic-ref", "--short", "HEAD"]), "base");
}

#[test]
fn rejected_fast_forward_keeps_head_but_records_the_actual_remote_fetch() {
    let mut c = Case::new();
    let (id, path) = c.add("diverged");
    fs::write(path.join("only-local.txt"), "temporary local change\n").unwrap();
    git(&path, &["add", "--", "only-local.txt"]);
    git(
        &path,
        &["commit", "-qm", "temporary divergent local commit"],
    );
    let local = git(&path, &["rev-parse", "HEAD"]);
    let upstream = git(&c.remote, &["rev-parse", "refs/heads/upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &upstream]);
    assert!(c.ws.repo(id).unwrap().last_fetch.is_none());
    let token = c.remote_review(id, RemoteOperation::Pull);
    c.action(DailyAction::Confirm(token));
    c.wait(|w| {
        let row = w.repo(id).unwrap();
        !w.writing(id)
            && w.daily.error.is_some()
            && row.last_fetch.is_some()
            && row
                .counts
                .is_some_and(|counts| counts.ahead == 1 && counts.behind == 1)
    });
    assert!(c.ws.daily.notice.is_none());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), local);
    assert_eq!(
        git(&path, &["rev-parse", "refs/remotes/origin/base"]),
        upstream
    );
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
}

#[test]
fn checked_commit_prepare_and_quick_commit_respect_merged_inclusion_and_preserve_excluded_index() {
    let mut c = Case::new();
    let (id, path) = c.add("A");
    fs::write(path.join("excluded.txt"), "staged-kept\n").unwrap();
    git(&path, &["add", "--", "excluded.txt"]);
    fs::write(path.join("picked.md"), "# note 1\n").unwrap();
    fs::write(path.join("quick.md"), "# note 2\n").unwrap();

    c.ws.dispatch(Action::ShowPanel(Panel::Commit));
    c.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);

    // 1. PrepareCheckedCommit + Confirm 提交 picked.md，不触碰 excluded.txt 的暂存区
    let snap = c.ws.daily.changes.clone().unwrap();
    c.action(DailyAction::PrepareCheckedCommit {
        snapshot: snap,
        include_full: vec![PathBuf::from("picked.md")],
        include_staged_only: Vec::new(),
        message: "review checked commit".into(),
    });
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    let ReviewKind::Commit { preview, .. } = &review.kind else {
        panic!("expected commit review");
    };
    assert_eq!(preview.files.len(), 1);
    assert_eq!(preview.files[0].path, Path::new("picked.md"));
    let review_id = review.id;
    c.action(DailyAction::Confirm(review_id));
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);

    assert_eq!(git(&path, &["show", "HEAD:picked.md"]), "# note 1");
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "excluded.txt"
    );

    // 2. QuickCommit (CheckedPaths) 直接提交 quick.md，仍然完好保留 excluded.txt
    let snap2 = c.ws.daily.changes.clone().unwrap();
    c.action(DailyAction::QuickCommit {
        snapshot: snap2,
        scope: CommitScope::CheckedPaths {
            include_full: vec![PathBuf::from("quick.md")],
            include_staged_only: Vec::new(),
        },
        message: "quick checked commit".into(),
        options: CommitOptions::default(),
    });
    c.wait(|w| !w.writing(id) && !w.daily.changes_loading);

    assert_eq!(git(&path, &["show", "HEAD:quick.md"]), "# note 2");
    assert_eq!(
        git(&path, &["diff", "--cached", "--name-only"]),
        "excluded.txt"
    );
}

#[test]
fn cached_working_diff_is_display_only_until_revalidated() {
    let mut case = Case::new();
    let (id, path) = case.add("preview");
    let a = "src/main.rs";
    let b = "README.md";
    fs::write(path.join(a), "old working data\n").unwrap();
    fs::write(path.join(b), "other file\n").unwrap();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    case.open_file(DiffSide::Unstaged, a);
    let old = case.ws.daily.diff.clone().unwrap();
    case.open_file(DiffSide::Unstaged, b);
    fs::write(path.join(a), "externally changed\n").unwrap();
    let snapshot = case.ws.daily.changes.clone().unwrap();
    case.action(DailyAction::OpenChange {
        snapshot: snapshot.clone(),
        side: DiffSide::Unstaged,
        path: a.into(),
    });
    assert!(case.ws.daily.diff_loading && case.ws.daily.diff.is_none());
    assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &old));
    case.action(DailyAction::UpdateIndex {
        diff: old,
        hunks: vec![],
    });
    assert!(!case.ws.writing(id));
    case.wait(|w| !w.daily.diff_loading);
    assert!(
        case.ws
            .daily
            .diff
            .as_ref()
            .unwrap()
            .text
            .contains("+externally changed")
    );
    assert!(git(&path, &["diff", "--cached", "--name-only"]).is_empty());
    // Alternate the final path too, so a previous burst's result cannot pass.
    for (count, first, second, expected) in [
        (13, b, a, "+other file"),
        (51, a, b, "+externally changed"),
        (127, b, a, "+other file"),
    ] {
        for i in 0..count {
            case.action(DailyAction::OpenChange {
                snapshot: snapshot.clone(),
                side: DiffSide::Unstaged,
                path: PathBuf::from(if i % 2 == 0 { first } else { second }),
            });
        }
        assert!(case.ws.daily.diff.is_none());
        case.wait(|w| !w.daily.diff_loading);
        let diff = case.ws.daily.diff.as_ref().unwrap_or_else(|| {
            panic!(
                "no preview after {count} selections: {:?}",
                case.ws.daily.error
            )
        });
        assert_eq!(diff.file.path, Path::new(first));
        assert!(diff.text.contains(expected));
    }
    assert!(git(&path, &["diff", "--cached", "--name-only"]).is_empty());
}

#[test]
fn warm_branch_menu_refreshes_after_an_external_ref_change() {
    let mut case = Case::new();
    let (_, path) = case.add("branches");
    case.wait(|w| w.daily.branches.is_some() && !w.daily.branches_loading);
    let snapshot = case.ws.daily.branches.clone().unwrap();
    case.action(DailyAction::LoadBranches);
    assert!(Arc::ptr_eq(
        case.ws.daily.branches.as_ref().unwrap(),
        &snapshot
    ));
    case.wait(|w| !w.daily.branches_loading);
    git(&path, &["branch", "external/new"]);
    case.action(DailyAction::LoadBranches);
    case.wait(|w| !w.daily.branches_loading);
    assert!(
        case.ws
            .daily
            .branches
            .as_ref()
            .unwrap()
            .branches()
            .iter()
            .any(|b| b.name == "external/new")
    );
    fs::write(path.join("tracked-by-focus.txt"), "new").unwrap();
    case.ws.dispatch(Action::RefreshActive);
    case.wait(|w| !w.daily.changes_loading);
    assert!(
        case.ws
            .daily
            .changes
            .as_ref()
            .unwrap()
            .unstaged
            .iter()
            .any(|f| f.path == Path::new("tracked-by-focus.txt"))
    );
}

#[test]
fn repository_totals_include_other_branches_and_confirm_only_the_chosen_one() {
    let mut c = Case::new();
    let (id, path) = c.add("totals");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    let head = git(&path, &["rev-parse", "HEAD"]);
    let tip = git(&c.remote, &["rev-parse", "upstream"]);
    for name in ["develop", "release/2.4", "remote-only"] {
        git(
            &c.remote,
            &["update-ref", &format!("refs/heads/{name}"), &tip],
        );
        if name != "remote-only" {
            git(&path, &["branch", "--no-track", name, "HEAD"]);
            git(
                &path,
                &["config", &format!("branch.{name}.remote"), "origin"],
            );
            git(
                &path,
                &[
                    "config",
                    &format!("branch.{name}.merge"),
                    &format!("refs/heads/{name}"),
                ],
            );
        }
    }
    c.ws.dispatch(Action::FetchAllRepositories);
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .branch_summary
            .as_ref()
            .is_some_and(|s| s.totals.behind == 2)
    });
    let row = c.ws.repo(id).unwrap();
    assert_eq!(row.counts.unwrap().behind, 0);
    assert_eq!(row.repository_counts().unwrap().behind, 2);
    let summary = row.branch_summary.clone().unwrap();
    assert_eq!(summary.branches.len(), 3);
    assert_eq!(summary.totals.ahead, 0);
    assert!(!summary.incomplete);
    assert_eq!(git(&path, &["rev-parse", "origin/remote-only"]), tip);
    let &[first, second] = summary.candidates(RemoteOperation::Pull) else {
        panic!()
    };
    let preview = |index| DailyAction::PrepareBranchSync {
        summary: summary.clone(),
        index,
        kind: RemoteOperation::Pull,
    };
    c.action(preview(first));
    c.action(DailyAction::CancelReview);
    c.action(preview(second));
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    let ReviewKind::Remote(p) = &review.kind else {
        panic!()
    };
    assert!(!p.is_current_branch());
    assert_eq!(p.branch_ref(), "refs/heads/release/2.4");
    assert_eq!(git(&path, &["rev-parse", "release/2.4"]), head);
    c.action(DailyAction::Confirm(review.id));
    c.wait(|w| {
        !w.writing(id)
            && w.repo(id)
                .unwrap()
                .repository_counts()
                .is_some_and(|s| s.behind == 1)
    });
    assert_eq!(git(&path, &["rev-parse", "release/2.4"]), tip);
    assert_eq!(git(&path, &["rev-parse", "develop"]), head);
    assert_eq!(git(&path, &["symbolic-ref", "HEAD"]), "refs/heads/base");
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert!(!c.ws.summary_is_current(&summary));
    c.action(preview(first));
    assert!(c.ws.daily.review.is_none() && !c.ws.daily.preparing);
}

#[test]
fn repository_totals_use_the_push_remote_and_reject_stale_tracking_refs() {
    let mut c = Case::new();
    let (id, path) = c.add("triangular");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    git(
        &path,
        &["remote", "add", "fork", c.remote.to_str().unwrap()],
    );
    git(&path, &["config", "branch.base.pushRemote", "fork"]);
    git(&path, &["config", "push.default", "simple"]);
    git(&path, &["update-ref", "refs/remotes/fork/base", "HEAD~1"]);
    c.ws.dispatch(Action::Reload);
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .repository_counts()
            .is_some_and(|s| s.ahead == 1)
    });
    let row = c.ws.repo(id).unwrap();
    let summary = row.branch_summary.clone().unwrap();
    let &[index] = summary.candidates(RemoteOperation::Push) else {
        panic!()
    };
    let entry = &summary.branches[index];
    assert_eq!(entry.pull.as_ref().unwrap().label, "origin/base");
    assert_eq!(entry.push.as_ref().unwrap().label, "fork/base");
    let range = entry.review_range(RemoteOperation::Push).unwrap();
    c.action(DailyAction::ReadSyncCommits {
        summary: summary.clone(),
        index,
        kind: RemoteOperation::Push,
    });
    c.wait(|w| subjects(w.daily.incoming_range(&range)).is_some());
    let Some(Incoming::Ready(page)) = c.ws.daily.incoming_range(&range) else {
        panic!()
    };
    assert_eq!(page.latest.len(), 1);
    assert_eq!(page.latest[0].oid, git(&path, &["rev-parse", "HEAD"]));
    assert!(c.ws.daily.review.is_none());
    c.action(DailyAction::CancelReview);
    assert_eq!(summary.totals.behind, 0);
    let preview = || DailyAction::PrepareBranchSync {
        summary: summary.clone(),
        index,
        kind: RemoteOperation::Push,
    };
    c.action(preview());
    c.wait(|w| !w.daily.preparing);
    let ReviewKind::Remote(p) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(p.remote(), "fork");
    assert!(entry.matches(p));
    c.action(DailyAction::CancelReview);
    git(&path, &["update-ref", "refs/remotes/fork/base", "HEAD"]);
    c.action(preview());
    c.wait(|w| !w.daily.preparing);
    assert!(c.ws.daily.error.is_some() && c.ws.daily.review.is_none());
}

#[test]
fn repository_totals_keep_occupied_branches_visible_and_omit_gone_targets() {
    let mut c = Case::new();
    let (id, path) = c.add("work");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    git(&path, &["branch", "--no-track", "upstream", "base"]);
    git(
        &path,
        &["branch", "--set-upstream-to=origin/upstream", "upstream"],
    );
    git(&path, &["worktree", "add", "-q", "../other", "upstream"]);
    git(&path, &["branch", "--no-track", "gone", "base"]);
    git(&path, &["config", "branch.gone.remote", "origin"]);
    git(
        &path,
        &["config", "branch.gone.merge", "refs/heads/deleted"],
    );
    git(&path, &["switch", "-q", "--detach"]);
    c.ws.dispatch(Action::RefreshGroup(None));
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .branch_summary
            .as_ref()
            .is_some_and(|s| s.totals.behind == 1 && s.current().is_none())
    });
    let summary = c.ws.repo(id).unwrap().branch_summary.clone().unwrap();
    let &[index] = summary.candidates(RemoteOperation::Pull) else {
        panic!()
    };
    assert!(summary.incomplete);
    assert!(summary.branches[index].occupied);
    assert_eq!(summary.branches[index].name, "upstream");
    assert!(
        summary
            .branches
            .iter()
            .find(|b| b.name == "gone")
            .unwrap()
            .pull
            .is_none()
    );
    c.action(DailyAction::PrepareBranchSync {
        summary,
        index,
        kind: RemoteOperation::Pull,
    });
    assert!(c.ws.daily.error.is_some() && c.ws.daily.review.is_none() && !c.ws.daily.preparing);
    assert_eq!(
        git(&path, &["rev-parse", "upstream"]),
        git(&path, &["rev-parse", "base"])
    );
}

#[test]
fn switching_remote_previews_revokes_confirmation_and_only_publishes_the_last_selection() {
    let mut c = Case::new();
    let (id, path) = c.add("quick-select");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    git(&path, &["branch", "--track", "upstream", "origin/upstream"]);
    git(&path, &["branch", "--no-track", "untracked", "base"]);
    let original = git(&path, &["rev-parse", "HEAD"]);
    let target = c.ws.repo(id).unwrap().target.clone();
    let select = |branch: &str| DailyAction::PrepareRemote {
        target: target.clone(),
        kind: RemoteOperation::Pull,
        branch_ref: Some(format!("refs/heads/{branch}").into()),
    };
    let first = c.remote_review(id, RemoteOperation::Pull);
    c.action(select("upstream"));
    assert!(c.ws.daily.preparing && c.ws.daily.review.is_none());
    c.action(DailyAction::Confirm(first));
    assert!(!c.ws.writing(id));
    c.action(select("untracked"));
    c.action(select("upstream"));
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    assert_ne!(review.id, first);
    let ReviewKind::Remote(preview) = &review.kind else {
        panic!()
    };
    assert_eq!(preview.branch_ref(), "refs/heads/upstream");
    assert!(c.ws.daily.error.is_none());
    c.action(select("untracked"));
    c.wait(|w| !w.daily.preparing);
    assert!(c.ws.daily.review.is_none() && c.ws.daily.error.is_some());
    let last = c.remote_review(id, RemoteOperation::Pull);
    c.action(DailyAction::Confirm(first));
    assert!(c.ws.daily.error.is_none() && !c.ws.writing(id));
    assert_eq!(c.ws.daily.review.as_ref().unwrap().id, last);
    c.action(select("upstream"));
    c.action(DailyAction::CancelReview);
    c.action(DailyAction::LoadBranches);
    c.wait(|w| !w.daily.branches_loading);
    assert!(c.ws.daily.review.is_none() && !c.ws.daily.preparing);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), original);
}
fn prepare_direct(c: &mut Case, id: WorktreeId, kind: RemoteOperation) -> u64 {
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| {
        w.selected == Some(id)
            && w.repo(id).is_some_and(|r| {
                !r.loading
                    && !r.summary_pending()
                    && r.branch_summary
                        .as_ref()
                        .is_some_and(|s| w.can_review_summary(s))
            })
    });
    let summary = c.ws.repo(id).unwrap().branch_summary.clone().unwrap();
    c.action(DailyAction::PrepareDirect {
        summary,
        branch_ref: None,
        kind,
    });
    let request = c.ws.daily.direct_request().expect("direct request");
    c.wait(|w| !w.daily.preparing);
    if kind == RemoteOperation::Pull {
        assert!(
            incoming(&c.ws).is_none(),
            "a direct pull must not read a display list"
        );
    }
    request
}

#[test]
fn direct_pull_uses_the_verified_upstream_and_rechecks_cleanliness() {
    let mut c = Case::new();
    let (id, path) = c.add("direct");
    let old = git(&path, &["rev-parse", "HEAD"]);
    let tip = git(&c.remote, &["rev-parse", "upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &tip, &old]);
    let request = prepare_direct(&mut c, id, RemoteOperation::Pull);
    assert_eq!(c.ws.daily.review.as_ref().unwrap().id, request);
    fs::write(path.join("new.txt"), "local").unwrap();
    c.action(DailyAction::Confirm(request));
    c.wait(|w| !w.writing(id));
    assert!(c.ws.daily.error.is_some());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), old);
    assert_eq!(fs::read_to_string(path.join("new.txt")).unwrap(), "local");
    fs::remove_file(path.join("new.txt")).unwrap();
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .branch_summary
            .as_ref()
            .is_some_and(|s| s.current().unwrap().counts.behind == 1)
    });
    let request = prepare_direct(&mut c, id, RemoteOperation::Pull);
    c.action(DailyAction::Confirm(request));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn direct_pull_stops_for_changes_divergence_and_superseded_requests() {
    let mut c = Case::new();
    let (id, path) = c.add("dirty");
    let (other, _) = c.add("other");
    let head = git(&path, &["rev-parse", "HEAD"]);
    fs::write(path.join("local.txt"), "local").unwrap();
    prepare_direct(&mut c, id, RemoteOperation::Pull);
    assert!(c.ws.daily.error.is_some() && c.ws.daily.review.is_none());
    fs::remove_file(path.join("local.txt")).unwrap();
    let stale = prepare_direct(&mut c, id, RemoteOperation::Pull);
    assert!(c.ws.daily.review.is_some());
    c.ws.dispatch(Action::Select(other));
    c.action(DailyAction::Confirm(stale));
    assert!(!c.ws.writing(id) && !c.ws.writing(other));
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    git(&path, &["merge", "--ff-only", "origin/local"]);
    git(
        &path,
        &["branch", "--set-upstream-to=origin/upstream", "base"],
    );
    c.ws.dispatch(Action::Select(id));
    c.ws.dispatch(Action::RefreshActive);
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .branch_summary
            .as_ref()
            .is_some_and(|s| s.current().unwrap().counts.behind > 0)
    });
    prepare_direct(&mut c, id, RemoteOperation::Pull);
    assert!(c.ws.daily.error.is_some() && c.ws.daily.review.is_none());
}

#[test]
fn direct_push_never_accepts_force_options_or_a_different_push_url() {
    use githalo::branch_ops::{PullStrategy, PushOptions};
    let mut c = Case::new();
    let (id, path) = c.add("push");
    let base = git(&c.remote, &["rev-parse", "base"]);
    let tip = git(&c.remote, &["rev-parse", "local"]);
    git(&path, &["merge", "--ff-only", "origin/local"]);
    c.ws.dispatch(Action::Select(id));
    c.ws.dispatch(Action::RefreshActive);
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .branch_summary
            .as_ref()
            .is_some_and(|s| s.current().unwrap().counts.ahead > 0)
    });
    let request = prepare_direct(&mut c, id, RemoteOperation::Push);
    assert_eq!(c.ws.daily.review.as_ref().unwrap().id, request);
    c.action(DailyAction::ConfirmRemote {
        id: request,
        pull: PullStrategy::FastForwardOnly,
        push: PushOptions {
            force_with_lease: true,
            up_to_oid: None,
        },
    });
    assert!(!c.ws.writing(id) && c.ws.daily.error.is_some());
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
    git(
        &path,
        &["remote", "set-url", "--push", "origin", "../unrelated.git"],
    );
    prepare_direct(&mut c, id, RemoteOperation::Push);
    assert!(c.ws.daily.review.is_none() && c.ws.daily.error.is_some());
    git(&path, &["config", "--unset-all", "remote.origin.pushurl"]);
    let request = prepare_direct(&mut c, id, RemoteOperation::Push);
    c.action(DailyAction::Confirm(request));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), tip);
}

#[test]
fn direct_update_only_moves_the_requested_unoccupied_branch() {
    let mut c = Case::new();
    let (id, path) = c.add("branch");
    let old = git(&path, &["rev-parse", "HEAD"]);
    let tip = git(&path, &["rev-parse", "origin/upstream"]);
    git(&path, &["branch", "--no-track", "other", "HEAD"]);
    git(
        &path,
        &["branch", "--set-upstream-to=origin/upstream", "other"],
    );
    c.ws.dispatch(Action::Select(id));
    c.ws.dispatch(Action::RefreshActive);
    c.wait(|w| {
        w.repo(id)
            .unwrap()
            .branch_summary
            .as_ref()
            .is_some_and(|s| {
                s.for_action(Some("refs/heads/other".as_ref()))
                    .is_some_and(|b| b.counts.behind > 0)
            })
    });
    let summary = c.ws.repo(id).unwrap().branch_summary.clone().unwrap();
    c.action(DailyAction::PrepareDirect {
        summary,
        branch_ref: Some("refs/heads/other".into()),
        kind: RemoteOperation::Pull,
    });
    c.wait(|w| !w.daily.preparing);
    let id_review = c.ws.daily.review.as_ref().unwrap().id;
    c.action(DailyAction::Confirm(id_review));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["rev-parse", "refs/heads/other"]), tip);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), old);
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
}

fn incoming(w: &Workspace) -> Option<Incoming<'_>> {
    match &w.daily.review.as_ref()?.kind {
        ReviewKind::Remote(preview) => w.daily.incoming(preview),
        ReviewKind::Commit { .. } => None,
    }
}

fn subjects(state: Option<Incoming<'_>>) -> Option<Vec<String>> {
    match state {
        Some(Incoming::Ready(commits)) => {
            Some(commits.latest.iter().map(|c| c.subject.clone()).collect())
        }
        _ => None,
    }
}

#[test]
fn an_occupied_branch_lists_its_incoming_commits_without_authorizing_a_pull() {
    let mut c = Case::new();
    let (id, path) = c.add("occupied-list");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    git(&path, &["branch", "--no-track", "upstream", "base"]);
    git(
        &path,
        &["branch", "--set-upstream-to=origin/upstream", "upstream"],
    );
    git(&path, &["worktree", "add", "-q", "../occupier", "upstream"]);
    c.ws.dispatch(Action::RefreshGroup(None));
    c.wait(|w| {
        let row = w.repo(id).unwrap();
        // The previous summary can already be one commit behind before the worktree exists.
        !row.loading
            && !row.summary_pending()
            && row
                .branch_summary
                .as_ref()
                .is_some_and(|s| s.totals.behind == 1 && w.can_review_summary(s))
    });
    let summary = c.ws.repo(id).unwrap().branch_summary.clone().unwrap();
    let &[index] = summary.candidates(RemoteOperation::Pull) else {
        panic!()
    };
    assert!(summary.branches[index].occupied);
    let range = summary.branches[index].incoming_range().unwrap();
    assert!(c.ws.daily.incoming_range(&range).is_none());
    let read = || DailyAction::ReadSyncCommits {
        kind: RemoteOperation::Pull,
        summary: summary.clone(),
        index,
    };
    c.action(read());
    assert!(matches!(
        c.ws.daily.incoming_range(&range),
        Some(Incoming::Loading)
    ));
    // Closing the review stops the read, although there is no preview to cancel.
    assert!(c.ws.daily.has_review());
    c.action(DailyAction::CancelReview);
    assert!(c.ws.daily.incoming_range(&range).is_none() && !c.ws.daily.has_review());
    git(&path, &["config", "log.date", "invalid"]);
    c.action(read());
    c.wait(|w| matches!(w.daily.incoming_range(&range), Some(Incoming::Failed(_))));
    git(&path, &["config", "--unset", "log.date"]);
    c.action(DailyAction::RetrySyncCommits);
    c.wait(|w| subjects(w.daily.incoming_range(&range)).is_some());
    assert_eq!(
        subjects(c.ws.daily.incoming_range(&range)).unwrap(),
        [git(&path, &["log", "-1", "--format=%s", "origin/upstream"])]
    );
    assert!(c.ws.daily.review.is_none() && c.ws.daily.error.is_none() && !c.ws.daily.preparing);
}

#[test]
fn a_kept_incoming_list_is_read_again_after_a_shallow_clone_is_deepened() {
    let mut c = Case::new();
    let (id, path) = c.add("deepened");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    for subject in ["one", "two", "three"] {
        git(&path, &["commit", "-q", "--allow-empty", "-m", subject]);
    }
    git(&path, &["update-ref", "refs/remotes/origin/base", "HEAD"]);
    git(&path, &["reset", "-q", "--hard", "HEAD~3"]);
    let shallow = path.join(".git/shallow");
    let tip = git(&path, &["rev-parse", "origin/base"]);
    fs::write(&shallow, format!("{tip}\n")).unwrap();
    c.remote_review(id, RemoteOperation::Pull);
    c.wait(|w| subjects(incoming(w)).is_some());
    assert_eq!(subjects(incoming(&c.ws)).unwrap(), ["three"]);
    c.action(DailyAction::CancelReview);

    // Neither tip moves.
    fs::remove_file(&shallow).unwrap();
    c.remote_review(id, RemoteOperation::Pull);
    assert!(subjects(incoming(&c.ws)).is_some());
    c.wait(|w| subjects(incoming(w)).is_some_and(|list| list.len() == 3));
    assert_eq!(subjects(incoming(&c.ws)).unwrap(), ["three", "two", "one"]);
}

#[test]
fn incoming_commits_follow_the_selected_branch_and_reuse_finished_reads() {
    let mut c = Case::new();
    let (id, path) = c.add("incoming");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    for upstream in ["upstream", "local"] {
        let name = format!("from-{upstream}");
        git(&path, &["branch", "--no-track", &name, "base"]);
        git(
            &path,
            &["config", &format!("branch.{name}.remote"), "origin"],
        );
        git(
            &path,
            &[
                "config",
                &format!("branch.{name}.merge"),
                &format!("refs/heads/{upstream}"),
            ],
        );
    }
    let target = c.ws.repo(id).unwrap().target.clone();
    let select = |branch: &str| DailyAction::PrepareRemote {
        target: target.clone(),
        kind: RemoteOperation::Pull,
        branch_ref: Some(format!("refs/heads/from-{branch}").into()),
    };
    let listed = |w: &Workspace| match incoming(w) {
        Some(Incoming::Ready(commits)) => {
            Some(commits.latest.iter().map(|c| c.oid.clone()).collect())
        }
        _ => None,
    };
    let range = |tip: &str| -> Vec<String> {
        git(&path, &["rev-list", &format!("base..origin/{tip}")])
            .lines()
            .map(str::to_owned)
            .collect()
    };
    // Select another branch while the first list is being read.
    c.action(select("upstream"));
    c.wait(|w| !w.daily.preparing);
    assert!(incoming(&c.ws).is_some(), "{:?}", c.ws.daily.error);
    c.action(select("local"));
    assert!(incoming(&c.ws).is_none());
    c.wait(|w| listed(w).is_some());
    let local: Vec<String> = listed(&c.ws).unwrap();
    assert!(!local.is_empty());
    assert_eq!(local, range("local"));

    c.action(select("upstream"));
    assert!(incoming(&c.ws).is_none());
    c.wait(|w| listed(w).is_some());
    assert_eq!(listed(&c.ws).unwrap(), range("upstream"));
    // Returning to a branch shows its list together with the new preview.
    c.action(select("local"));
    c.wait(|w| !w.daily.preparing);
    assert_eq!(listed(&c.ws).unwrap(), local);
}

#[test]
fn a_failed_incoming_list_does_not_block_the_confirmed_pull() {
    let mut c = Case::new();
    let (id, path) = c.add("failed-list");
    c.ws.dispatch(Action::Select(id));
    c.wait(|w| w.selected == Some(id) && !w.daily.branches_loading);
    let old = git(&path, &["rev-parse", "HEAD"]);
    let tip = git(&c.remote, &["rev-parse", "upstream"]);
    git(&c.remote, &["update-ref", "refs/heads/base", &tip, &old]);
    git(&path, &["fetch", "-q", "origin"]);
    c.remote_review(id, RemoteOperation::Pull);
    c.wait(|w| subjects(incoming(w)).is_some());
    c.action(DailyAction::CancelReview);
    // Only `git log` reads this setting. The earlier list must not stay up.
    git(&path, &["config", "log.date", "invalid"]);
    let review = c.remote_review(id, RemoteOperation::Pull);
    c.wait(|w| matches!(incoming(w), Some(Incoming::Failed(_))));
    assert!(c.ws.daily.error.is_none());
    c.action(DailyAction::Confirm(review));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn returning_to_commit_keeps_the_last_preview_until_fresh_validation() {
    let mut case = Case::new();
    let (id, root) = case.add("returning");
    let file = "src/main.rs";
    fs::write(root.join(file), "first visible text\n").unwrap();
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| w.daily.changes.is_some() && !w.daily.changes_loading);
    case.open_file(DiffSide::Unstaged, file);
    let shown = case.ws.daily.diff.clone().unwrap();
    fs::write(root.join(file), "saved by another app\n").unwrap();

    case.ws.dispatch(Action::ShowPanel(Panel::Repositories));
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    case.wait(|w| w.daily.diff_loading);
    let first_request = case.ws.daily.preview_request();
    assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &shown));

    // Leave before the just-started validation has been applied. The old
    // request may already have completed on a worker.
    case.ws.dispatch(Action::ShowPanel(Panel::Repositories));
    assert!(!case.ws.daily.diff_loading);
    assert!(case.ws.daily.diff.is_none());
    case.ws.dispatch(Action::ShowPanel(Panel::Commit));
    assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &shown));
    assert!(case.ws.daily.diff.is_none());
    case.wait(|w| w.daily.diff_loading);
    assert_ne!(case.ws.daily.preview_request(), first_request);
    assert!(Arc::ptr_eq(case.ws.daily.display_diff().unwrap(), &shown));
    case.action(DailyAction::UpdateIndex {
        diff: shown,
        hunks: vec![],
    });
    assert!(!case.ws.writing(id));
    case.wait(|w| !w.daily.diff_loading);
    let current = case.ws.daily.diff.as_ref().unwrap();
    assert_eq!(current.file.path, Path::new(file));
    assert!(current.text.contains("+saved by another app"));
    assert!(git(&root, &["diff", "--cached", "--name-only"]).is_empty());
}

#[test]
fn push_selection_bursts_revoke_old_permissions_and_never_change_upstream() {
    let mut c = Case::new();
    let (id, root) = c.add("pick-push");
    let target = c.ws.repo(id).unwrap().target.clone();
    let old = git(&c.remote, &["rev-parse", "base"]);
    git(&c.root, &["clone", "--bare", BUNDLE, "other.git"]);
    let other = c.root.join("other.git");
    git(&root, &["remote", "add", "backup", other.to_str().unwrap()]);
    git(&root, &["merge", "--ff-only", "origin/local"]);
    let tip = git(&root, &["rev-parse", "HEAD"]);
    let first = c.remote_review(id, RemoteOperation::Push);
    let select = |name: &str| DailyAction::PreparePush {
        target: target.clone(),
        branch_ref: None,
        remote: Some(name.into()),
        up_to_oid: None,
    };
    for i in 0..30 {
        c.action(select(if i % 2 == 0 { "origin" } else { "backup" }));
        assert!(c.ws.daily.review.is_none());
    }
    c.action(DailyAction::Confirm(first));
    assert!(!c.ws.writing(id));
    c.wait(|w| !w.daily.preparing);
    let preview = c.ws.daily.review.as_ref().unwrap();
    assert!(matches!(&preview.kind,ReviewKind::Remote(p) if p.remote()=="backup"));
    let last = preview.id;
    c.action(select("gone"));
    c.wait(|w| !w.daily.preparing);
    assert!(c.ws.daily.error.is_some() && c.ws.daily.review.is_none());
    assert_eq!(c.ws.daily.push_targets.as_ref().unwrap().entries.len(), 2);
    c.action(DailyAction::Confirm(last));
    assert!(!c.ws.writing(id));
    c.action(select("backup"));
    c.wait(|w| !w.daily.preparing);
    c.action(DailyAction::Confirm(c.ws.daily.review.as_ref().unwrap().id));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&other, &["rev-parse", "base"]), tip);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), old);
    assert_eq!(git(&root, &["config", "branch.base.remote"]), "origin");
}

#[test]
fn direct_push_cannot_skip_a_new_remote_or_reuse_an_old_confirmation() {
    let mut c = Case::new();
    let (id, root) = c.add("direct-selection");
    let old = git(&c.remote, &["rev-parse", "base"]);
    git(&root, &["merge", "--ff-only", "origin/local"]);
    c.ws.dispatch(Action::RefreshActive);
    c.wait(|w| {
        w.repo(id)
            .and_then(|r| r.branch_summary.as_ref())
            .and_then(|s| s.current())
            .is_some_and(|e| e.counts.ahead > 0)
    });
    let single = prepare_direct(&mut c, id, RemoteOperation::Push);
    git(&root, &["remote", "add", "new-target", "../alternate.git"]);
    c.action(DailyAction::Confirm(single));
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), old);
    let multi = prepare_direct(&mut c, id, RemoteOperation::Push);
    c.action(DailyAction::Confirm(multi));
    assert!(!c.ws.writing(id));
    let review = prepare_direct(&mut c, id, RemoteOperation::Push);
    assert!(!c.ws.review_direct_push(multi));
    assert!(c.ws.review_direct_push(review));
    assert_eq!(c.ws.daily.review.as_ref().unwrap().id, review);
    c.action(DailyAction::CancelReview);
    assert!(c.ws.daily.push_targets.is_none());
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), old);
}

#[test]
fn selected_push_limit_applies_to_both_the_review_and_the_actual_updates() {
    use githalo::branch_ops::{PullStrategy, PushOptions};
    let mut c = Case::new();
    let (id, root) = c.add("limit-push");
    let target = c.ws.repo(id).unwrap().target.clone();
    git(&c.root, &["clone", "-q", "--bare", BUNDLE, "backup.git"]);
    let backup = c.root.join("backup.git");
    git(
        &root,
        &["remote", "add", "backup", backup.to_str().unwrap()],
    );
    git(&root, &["fetch", "backup"]);
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["commit", "--allow-empty", "-m", "limit here"]);
    let limit = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["commit", "--allow-empty", "-m", "never send"]);
    c.action(DailyAction::PreparePush {
        target,
        branch_ref: None,
        remote: Some("backup".into()),
        up_to_oid: Some(limit.clone()),
    });
    c.wait(|w| !w.daily.preparing);
    let review = c.ws.daily.review.as_ref().unwrap();
    let ReviewKind::Remote(p) = &review.kind else {
        panic!()
    };
    assert_eq!(
        p.outgoing().unwrap(),
        &[(limit.clone(), "limit here".to_owned())]
    );
    c.action(DailyAction::ConfirmRemote {
        id: review.id,
        pull: PullStrategy::FastForwardOnly,
        push: PushOptions {
            force_with_lease: false,
            up_to_oid: Some(limit.clone()),
        },
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&backup, &["rev-parse", "base"]), limit);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
}

fn two_addresses(c: &mut Case) -> (WorktreeId, PathBuf, PathBuf, String, String) {
    let (id, root) = c.add("multi-address");
    let second = c.root.join("second.git");
    git(&c.root, &["clone", "-q", "--bare", BUNDLE, "second.git"]);
    let base = git(&root, &["rev-parse", "HEAD"]);
    git(&root, &["merge", "--ff-only", "origin/local"]);
    let tip = git(&root, &["rev-parse", "HEAD"]);
    for destination in [&c.remote, &second] {
        git(
            &root,
            &[
                "config",
                "--add",
                "remote.origin.pushurl",
                destination.to_str().unwrap(),
            ],
        );
    }
    (id, root, second, base, tip)
}

#[test]
fn multi_address_selection_is_explicit_and_does_not_fan_out_or_advance_shared_tracking() {
    use githalo::branch_ops::{AddressStatus, PullStrategy, PushOptions};
    let mut c = Case::new();
    let (id, root, second, base, tip) = two_addresses(&mut c);
    let config = git(&root, &["config", "--local", "--list"]);
    let target = c.ws.repo(id).unwrap().target.clone();
    let preview = c.remote_review(id, RemoteOperation::Push);
    let ReviewKind::Remote(p) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(p.push_addresses().len(), 2);
    assert!(!p.can_lease() && p.outgoing().is_none());
    for indices in [vec![], vec![2], vec![0, 0], vec![1, 0]] {
        c.action(DailyAction::ConfirmAddresses {
            id: preview,
            indices,
        });
        assert!(!c.ws.writing(id));
    }
    c.action(DailyAction::ConfirmRemote {
        id: preview,
        pull: PullStrategy::FastForwardOnly,
        push: PushOptions {
            force_with_lease: true,
            up_to_oid: None,
        },
    });
    assert!(!c.ws.writing(id));
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![1],
    });
    assert!(c.ws.writing(id));
    c.wait(|w| !w.writing(id));
    let report = c.ws.address_report(&target).unwrap();
    assert_eq!(report.rows.len(), 1);
    assert_eq!(report.rows[0].index, 1);
    assert_eq!(report.rows[0].status, AddressStatus::Pushed);
    assert_eq!(git(&second, &["rev-parse", "base"]), tip);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
    assert_eq!(git(&root, &["rev-parse", "origin/base"]), base);
    assert_eq!(git(&root, &["config", "--local", "--list"]), config);
}

#[test]
fn multi_address_all_reports_each_result_and_retries_only_the_failed_address() {
    use githalo::branch_ops::AddressStatus;
    let mut c = Case::new();
    let (id, root, second, base, tip) = two_addresses(&mut c);
    let target = c.ws.repo(id).unwrap().target.clone();
    let advanced = git(&second, &["rev-parse", "upstream"]);
    git(&second, &["update-ref", "refs/heads/base", &advanced]);
    let preview = c.remote_review(id, RemoteOperation::Push);
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![0, 1],
    });
    c.wait(|w| !w.writing(id));
    let receipt = c.ws.address_report(&target).unwrap().clone();
    assert_eq!(receipt.rows[0].status, AddressStatus::Pushed);
    assert_eq!(receipt.rows[1].status, AddressStatus::Rejected);
    assert_eq!(receipt.retry_indices(), [1]);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), tip);
    assert_eq!(git(&second, &["rev-parse", "base"]), advanced);
    git(&second, &["update-ref", "refs/heads/base", &base]);
    git(&c.remote, &["update-ref", "refs/heads/base", &base]);
    let fresh = c.remote_review(id, RemoteOperation::Push);
    let ReviewKind::Remote(p) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert!(receipt.matches(p));
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![0],
    });
    assert!(!c.ws.writing(id));
    c.action(DailyAction::ConfirmAddresses {
        id: fresh,
        indices: receipt.retry_indices(),
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
    assert_eq!(git(&second, &["rev-parse", "base"]), tip);
    assert_eq!(git(&root, &["config", "branch.base.remote"]), "origin");
}

#[test]
fn multi_address_fast_path_never_submits_and_reordering_invalidates_the_whole_review() {
    use githalo::branch_ops::AddressStatus;
    let mut c = Case::new();
    let (id, root, second, base, _) = two_addresses(&mut c);
    let target = c.ws.repo(id).unwrap().target.clone();
    let preview = prepare_direct(&mut c, id, RemoteOperation::Push);
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![1],
    });
    assert!(!c.ws.writing(id));
    assert!(c.ws.review_direct_push(preview));
    git(&root, &["config", "--unset-all", "remote.origin.pushurl"]);
    for destination in [&second, &c.remote] {
        git(
            &root,
            &[
                "config",
                "--add",
                "remote.origin.pushurl",
                destination.to_str().unwrap(),
            ],
        );
    }
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![0, 1],
    });
    c.wait(|w| !w.writing(id));
    let receipt = c.ws.address_report(&target).unwrap().clone();
    assert!(
        receipt
            .rows
            .iter()
            .all(|r| r.status == AddressStatus::Stopped)
    );
    assert_eq!(git(&second, &["rev-parse", "base"]), base);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
    c.remote_review(id, RemoteOperation::Push);
    let ReviewKind::Remote(p) = &c.ws.daily.review.as_ref().unwrap().kind else {
        panic!()
    };
    assert!(!receipt.matches(p));
}

#[test]
fn multi_address_all_survives_a_failed_first_address_and_preserves_a_limited_tip() {
    use githalo::branch_ops::AddressStatus;
    let mut c = Case::new();
    let (id, root, second, base, tip) = two_addresses(&mut c);
    let target = c.ws.repo(id).unwrap().target.clone();
    git(&root, &["commit", "--allow-empty", "-m", "keep this local"]);
    git(&root, &["config", "--unset-all", "remote.origin.pushurl"]);
    for url in ["../absent.git", "../second.git"] {
        git(&root, &["config", "--add", "remote.origin.pushurl", url]);
    }
    c.action(DailyAction::PreparePush {
        target: target.clone(),
        branch_ref: None,
        remote: Some("origin".into()),
        up_to_oid: Some(tip.clone()),
    });
    c.wait(|w| !w.daily.preparing);
    let preview = c.ws.daily.review.as_ref().unwrap().id;
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![0, 1],
    });
    c.wait(|w| !w.writing(id));
    let report = c.ws.address_report(&target).unwrap();
    assert_eq!(report.rows[0].status, AddressStatus::Failed);
    assert_eq!(report.rows[1].status, AddressStatus::Pushed);
    assert_eq!(git(&second, &["rev-parse", "base"]), tip);
    assert_ne!(git(&root, &["rev-parse", "HEAD"]), tip);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
}

#[test]
fn multi_address_both_receive_the_reviewed_tip_with_url_rewriting() {
    use githalo::branch_ops::AddressStatus;
    let mut c = Case::new();
    let (id, root, second, _, tip) = two_addresses(&mut c);
    let target = c.ws.repo(id).unwrap().target.clone();
    git(&root, &["config", "--unset-all", "remote.origin.pushurl"]);
    git(&root, &["config", "url.../.insteadOf", "local-test:"]);
    for url in ["local-test:upstream.git", "local-test:second.git"] {
        git(&root, &["config", "--add", "remote.origin.pushurl", url]);
    }
    let preview = c.remote_review(id, RemoteOperation::Push);
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![0, 1],
    });
    c.wait(|w| !w.writing(id));
    let result = c.ws.address_report(&target).unwrap();
    assert_eq!(result.rows.len(), 2);
    assert!(
        result
            .rows
            .iter()
            .all(|r| r.status == AddressStatus::Pushed)
    );
    assert!(result.retry_indices().is_empty());
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), tip);
    assert_eq!(git(&second, &["rev-parse", "base"]), tip);
}

#[cfg(unix)]
#[test]
fn multi_address_stops_before_the_next_write_if_a_hook_changes_the_plan() {
    use githalo::branch_ops::AddressStatus;
    use std::os::unix::fs::PermissionsExt;
    let mut c = Case::new();
    let (id, root, second, base, tip) = two_addresses(&mut c);
    let target = c.ws.repo(id).unwrap().target.clone();
    let hook = root.join(".git/hooks/pre-push");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        b"#!/bin/sh\ncat >/dev/null\ngit config --add remote.origin.pushurl ../third.git\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let preview = c.remote_review(id, RemoteOperation::Push);
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![0, 1],
    });
    c.wait(|w| !w.writing(id));
    let report = c.ws.address_report(&target).unwrap();
    assert_eq!(report.rows[0].status, AddressStatus::Pushed);
    assert_eq!(report.rows[1].status, AddressStatus::Stopped);
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), tip);
    assert_eq!(git(&second, &["rev-parse", "base"]), base);
}

#[test]
fn multi_address_falls_back_to_all_urls_when_there_are_no_pushurls() {
    let mut c = Case::new();
    let (id, root, second, base, tip) = two_addresses(&mut c);
    git(&root, &["config", "--unset-all", "remote.origin.pushurl"]);
    git(
        &root,
        &[
            "config",
            "--add",
            "remote.origin.url",
            second.to_str().unwrap(),
        ],
    );
    let preview = c.remote_review(id, RemoteOperation::Push);
    c.action(DailyAction::ConfirmAddresses {
        id: preview,
        indices: vec![1],
    });
    c.wait(|w| !w.writing(id));
    assert_eq!(git(&c.remote, &["rev-parse", "base"]), base);
    assert_eq!(git(&second, &["rev-parse", "base"]), tip);
}
