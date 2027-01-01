use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, TryRecvError};
use githalo::i18n::{AutoFetchInterval, AutoFetchScope};
use githalo::registry::Registry;
use githalo::workspace::{
    Action, AutoFetchConfig, GroupId, GroupView, NestedAdoptMode, Panel, Update, Workspace,
    WorktreeId,
};
use githalo::worktree::SyncCounts;
use tempfile::tempdir;

const BUNDLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/git/fixtures/sync.bundle");
const BASE: &str = "e6283f19a602c1e6053d789c8b42f4b2a4cbeb45";
const LOCAL: &str = "2723c89e3dff59c2ac85d1de129abd5cbbc15f21";
const UPSTREAM: &str = "f79784940c06decd657c97c15fc2a9c07f385087";
const MAIN_FILE: &str = "src/main.rs";
const WAIT: Duration = Duration::from_secs(15);

struct Harness {
    workspace: Workspace,
    updates: Receiver<Update>,
}

impl Harness {
    fn open(database: &Path) -> Self {
        let (workspace, updates) = Workspace::new(database.to_owned());
        let mut harness = Self { workspace, updates };
        harness.wait("load the registry", |workspace| workspace.ready);
        assert_eq!(harness.workspace.message, None);
        harness
    }

    fn wait(&mut self, operation: &str, done: impl Fn(&Workspace) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(&self.workspace) {
            let update = self.receive(operation, deadline);
            self.workspace.apply(update);
        }
    }

    fn receive(&self, operation: &str, deadline: Instant) -> Update {
        loop {
            assert!(
                Instant::now() < deadline,
                "Timed out waiting to {operation}. Selected: {:?}; message: {:?}; groups: {:?}; rows: {:?}; history/changes/diff/tree loading: {:?}",
                self.workspace.selected,
                self.workspace.message,
                self.workspace.groups,
                self.workspace.repos,
                (
                    self.workspace.history_loading,
                    self.workspace.changes_loading,
                    self.workspace.diff_loading,
                    self.workspace.tree_loading
                ),
            );
            match self.updates.try_recv() {
                Ok(update) => return update,
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(2)),
                Err(TryRecvError::Closed) => {
                    panic!("Workspace workers closed while waiting to {operation}")
                }
            }
        }
    }

    fn create_group(&mut self, name: &str) -> GroupId {
        self.workspace
            .dispatch(Action::CreateGroup(name.to_owned()));
        self.wait("create a group", |workspace| {
            workspace.groups.iter().any(|group| group.name == name)
        });
        self.workspace
            .groups
            .iter()
            .find(|group| group.name == name)
            .unwrap()
            .id
            .unwrap()
    }

    fn add_repo(&mut self, root: &Path, group: Option<GroupId>) -> WorktreeId {
        self.workspace.dispatch(Action::AddRepo {
            path: root.to_owned(),
            group,
        });
        self.wait("add a worktree and read its sync status", |workspace| {
            workspace
                .repos
                .iter()
                .any(|row| row.target.root == root && !row.loading)
        });
        self.workspace
            .repos
            .iter()
            .find(|row| row.target.root == root)
            .unwrap()
            .target
            .id
    }

    fn group(&self, id: Option<GroupId>) -> &GroupView {
        self.workspace
            .groups
            .iter()
            .find(|group| group.id == id)
            .unwrap()
    }

    fn open_main_diff(&mut self, id: WorktreeId, oid: &str) {
        assert_eq!(self.workspace.selected, Some(id));
        self.workspace
            .dispatch(Action::SelectCommit(oid.to_owned()));
        self.wait("read the selected commit's files", |workspace| {
            workspace.selected_commit.as_deref() == Some(oid)
                && !workspace.changes_loading
                && workspace
                    .changes
                    .iter()
                    .any(|change| change.path == Path::new(MAIN_FILE))
        });
        self.workspace
            .dispatch(Action::SelectFile(MAIN_FILE.into()));
        self.wait("read the selected file's diff", |workspace| {
            !workspace.diff_loading && workspace.diff.is_some()
        });
        assert_eq!(
            self.workspace.selected_file.as_deref(),
            Some(Path::new(MAIN_FILE))
        );
    }
}

fn isolate_git_environment(command: &mut Command) -> &mut Command {
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("SSH_ASKPASS")
}

fn git_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    isolate_git_environment(&mut command)
        .args([
            "-c",
            "init.templateDir=",
            "-c",
            "protocol.file.allow=always",
            "-C",
        ])
        .arg(root);
    command
}

fn successful_git(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn git(root: &Path, args: &[&str]) -> String {
    successful_git(
        git_command(root).args(args.iter().map(|arg| githalo::platform::git_location(arg))),
    )
}

fn bare_remote(directory: &Path) -> PathBuf {
    let remote = directory.join("remote.git");
    successful_git(
        git_command(directory)
            .args(["clone", "--quiet", "--bare", BUNDLE])
            .arg(githalo::platform::git_path(&remote)),
    );
    remote
}

fn clone_worktree(directory: &Path, source: &Path, name: &str, branch: &str) -> PathBuf {
    let root = directory.join(name);
    successful_git(
        git_command(directory)
            .args([
                "clone",
                "--quiet",
                "--no-local",
                "--no-tags",
                "--single-branch",
                "--branch",
                branch,
            ])
            .arg(githalo::platform::git_path(source))
            .arg(githalo::platform::git_path(&root)),
    );
    root.canonicalize().unwrap()
}

fn settled(workspace: &Workspace) -> bool {
    !workspace.history_loading
        && !workspace.changes_loading
        && !workspace.commit_refs_loading
        && !workspace.diff_loading
        && !workspace.tree_loading
        && !workspace.daily.changes_loading
        && !workspace.daily.branches_loading
        && !workspace.daily.diff_loading
        && !workspace.stashes.loading
        && !workspace.stashes.files_loading
        && !workspace.shelves.loading
        && !workspace.cherry_pick.loading
        && !workspace.repo_ops.loading
        && workspace
            .repos
            .iter()
            .all(|row| !row.loading && !row.fetching)
}

fn has_tree_entry(workspace: &Workspace, path: &str) -> bool {
    workspace
        .tree
        .iter()
        .any(|entry| entry.path == Path::new(path))
}

fn behind(count: u64) -> Option<SyncCounts> {
    Some(SyncCounts {
        ahead: 0,
        behind: count,
    })
}

#[test]
fn project_file_recreate_replaces_stale_tab_and_saves_against_new_version() {
    use githalo::project_files::ProjectFileContent;
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "recreate", "base");
    let path = PathBuf::from("old.txt");
    fs::write(repo.join(&path), "ORIGINAL").unwrap();
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("initial history", settled);
    h.workspace
        .dispatch(Action::PreviewProjectFile(path.clone()));
    h.wait("load previous file", |w| {
        w.open_project_files[0].version.is_some()
    });
    let old = h.workspace.open_project_files[0].version;
    h.workspace
        .dispatch(Action::OpenProjectFile("README.md".into()));
    fs::rename(repo.join(&path), root.join("backup.txt")).unwrap();
    h.workspace
        .dispatch(Action::CreateProjectFile(path.clone()));
    h.wait("read new file", |w| {
        w.active_project_file.as_ref() == Some(&path) && !w.open_project_files[0].loading
    });
    assert_eq!(h.workspace.open_project_files.len(), 2);
    let open = &h.workspace.open_project_files[0];
    assert!(!open.preview && open.version.is_some() && open.version != old);
    assert!(
        matches!(&open.content, Some(ProjectFileContent::Text { content, .. }) if content.is_empty())
    );
    h.workspace.dispatch(Action::SaveProjectFile {
        path: path.clone(),
        content: "new".into(),
    });
    h.wait("save new file", |w| w.open_project_files[0].from_save);
    assert_eq!(fs::read(repo.join(path)).unwrap(), b"new");
    assert_eq!(fs::read(root.join("backup.txt")).unwrap(), b"ORIGINAL");
}

#[test]
fn project_file_directory_rename_keeps_tabs_and_retargets_pending_reads() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "move", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("initial history", settled);
    h.workspace
        .dispatch(Action::OpenProjectFile(MAIN_FILE.into()));
    h.wait("initial text", |w| {
        w.open_project_files[0].version.is_some()
    });
    let expected = h.workspace.open_project_files[0].version;
    fs::write(repo.join("src/other.txt"), "pending").unwrap();
    h.workspace
        .dispatch(Action::PreviewProjectFile("src/other.txt".into()));
    h.workspace.dispatch(Action::RenameProjectEntry {
        from: "src".into(),
        to: "nested".into(),
    });
    h.wait("rename directory and finish reads", |w| {
        w.active_project_file.as_deref() == Some(Path::new("nested/other.txt"))
            && w.open_project_files
                .iter()
                .all(|f| !f.loading && f.version.is_some())
    });
    assert_eq!(
        h.workspace.open_project_files[0].path,
        Path::new("nested/main.rs")
    );
    assert_eq!(h.workspace.open_project_files[0].version, expected);
    assert!(h.workspace.open_project_files[1].preview);
    h.workspace
        .dispatch(Action::CloseProjectFile("nested/other.txt".into()));
    assert_eq!(
        h.workspace.active_project_file.as_deref(),
        Some(Path::new("nested/main.rs"))
    );
    h.workspace.dispatch(Action::SaveProjectFile {
        path: "nested/main.rs".into(),
        content: "moved".into(),
    });
    h.wait("save renamed file", |w| w.open_project_files[0].from_save);
    assert!(!repo.join(MAIN_FILE).exists());
    assert_eq!(fs::read(repo.join("nested/main.rs")).unwrap(), b"moved");
}

#[cfg(feature = "desktop")]
#[test]
fn project_file_rename_reclassifies_spreadsheet_and_clears_stale_text_version() {
    use githalo::project_files::ProjectFileContent;
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "type", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("initial history", settled);
    h.workspace
        .dispatch(Action::OpenProjectFile(MAIN_FILE.into()));
    h.wait("load original", |w| {
        w.open_project_files[0].version.is_some()
    });
    let mut from = PathBuf::from(MAIN_FILE);
    for (name, kind) in [
        ("a.xlsx", ProjectFileContent::Spreadsheet),
        ("b.png", ProjectFileContent::Image),
        ("c.xlsx", ProjectFileContent::Spreadsheet),
    ] {
        let to = PathBuf::from(name);
        h.workspace.dispatch(Action::RenameProjectEntry {
            from,
            to: to.clone(),
        });
        h.wait("rename", |w| w.active_project_file.as_ref() == Some(&to));
        let open = &h.workspace.open_project_files[0];
        assert_eq!(open.content.as_ref(), Some(&kind));
        assert!(open.version.is_none() && open.prepared.is_none() && !open.loading);
        from = to;
    }
    h.workspace.dispatch(Action::RenameProjectEntry {
        from,
        to: MAIN_FILE.into(),
    });
    h.wait("back to text", |w| {
        w.active_project_file.as_deref() == Some(Path::new(MAIN_FILE))
            && w.open_project_files[0].version.is_some()
    });
    assert!(matches!(
        h.workspace.open_project_files[0].content,
        Some(ProjectFileContent::Text { .. })
    ));
}

#[test]
fn startup_only_opens_saved_tabs_and_respects_an_explicitly_empty_session() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let database = root.join("workspace.sqlite3");
    let first = clone_worktree(&root, Path::new(BUNDLE), "first", "local");
    let second = clone_worktree(&root, Path::new(BUNDLE), "second", "upstream");
    let mut registry = Registry::open(&database).unwrap();
    let first_id = registry.register(&first, None).unwrap();
    let second_id = registry.register(&second, None).unwrap();
    drop(registry);

    let missing = WorktreeId::new(999).unwrap();
    let reopen = |tabs| {
        let (mut workspace, updates) = Workspace::new(database.clone());
        workspace.prefer_initial_tabs(tabs);
        let mut harness = Harness { workspace, updates };
        harness.wait("read the saved catalog", |w| w.catalog_version > 0);
        harness
    };
    for (index, tabs) in [vec![], vec![missing]].into_iter().enumerate() {
        let mut harness = reopen(tabs);
        assert!(harness.workspace.selected.is_none());
        assert!(!harness.workspace.history_loading);
        harness.create_group(&format!("refresh {index}"));
        assert!(harness.workspace.selected.is_none());
        assert!(harness.workspace.commits.is_empty());
        harness.workspace.dispatch(Action::Select(second_id));
        assert_eq!(harness.workspace.selected, Some(second_id));
    }

    let mut harness = reopen(vec![missing, second_id, first_id]);
    assert_eq!(harness.workspace.selected, Some(second_id));
    harness.wait("load the restored worktree", settled);
    assert_eq!(harness.workspace.selected_commit.as_deref(), Some(UPSTREAM));
}

#[test]
fn selections_and_project_files_follow_the_worktree_and_groups_reopen() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let database = root.join("workspace.sqlite3");
    let first = clone_worktree(&root, Path::new(BUNDLE), "商城 [local]", "local");
    let second = clone_worktree(&root, Path::new(BUNDLE), "商城 [upstream]", "upstream");
    fs::write(first.join("src/first-only.txt"), "first working copy").unwrap();
    fs::write(second.join("src/second-only.txt"), "second working copy").unwrap();

    let mut harness = Harness::open(&database);
    assert!(harness.workspace.repos.is_empty());
    let store = harness.create_group("商城");
    let shared = harness.create_group("公共组件");
    let first_id = harness.add_repo(&first, Some(store));
    harness.wait("load the first worktree's details", settled);
    let second_id = harness.add_repo(&second, None);
    assert_ne!(first_id, second_id);
    assert_eq!(harness.workspace.selected, Some(first_id));
    assert!(harness.workspace.repo(second_id).unwrap().counts.is_some());
    harness.wait(
        "read the newly registered worktree without opening its details",
        settled,
    );

    harness.workspace.dispatch(Action::AddRepo {
        path: first.join("src"),
        group: Some(shared),
    });
    harness.wait("register the same worktree in another group", |workspace| {
        workspace.selected == Some(first_id)
            && workspace
                .groups
                .iter()
                .any(|group| group.id == Some(shared) && group.members == [first_id])
    });
    harness.wait("load the reselected worktree's details", settled);
    assert_eq!(harness.workspace.repos.len(), 2);
    assert_eq!(harness.group(Some(store)).members, [first_id]);
    assert_eq!(harness.group(None).members, [second_id]);

    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::ProjectFiles));
    harness.wait("list the first worktree's project directory", |workspace| {
        has_tree_entry(workspace, "src")
    });
    harness.workspace.dispatch(Action::ToggleDir("src".into()));
    harness.wait("read the first worktree's src directory", |workspace| {
        has_tree_entry(workspace, "src/first-only.txt")
    });
    assert!(!has_tree_entry(&harness.workspace, "src/second-only.txt"));
    harness.open_main_diff(first_id, LOCAL);
    assert!(
        harness
            .workspace
            .diff
            .as_deref()
            .unwrap()
            .contains("+use screencapturekit::")
    );

    // The toolbar and repository list both send Select to the same workspace.
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Repositories));
    harness.workspace.dispatch(Action::Select(first_id));
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::ProjectFiles));
    assert_eq!(harness.workspace.selected, Some(first_id));
    assert_eq!(harness.workspace.selected_commit.as_deref(), Some(LOCAL));
    assert!(harness.workspace.diff.is_some());
    harness.workspace.dispatch(Action::CloseDiff);
    assert!(harness.workspace.diff.is_none());
    assert!(harness.workspace.selected_file.is_none());
    assert_eq!(harness.workspace.selected_commit.as_deref(), Some(LOCAL));

    harness.workspace.dispatch(Action::ToggleGroup(Some(store)));
    harness.workspace.dispatch(Action::ToggleGroup(None));
    harness.workspace.dispatch(Action::RenameGroup {
        id: store,
        name: "商城服务".into(),
    });
    // Reopening Project Files also reloads the expanded src directory. Its
    // update can arrive after the registry's rename acknowledgement.
    harness.wait(
        "finish the directory reload and persist the rename",
        |workspace| {
            settled(workspace)
                && has_tree_entry(workspace, "src/first-only.txt")
                && workspace
                    .groups
                    .iter()
                    .any(|group| group.name == "商城服务")
        },
    );
    assert!(!harness.group(Some(store)).expanded);
    assert!(!harness.group(None).expanded);

    // Request an uncached option to ensure the test observes a real pending read.
    harness.workspace.dispatch(Action::SetDiffFullContext(true));
    // Switch before applying the pending patch. Repository status and nested-scan
    // updates can arrive independently of the patch completion.
    harness
        .workspace
        .dispatch(Action::SelectFile(MAIN_FILE.into()));
    assert!(harness.workspace.diff_loading);
    harness.workspace.dispatch(Action::Select(second_id));
    assert_eq!(harness.workspace.selected, Some(second_id));
    assert!(harness.workspace.diff.is_none());
    assert!(harness.workspace.selected_file.is_none());
    harness.wait(
        "switch project files and history to the second worktree",
        |workspace| {
            settled(workspace)
                && has_tree_entry(workspace, "src")
                && workspace
                    .commits
                    .iter()
                    .any(|commit| commit.oid == UPSTREAM)
        },
    );
    assert!(harness.workspace.diff.is_none());
    assert!(harness.workspace.selected_file.is_none());
    harness.workspace.dispatch(Action::ToggleDir("src".into()));
    harness.wait("read the second worktree's src directory", |workspace| {
        has_tree_entry(workspace, "src/second-only.txt")
    });
    assert!(!has_tree_entry(&harness.workspace, "src/first-only.txt"));
    harness.open_main_diff(second_id, UPSTREAM);
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::Repositories));
    fs::write(
        second.join("src/added-while-browsing.txt"),
        "new working file",
    )
    .unwrap();
    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::ProjectFiles));
    harness.wait(
        "reopen project files and see the new disk entry",
        |workspace| has_tree_entry(workspace, "src/added-while-browsing.txt"),
    );
    assert_eq!(harness.workspace.selected_commit.as_deref(), Some(UPSTREAM));
    let second_diff = harness.workspace.diff.as_deref().unwrap();
    assert!(second_diff.contains("+extern crate ffmpeg_next;"));
    assert!(!second_diff.contains("+use screencapturekit::"));
    drop(harness);

    let mut reopened = Harness::open(&database);
    reopened.wait("read local counts after reopening", settled);
    assert_eq!(reopened.workspace.repos.len(), 2);
    assert_eq!(
        reopened.workspace.repo(first_id).unwrap().target.root,
        first
    );
    assert_eq!(
        reopened.workspace.repo(second_id).unwrap().target.root,
        second
    );
    assert_eq!(reopened.workspace.repo(first_id).unwrap().counts, behind(0));
    assert_eq!(
        reopened.workspace.repo(second_id).unwrap().counts,
        behind(0)
    );
    assert_eq!(reopened.group(Some(store)).name, "商城服务");
    assert_eq!(reopened.group(Some(store)).members, [first_id]);
    assert_eq!(reopened.group(Some(shared)).members, [first_id]);
    assert_eq!(reopened.group(None).members, [second_id]);
    assert!(!reopened.group(Some(store)).expanded);
    assert!(reopened.group(Some(shared)).expanded);
    assert!(!reopened.group(None).expanded);
}

#[test]
fn warm_history_navigation_is_immediate_and_scoped_to_the_worktree() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "one", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "two", "upstream");
    let db = root.join("workspace.sqlite3");
    let mut registry = Registry::open(&db).unwrap();
    let first = registry.register(&a, None).unwrap();
    let second = registry.register(&b, None).unwrap();
    drop(registry);
    let mut h = Harness::open(&db);
    h.wait("load first page and neighbors", |w| {
        settled(w) && !w.history_prefetch_pending()
    });
    let first_page = h.workspace.commits.clone();
    let tip_files = h.workspace.changes.clone();
    assert_eq!(first_page[0].oid, LOCAL);
    let next = first_page[1].oid.clone();
    assert!(!first_page[1].parents.is_empty());
    h.workspace.dispatch(Action::SelectCommit(next.clone()));
    assert!(
        !h.workspace.changes_loading,
        "neighbor should have been prefetched"
    );
    assert_eq!(
        *h.workspace.changes,
        githalo::history::changed_files(&a, &next).unwrap()
    );
    let next_files = h.workspace.changes.clone();
    h.workspace.dispatch(Action::SelectCommit(LOCAL.into()));
    assert!(std::sync::Arc::ptr_eq(&h.workspace.changes, &tip_files));
    let tag = h.workspace.browse_request();
    h.workspace.dispatch(Action::SelectCommit(LOCAL.into()));
    assert_eq!(h.workspace.browse_request(), tag);
    h.workspace.dispatch(Action::SelectCommit(next.clone()));
    h.workspace.dispatch(Action::Select(second));
    assert!(h.workspace.commits.is_empty() && h.workspace.changes.is_empty());
    h.wait("load second page", settled);
    assert_eq!(h.workspace.commits[0].oid, UPSTREAM);
    assert!(!std::sync::Arc::ptr_eq(&h.workspace.changes, &tip_files));
    h.workspace.dispatch(Action::Select(first));
    assert!(
        h.workspace.history_loading,
        "cached page must be revalidated"
    );
    assert!(std::sync::Arc::ptr_eq(&h.workspace.commits, &first_page));
    assert!(std::sync::Arc::ptr_eq(&h.workspace.changes, &next_files));
    assert_eq!(h.workspace.selected_commit.as_ref(), Some(&next));
    assert!(!h.workspace.changes_loading);
    h.wait("refresh the cached page", settled);
    assert_eq!(h.workspace.selected_commit.as_ref(), Some(&next));
    // A branch change while away must supersede the cached tip.
    git(&b, &["switch", "--detach", BASE]);
    h.workspace.dispatch(Action::Select(second));
    assert_eq!(h.workspace.commits[0].oid, UPSTREAM);
    h.wait("replace stale tip", settled);
    assert_eq!(h.workspace.commits[0].oid, BASE);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    assert_eq!(
        *h.workspace.changes,
        githalo::history::changed_files(&b, BASE).unwrap()
    );
}

#[test]
fn file_history_location_uses_the_revision_path_and_verifies_the_live_index() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "paths", "base");
    let current = Path::new("src/macos/macos.rs");
    let rows = githalo::history::file_revisions_at(&repo, "HEAD", current).unwrap();
    assert_eq!(rows[0].path, current);
    assert_eq!(rows[1].path, current);
    let old = rows.last().unwrap();
    assert_eq!(old.path, Path::new("src/macos.rs"));
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("load log", settled);
    let before = git(&repo, &["rev-parse", "HEAD"]);
    h.workspace.locate_commit(&old.commit.oid);
    h.wait("resolve pre-rename commit", settled);
    let index = h
        .workspace
        .changes
        .iter()
        .position(|c| c.path == old.path)
        .unwrap();
    h.workspace.select_indexed_file(index, current);
    assert!(h.workspace.selected_file.is_none());
    h.workspace.select_indexed_file(index, &old.path);
    h.wait("preview the pre-rename file", settled);
    assert_eq!(h.workspace.selected_file.as_ref(), Some(&old.path));
    assert!(
        h.workspace
            .diff
            .as_deref()
            .unwrap()
            .contains("src/macos.rs")
    );
    h.workspace.locate_commit(&old.commit.oid);
    assert!(h.workspace.selected_file.is_none());
    assert_eq!(h.workspace.selected_commit.as_ref(), Some(&old.commit.oid));
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), before);
}

#[test]
fn locate_commit_reuses_loaded_history_and_resolves_an_out_of_scope_oid() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "locate", "local");
    git(
        &repo,
        &[
            "fetch",
            "--no-tags",
            "origin",
            "refs/heads/upstream:refs/remotes/origin/other",
        ],
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("load history", settled);
    let page = h.workspace.commits.clone();
    assert!(h.workspace.commit_position(UPSTREAM).is_none());
    h.workspace.locate_commit(BASE);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    assert!(!h.workspace.history_loading);
    assert!(std::sync::Arc::ptr_eq(&page, &h.workspace.commits));
    h.wait("read selected commit", settled);
    let files = h.workspace.changes.clone();
    h.workspace.locate_commit(BASE);
    assert!(std::sync::Arc::ptr_eq(&files, &h.workspace.changes));
    h.workspace.locate_commit(UPSTREAM);
    assert_eq!(h.workspace.locating_commit(), Some(UPSTREAM));
    assert_eq!(h.workspace.branch_filter.as_deref(), Some("HEAD"));
    assert!(std::sync::Arc::ptr_eq(&page, &h.workspace.commits));
    assert!(std::sync::Arc::ptr_eq(&files, &h.workspace.changes));
    h.wait("locate commit outside current branch", settled);
    assert!(h.workspace.locating_commit().is_none());
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(UPSTREAM));
    assert_eq!(h.workspace.commits[0].oid, UPSTREAM);
    assert_eq!(h.workspace.branch_filter.as_deref(), Some(UPSTREAM));
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        *h.workspace.changes,
        githalo::history::changed_files(&repo, UPSTREAM).unwrap()
    );
}

#[test]
fn locate_commit_failure_preserves_the_previous_page_and_retry_works() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "missing", "local");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("load history", settled);
    let page = h.workspace.commits.clone();
    let changes = h.workspace.changes.clone();
    h.workspace.locate_commit(&"f".repeat(40));
    h.wait("reject missing revision", settled);
    assert!(h.workspace.message.is_some());
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
    assert_eq!(h.workspace.branch_filter.as_deref(), Some("HEAD"));
    assert!(std::sync::Arc::ptr_eq(&page, &h.workspace.commits));
    assert!(std::sync::Arc::ptr_eq(&changes, &h.workspace.changes));
    h.workspace.locate_commit(BASE);
    h.wait("retry in existing history", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    assert!(h.workspace.message.is_none());
}

#[test]
fn pending_history_reads_cannot_replace_a_later_cached_selection() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "changes", "local");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&a, None);
    h.wait("load history", settled);
    let files = h.workspace.changes.clone();
    let last = h.workspace.commits.last().unwrap().oid.clone();
    h.workspace.dispatch(Action::SelectCommit(last));
    assert!(h.workspace.changes_loading);
    assert!(h.workspace.changes.is_empty());
    h.workspace.dispatch(Action::SelectFile(MAIN_FILE.into()));
    assert!(h.workspace.selected_file.is_none());
    h.workspace.dispatch(Action::SelectCommit(LOCAL.into()));
    assert!(std::sync::Arc::ptr_eq(&files, &h.workspace.changes));
    h.workspace
        .dispatch(Action::SetBranchFilter(Some("does-not-exist".into())));
    h.wait("empty history invalidates details", settled);
    assert!(h.workspace.commits.is_empty());
    assert!(h.workspace.selected_commit.is_none() && h.workspace.changes.is_empty());
    h.workspace
        .dispatch(Action::SetBranchFilter(Some("HEAD".into())));
    h.wait("restore the original branch", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
    assert!(std::sync::Arc::ptr_eq(&files, &h.workspace.changes));
}

#[test]
fn fetch_all_checks_unique_registrations_across_hidden_groups_and_nested_worktrees() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let database = root.join("workspace.sqlite3");
    let remote = bare_remote(&root);
    let parent = clone_worktree(&root, &remote, "parent", "base");
    let child = clone_worktree(&parent, &remote, "child", "base");
    let hidden = clone_worktree(&root, &remote, "hidden", "base");
    let loose = clone_worktree(&root, &remote, "ungrouped", "base");
    let detached = clone_worktree(&root, &remote, "detached", "base");
    let local = clone_worktree(&root, &remote, "local", "base");
    git(&detached, &["switch", "--quiet", "--detach", BASE]);
    git(&local, &["branch", "--unset-upstream"]);
    let mut db = Registry::open(&database).unwrap();
    let first = db.create_group("A").unwrap();
    let second = db.create_group("B").unwrap();
    let parent_id = db.register(&parent, Some(first)).unwrap();
    db.add_member(parent_id, second).unwrap();
    let child_id = db.attach_nested_repos(parent_id, &[child]).unwrap()[0];
    db.set_nested_expanded(parent_id, false).unwrap();
    let hidden_id = db.register(&hidden, Some(second)).unwrap();
    let loose_id = db.register(&loose, None).unwrap();
    db.register(&local, None).unwrap();
    db.register(&detached, None).unwrap();
    db.set_group_expanded(Some(second), false).unwrap();
    db.set_group_expanded(None, false).unwrap();
    drop(db);

    let mut h = Harness::open(&database);
    h.wait("read the registered worktrees", |ws| {
        settled(ws) && ws.repos.len() == 6 && ws.repos.iter().all(|r| r.has_status())
    });
    h.workspace.dispatch(Action::Select(parent_id));
    h.wait("select parent", settled);
    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);
    let selected = h.workspace.selected_commit.clone();
    let ids = [parent_id, child_id, hidden_id, loose_id];
    assert!(h.workspace.can_fetch_all_repositories());
    h.workspace.dispatch(Action::FetchAllRepositories);
    let progress = h.workspace.batch_fetch_progress().unwrap();
    assert_eq!(
        (progress.completed, progress.total, progress.skipped),
        (0, 6, 0)
    );
    assert!(ids.iter().all(|&id| h.workspace.repo(id).unwrap().fetching));
    assert!(!h.workspace.can_fetch_all_repositories());
    h.workspace.dispatch(Action::FetchAllRepositories);
    h.workspace.dispatch(Action::RefreshGroup(Some(second)));
    assert_eq!(h.workspace.batch_fetch_progress(), Some(progress));
    h.wait("complete all upstream checks", |ws| {
        settled(ws)
            && ws.can_fetch_all_repositories()
            && ids
                .iter()
                .all(|&id| ws.repo(id).unwrap().counts == behind(1))
    });
    assert_eq!(h.workspace.selected, Some(parent_id));
    assert_eq!(h.workspace.selected_commit, selected);
    assert!(h.workspace.daily.recheck_tags_after_fetch);
    assert!(!h.group(Some(second)).expanded);
    assert!(!h.group(None).expanded);
    assert!(!h.workspace.nested[&parent_id].expanded);
    assert_eq!(git(&parent, &["rev-parse", "HEAD"]).trim(), BASE);
    assert_eq!(git(&loose, &["rev-parse", "HEAD"]).trim(), BASE);
}

#[test]
fn fetch_all_rejects_overlap_and_includes_worktrees_without_upstream() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    assert!(!h.workspace.can_fetch_all_repositories());
    h.workspace.dispatch(Action::FetchAllRepositories);
    assert!(h.workspace.batch_fetch_progress().is_none());
    let remote = bare_remote(&root);
    let local = clone_worktree(&root, &remote, "local", "base");
    git(&local, &["branch", "--unset-upstream"]);
    let local_id = h.add_repo(&local, None);
    h.wait("local only", settled);
    assert!(h.workspace.sidebar_pull(local_id).is_none());
    h.workspace.dispatch(Action::FetchAllRepositories);
    assert_eq!(h.workspace.batch_fetch_progress().unwrap().total, 1);
    h.wait("fetch despite missing upstream", |w| {
        settled(w) && w.can_fetch_all_repositories()
    });

    let group = h.create_group("active group");
    let a = h.add_repo(&clone_worktree(&root, &remote, "a", "base"), Some(group));
    let b = h.add_repo(&clone_worktree(&root, &remote, "b", "base"), None);
    h.wait("wait for both", settled);
    h.workspace.dispatch(Action::RefreshGroup(Some(group)));
    let original = h.workspace.batch_fetch_progress().unwrap();
    assert_eq!(original.total, 1);
    assert!(h.workspace.sidebar_pull(a).is_none());
    assert!(!h.workspace.can_fetch_all_repositories());
    h.workspace.dispatch(Action::FetchAllRepositories);
    assert_eq!(h.workspace.batch_fetch_progress(), Some(original));
    h.workspace.dispatch(Action::CancelBatchFetch);
    h.workspace.dispatch(Action::FetchAllRepositories);
    assert!(!h.workspace.repo(b).unwrap().fetching);
    assert!(h.workspace.batch_fetch_progress().unwrap().cancelling);
    h.wait("finish cancelling", |ws| {
        ws.can_fetch_all_repositories() && settled(ws)
    });
    h.workspace.dispatch(Action::FetchAllRepositories);
    assert_eq!(h.workspace.batch_fetch_progress().unwrap().total, 3);
    h.workspace.dispatch(Action::CancelBatchFetch);
    h.wait("finish cancelling all", |ws| {
        ws.can_fetch_all_repositories() && settled(ws)
    });
}

#[test]
fn group_fetch_updates_linked_worktrees_and_one_failure_can_retry() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let database = root.join("workspace.sqlite3");
    let remote = bare_remote(&root);
    let first = clone_worktree(&root, &remote, "primary", "base");
    let second = clone_worktree(&root, &remote, "independent", "base");
    let linked = root.join("linked");
    successful_git(
        git_command(&first)
            .args(["worktree", "add", "--quiet", "-b", "linked"])
            .arg(githalo::platform::git_path(&linked))
            .arg("base~1"),
    );
    let linked = linked.canonicalize().unwrap();
    git(&linked, &["config", "branch.linked.remote", "origin"]);
    git(
        &linked,
        &["config", "branch.linked.merge", "refs/heads/base"],
    );

    fs::write(first.join("README.md"), "staged content\n").unwrap();
    git(&first, &["add", "--", "README.md"]);
    fs::write(first.join("README.md"), "unstaged content\n").unwrap();
    let with_edits = [
        first.join(".git/HEAD"),
        first.join(".git/index"),
        first.join("README.md"),
    ];
    let before = with_edits.each_ref().map(|path| fs::read(path).unwrap());

    let mut harness = Harness::open(&database);
    let group = harness.create_group("Refresh group");
    let first_id = harness.add_repo(&first, Some(group));
    harness.wait("settle the primary worktree's initial reads", settled);
    let second_id = harness.add_repo(&second, Some(group));
    harness.wait("settle the independent worktree's initial reads", settled);
    let linked_id = harness.add_repo(&linked, None);
    harness.wait("settle the linked worktree's initial reads", settled);
    assert_eq!(harness.workspace.repo(first_id).unwrap().counts, behind(0));
    assert_eq!(harness.workspace.repo(second_id).unwrap().counts, behind(0));
    assert_eq!(harness.workspace.repo(linked_id).unwrap().counts, behind(1));
    assert_eq!(harness.workspace.repo(linked_id).unwrap().branch, "linked");
    assert!(
        harness
            .workspace
            .repos
            .iter()
            .all(|row| row.last_fetch.is_none())
    );

    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);
    successful_git(
        git_command(&second)
            .args(["remote", "set-url", "origin"])
            .arg(githalo::platform::git_path(&root.join("missing.git"))),
    );
    harness.workspace.dispatch(Action::Select(second_id));
    harness.wait("select the independent worktree", settled);
    let selected_commit = harness.workspace.selected_commit.clone();
    harness
        .workspace
        .dispatch(Action::RefreshGroup(Some(group)));
    assert!(harness.workspace.repo(first_id).unwrap().fetching);
    assert!(harness.workspace.repo(second_id).unwrap().fetching);
    assert!(!harness.workspace.repo(linked_id).unwrap().fetching);
    harness.workspace.dispatch(Action::RefreshRepo(first_id));
    harness.wait(
        "finish the group fetch and linked status reads",
        |workspace| {
            let primary = workspace.repo(first_id).unwrap();
            let failed = workspace.repo(second_id).unwrap();
            let sibling = workspace.repo(linked_id).unwrap();
            settled(workspace)
                && primary.counts == behind(1)
                && primary.last_fetch.is_some()
                && sibling.counts == behind(2)
                && sibling.last_fetch == primary.last_fetch
                && failed
                    .issue
                    .as_deref()
                    .is_some_and(|reason| reason.contains("Fetch"))
        },
    );
    let first_time = harness.workspace.repo(first_id).unwrap().last_fetch;
    let failed = harness.workspace.repo(second_id).unwrap();
    assert_eq!(failed.last_fetch, None);
    assert_eq!(failed.counts, None);
    assert!(!failed.historical);
    assert_eq!(harness.workspace.selected, Some(second_id));
    assert_eq!(harness.workspace.selected_commit, selected_commit);
    assert_eq!(
        before,
        with_edits.each_ref().map(|path| fs::read(path).unwrap())
    );

    successful_git(
        git_command(&second)
            .args(["remote", "set-url", "origin"])
            .arg(githalo::platform::git_path(&remote)),
    );
    harness.workspace.dispatch(Action::RefreshRepo(second_id));
    harness.wait("retry only the failed worktree", |workspace| {
        let recovered = workspace.repo(second_id).unwrap();
        settled(workspace)
            && recovered.issue.is_none()
            && recovered.last_fetch.is_some()
            && recovered.counts == behind(1)
    });
    let second_time = harness.workspace.repo(second_id).unwrap().last_fetch;
    assert_eq!(
        harness.workspace.repo(first_id).unwrap().last_fetch,
        first_time
    );
    assert_eq!(
        harness.workspace.repo(linked_id).unwrap().last_fetch,
        first_time
    );
    harness.create_group("Persisted fetch comparisons");
    drop(harness);

    let mut reopened = Harness::open(&database);
    reopened.wait("restore the successful fetch times", |workspace| {
        settled(workspace) && workspace.repos.iter().all(|row| row.last_fetch.is_some())
    });
    assert_eq!(
        reopened.workspace.repo(first_id).unwrap().last_fetch,
        first_time
    );
    assert_eq!(
        reopened.workspace.repo(linked_id).unwrap().last_fetch,
        first_time
    );
    assert_eq!(
        reopened.workspace.repo(second_id).unwrap().last_fetch,
        second_time
    );

    git(&first, &["update-ref", "refs/remotes/origin/base", BASE]);
    reopened.workspace.dispatch(Action::Reload);
    reopened.wait("read the externally changed tracking ref", |workspace| {
        settled(workspace) && workspace.repo(first_id).unwrap().counts == behind(0)
    });
    successful_git(
        git_command(&first)
            .args(["remote", "set-url", "origin"])
            .arg(githalo::platform::git_path(&root.join("missing.git"))),
    );
    reopened.workspace.dispatch(Action::RefreshRepo(first_id));
    reopened.wait(
        "show the verified historical counts when a later fetch fails",
        |workspace| {
            let row = workspace.repo(first_id).unwrap();
            settled(workspace) && row.historical && row.issue.is_some()
        },
    );
    let historical = reopened.workspace.repo(first_id).unwrap();
    assert_eq!(historical.counts, behind(1));
    assert_eq!(historical.historical_at, first_time);
    assert_eq!(
        reopened.workspace.repo(second_id).unwrap().last_fetch,
        second_time
    );
}

#[test]
fn group_fetch_isolates_authentication_failure_and_a_missing_worktree() {
    const CHILD: &str = "GIT_CLIENT_WORKSPACE_AUTH_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let mut command = Command::new(std::env::current_exe().unwrap());
        let output = isolate_git_environment(&mut command)
            .env(CHILD, "1")
            .env("LC_ALL", "C")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .args([
                "--exact",
                "workspace_flow::group_fetch_isolates_authentication_failure_and_a_missing_worktree",
                "--nocapture",
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let healthy = clone_worktree(&root, &remote, "healthy", "base");
    let denied = clone_worktree(&root, &remote, "denied", "base");
    let missing = clone_worktree(&root, &remote, "missing", "base");
    let repaired = root.join("repaired");
    git(&denied, &["config", "--local", "credential.helper", ""]);
    git(
        &denied,
        &["config", "--local", "credential.interactive", "never"],
    );
    git(&denied, &["config", "--local", "http.proxy", ""]);

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let group = Some(harness.create_group("Mixed refresh outcomes"));
    let healthy_id = harness.add_repo(&healthy, group);
    harness.wait("finish the healthy worktree's initial reads", settled);
    let denied_id = harness.add_repo(&denied, group);
    harness.wait("finish the authentication fixture's initial reads", settled);
    let missing_id = harness.add_repo(&missing, group);
    harness.wait("finish the relocated worktree's initial reads", settled);
    let members = [healthy_id, denied_id, missing_id];
    assert_eq!(harness.group(group).members, members);
    assert!(
        harness
            .workspace
            .repos
            .iter()
            .all(|row| row.counts == behind(0) && row.last_fetch.is_none())
    );
    let previous_revision = harness
        .workspace
        .repo(missing_id)
        .unwrap()
        .target
        .path_revision;

    harness.workspace.dispatch(Action::Select(healthy_id));
    harness.wait("select the healthy worktree", settled);
    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);
    super::sync_recovery::rename_fixture_dir(&missing, &repaired).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    // This account is a test string. Explicit credentials keep curl from consulting netrc.
    let url = format!(
        "http://test:test@{}/fixture.git",
        listener.local_addr().unwrap()
    );
    git(&denied, &["remote", "set-url", "origin", &url]);

    thread::scope(|scope| {
        let (stop, shutdown) = mpsc::channel();
        let server = scope.spawn(|| reject_git_http_requests(listener, shutdown));
        harness.workspace.dispatch(Action::RefreshGroup(group));
        harness.wait(
            "refresh the group with a healthy remote, HTTP 401, and a missing worktree",
            |workspace| {
                let healthy = workspace.repo(healthy_id).unwrap();
                settled(workspace) && healthy.counts == behind(1) && healthy.last_fetch.is_some()
            },
        );
        drop(stop);
        assert!(
            server.join().unwrap() > 0,
            "Git must reach the loopback HTTP 401 fixture"
        );
    });

    let healthy = harness.workspace.repo(healthy_id).unwrap();
    assert_eq!(healthy.issue, None);
    let healthy_time = healthy.last_fetch;
    let auth_failed = harness.workspace.repo(denied_id).unwrap();
    let auth_issue = auth_failed
        .issue
        .as_deref()
        .expect("authentication failure row");
    assert!(
        auth_issue.contains("Fetch failed")
            && (auth_issue
                .to_ascii_lowercase()
                .contains("authentication failed")
                || auth_issue.contains("401")),
        "{auth_issue}"
    );
    assert_eq!(auth_failed.counts, None);
    assert_eq!(auth_failed.last_fetch, None);
    let unavailable = harness.workspace.repo(missing_id).unwrap();
    assert!(
        unavailable
            .issue
            .as_deref()
            .is_some_and(|issue| issue.contains("Unable to access worktree"))
    );
    assert_eq!(unavailable.target.root, missing);
    assert_eq!(unavailable.counts, None);
    assert_eq!(unavailable.last_fetch, None);
    assert_eq!(harness.group(group).members, members);
    assert_eq!(harness.workspace.selected, Some(healthy_id));

    successful_git(
        git_command(&denied)
            .args(["remote", "set-url", "origin"])
            .arg(githalo::platform::git_path(&remote)),
    );
    harness.workspace.dispatch(Action::RefreshRepo(denied_id));
    harness.wait(
        "retry the authentication failure against the recovered remote",
        |workspace| {
            let row = workspace.repo(denied_id).unwrap();
            settled(workspace)
                && row.issue.is_none()
                && row.counts == behind(1)
                && row.last_fetch.is_some()
        },
    );
    let denied_time = harness.workspace.repo(denied_id).unwrap().last_fetch;
    assert_eq!(harness.workspace.repo(missing_id).unwrap().last_fetch, None);

    harness.workspace.dispatch(Action::RepairRepo {
        id: missing_id,
        path: repaired.clone(),
    });
    harness.wait("repair the missing worktree's path", |workspace| {
        let row = workspace.repo(missing_id).unwrap();
        settled(workspace)
            && row.target.root == repaired
            && row.issue.is_none()
            && row.counts == behind(0)
    });
    let corrected = harness.workspace.repo(missing_id).unwrap();
    assert_eq!(corrected.target.path_revision, previous_revision + 1);
    assert_eq!(corrected.last_fetch, None);
    harness.workspace.dispatch(Action::RefreshRepo(missing_id));
    harness.wait(
        "fetch successfully from the repaired worktree",
        |workspace| {
            let row = workspace.repo(missing_id).unwrap();
            settled(workspace)
                && row.issue.is_none()
                && row.counts == behind(1)
                && row.last_fetch.is_some()
        },
    );
    assert_eq!(harness.group(group).members, members);
    assert_eq!(
        harness.workspace.repo(healthy_id).unwrap().last_fetch,
        healthy_time
    );
    assert_eq!(
        harness.workspace.repo(denied_id).unwrap().last_fetch,
        denied_time
    );
}

fn reject_git_http_requests(listener: TcpListener, shutdown: mpsc::Receiver<()>) -> usize {
    let mut served = 0;
    loop {
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                match shutdown.recv_timeout(Duration::from_millis(5)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => return served,
                }
            }
            Err(err) => panic!("accepting the loopback Git request: {err}"),
        };
        // Winsock can inherit the listener's nonblocking mode on an accepted socket.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("GET /fixture.git/info/refs?service=git-upload-pack HTTP/"));
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("Authorization")
            {
                assert!(
                    value.trim() == "Basic dGVzdDp0ZXN0",
                    "unexpected credentials in the loopback fixture"
                );
            }
        }
        stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"git-client-test\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        served += 1;
    }
}

#[test]
fn completed_fetch_from_an_old_branch_only_updates_its_original_upstream() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let worktree = clone_worktree(&root, &remote, "switching", "base");
    successful_git(
        git_command(&worktree)
            .args(["remote", "add", "team"])
            .arg(githalo::platform::git_path(&remote)),
    );
    git(
        &worktree,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "team",
            "refs/heads/upstream:refs/remotes/team/upstream",
        ],
    );
    git(
        &worktree,
        &["branch", "--track", "release", "team/upstream"],
    );

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let id = harness.add_repo(&worktree, None);
    // The next receive must capture the fetch reply, not a late worktree list
    // or a cache-only neighbor reply from the independent prefetch pool.
    harness.wait("settle the initial status and detail reads", |workspace| {
        settled(workspace)
            && !workspace.repo_ops.worktrees_loading
            && !workspace.history_prefetch_pending()
    });
    harness.create_group("Branch-switch test"); // This registry reply follows the pending timestamp lookup.
    assert!(matches!(
        harness.updates.try_recv(),
        Err(TryRecvError::Empty)
    ));
    let starting = harness.workspace.repo(id).unwrap();
    assert_eq!(starting.upstream.as_deref(), Some("origin/base"));
    assert_eq!(starting.counts, behind(0));
    assert_eq!(starting.last_fetch, None);

    git(&remote, &["update-ref", "refs/heads/base", LOCAL]);
    harness.workspace.dispatch(Action::RefreshRepo(id));
    let original_fetch =
        harness.receive("complete the original branch fetch", Instant::now() + WAIT);
    assert_eq!(
        git(&worktree, &["rev-parse", "refs/remotes/origin/base"]).trim(),
        LOCAL
    );
    assert!(harness.workspace.repo(id).unwrap().fetching);

    git(&worktree, &["switch", "--quiet", "release"]);
    harness.workspace.dispatch(Action::Reload);
    harness.wait(
        "apply the external branch switch before the original fetch reply",
        |workspace| {
            let row = workspace.repo(id).unwrap();
            !row.loading
                && row.branch == "release"
                && row.upstream.as_deref() == Some("team/upstream")
        },
    );
    harness.workspace.apply(original_fetch);
    assert!(!harness.workspace.repo(id).unwrap().fetching);
    harness.wait("recompute the new branch after the old reply", settled);
    harness.create_group("Fetch-time writes completed");
    let switched = harness.workspace.repo(id).unwrap();
    assert_eq!(switched.branch, "release");
    assert_eq!(switched.upstream.as_deref(), Some("team/upstream"));
    assert_eq!(switched.counts, behind(0));
    assert_eq!(switched.last_fetch, None);

    git(&worktree, &["switch", "--quiet", "base"]);
    harness.workspace.dispatch(Action::Reload);
    harness.wait(
        "restore the original upstream's successful fetch time",
        |workspace| {
            let row = workspace.repo(id).unwrap();
            settled(workspace) && row.branch == "base" && row.last_fetch.is_some()
        },
    );
    let original = harness.workspace.repo(id).unwrap();
    assert_eq!(original.upstream.as_deref(), Some("origin/base"));
    assert_eq!(original.counts, behind(2));
}

#[test]
fn dropping_multiple_folders_registers_repos_into_target_group_and_skips_non_git() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let first = clone_worktree(&root, &remote, "octo-web", "base");
    let second = clone_worktree(&root, &remote, "octo-server", "local");
    let non_git = root.join("plain-folder");
    fs::create_dir_all(&non_git).unwrap();
    let file_inside_second = second.join("Cargo.toml");

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let group_id = harness.create_group("Octo");
    // Collapse the group first to confirm dropping into it automatically expands it.
    harness
        .workspace
        .dispatch(Action::ToggleGroup(Some(group_id)));
    harness.wait("collapse group", |ws| {
        ws.groups
            .iter()
            .find(|g| g.id == Some(group_id))
            .is_some_and(|g| !g.expanded)
    });

    harness.workspace.dispatch(Action::AddRepos {
        paths: vec![
            first.clone(),
            file_inside_second,
            first.clone(),
            non_git.clone(),
        ],
        group: Some(group_id),
    });
    harness.wait("register dropped repos into target group", |ws| {
        ws.repos.len() == 2
            && ws
                .groups
                .iter()
                .find(|g| g.id == Some(group_id))
                .is_some_and(|g| g.expanded && g.members.len() == 2)
    });

    assert!(harness.workspace.message.is_some());
    assert!(
        harness
            .workspace
            .repos
            .iter()
            .any(|r| r.target.root == first)
    );
    assert!(
        harness
            .workspace
            .repos
            .iter()
            .any(|r| r.target.root == second)
    );

    // Dropping a new repo onto empty list area (group: None) puts it into Ungrouped.
    let third = clone_worktree(&root, &remote, "octo-fleet", "upstream");
    harness.workspace.dispatch(Action::AddRepos {
        paths: vec![third.clone()],
        group: None,
    });
    harness.wait("register dropped repo into ungrouped", |ws| {
        ws.repos.len() == 3
            && ws
                .groups
                .iter()
                .find(|g| g.id.is_none())
                .is_some_and(|g| g.members.len() == 1)
    });
    assert!(
        harness
            .workspace
            .repos
            .iter()
            .any(|r| r.target.root == third)
    );
}

#[test]
fn nested_repositories_discover_async_adopt_under_parent_and_support_container_folders() {
    use githalo::workspace::NestedAdoptMode;

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);

    // 1. Parent repo with 2 nested sub-repos under code/services/
    let parent_repo = clone_worktree(&root, &remote, "fuxing-octo", "base");
    let sub_root = parent_repo.join("code/services");
    fs::create_dir_all(&sub_root).unwrap();
    let child_web = clone_worktree(&sub_root, &remote, "octo-web", "local");
    let child_api = clone_worktree(&sub_root, &remote, "octo-server", "upstream");

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let parent_id = harness.add_repo(&parent_repo, None);

    // Async discovery should surface both nested repos without blocking parent registration.
    harness.wait("discover nested repositories asynchronously", |ws| {
        ws.discovered_nested
            .get(&parent_id)
            .is_some_and(|items| items.len() == 2)
    });

    // Adopt both under parent repo as a collapsible sub-tree.
    harness.workspace.dispatch(Action::AdoptNested {
        parent: parent_id,
        paths: vec![child_web.clone(), child_api.clone()],
        mode: NestedAdoptMode::UnderParent,
    });
    harness.wait("attach adopted nested repositories under parent", |ws| {
        ws.nested
            .get(&parent_id)
            .is_some_and(|n| n.expanded && n.children.len() == 2)
            && !ws.discovered_nested.contains_key(&parent_id)
    });

    // Nested children should not duplicate into top-level Ungrouped.
    let ungrouped = harness
        .workspace
        .groups
        .iter()
        .find(|g| g.id.is_none())
        .unwrap();
    assert_eq!(ungrouped.members, vec![parent_id]);

    // 2. Dropping a non-Git container folder scans it and yields ContainerDiscovery.
    let container = root.join("fosunpharma-container");
    fs::create_dir_all(&container).unwrap();
    let c1 = clone_worktree(&container, &remote, "svc-alpha", "base");
    let c2 = clone_worktree(&container, &remote, "svc-beta", "local");

    harness.workspace.dispatch(Action::AddRepos {
        paths: vec![container.clone()],
        group: None,
    });
    harness.wait(
        "discover repositories inside non-Git container folder",
        |ws| {
            ws.container_discovery
                .as_ref()
                .is_some_and(|d| d.repos.len() == 2 && d.folder_name == "fosunpharma-container")
        },
    );

    harness.workspace.dispatch(Action::ImportContainerRepos {
        paths: vec![c1.clone(), c2.clone()],
        new_group_name: Some("fosunpharma-container".into()),
        group: None,
    });
    harness.wait("import container repositories into new group", |ws| {
        ws.container_discovery.is_none()
            && ws
                .groups
                .iter()
                .find(|g| g.name == "fosunpharma-container")
                .is_some_and(|g| g.members.len() == 2)
    });
}

#[test]
fn container_import_by_folder_keeps_one_group_with_folder_headings() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let main = clone_worktree(&root, &remote, "main-clone", "base");
    let container = root.join("git_work");
    let link = |path: &str| {
        let path = container.join(path);
        let path = path.to_str().unwrap();
        git(&main, &["worktree", "add", "--quiet", "--detach", path]);
    };
    link("task-a/web");
    link("task-a/api");
    link("task-b/web");
    link("loose");

    let database = root.join("by-folder.sqlite3");
    let mut harness = Harness::open(&database);
    let import = |harness: &mut Harness, count: usize| {
        harness.workspace.dispatch(Action::AddRepos {
            paths: vec![container.clone()],
            group: None,
        });
        harness.wait("scan task worktrees", |ws| {
            ws.container_discovery
                .as_ref()
                .is_some_and(|d| d.repos.len() == count)
        });
        let found = harness.workspace.container_discovery.clone().unwrap();
        harness.workspace.dispatch(Action::ImportContainerByFolder {
            container: found.container,
            paths: found.repos.into_iter().map(|r| r.root).collect(),
        });
        harness.wait("import task worktrees", |ws| ws.repos.len() == count);
    };
    let folders = |ws: &Workspace| -> Vec<Option<String>> {
        let groups: Vec<_> = ws.groups.iter().filter(|g| g.id.is_some()).collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0].members.len(),
            ws.group_containers[&groups[0].id.unwrap()].members.len()
        );
        let mut folders: Vec<_> = groups[0]
            .members
            .iter()
            .map(|&id| ws.group_folder(groups[0].id, id).map(str::to_owned))
            .collect();
        folders.sort();
        folders
    };
    let named = |name: &str| Some(name.to_owned());

    import(&mut harness, 4);
    assert_eq!(harness.workspace.groups[0].name, "git_work");
    assert_eq!(
        folders(&harness.workspace),
        [None, named("task-a"), named("task-a"), named("task-b")]
    );

    // A renamed group is still found by its directory and receives new worktrees.
    let group = harness.workspace.groups[0].id.unwrap();
    harness.workspace.dispatch(Action::RenameGroup {
        id: group,
        name: "Tasks".into(),
    });
    harness.workspace.dispatch(Action::SetDirectoryExpanded(
        githalo::workspace::DirectoryScope::Group(Some(group)),
        "task-a".into(),
        false,
    ));
    link("task-c/web");
    import(&mut harness, 5);
    assert_eq!(harness.workspace.groups[0].name, "Tasks");
    assert_eq!(folders(&harness.workspace)[4], named("task-c"));

    // Refresh is read-only until the user confirms individual membership changes.
    // A tab switch reveals its task without overriding the stored collapse preference.
    let task_a = harness
        .workspace
        .repos
        .iter()
        .find(|r| r.target.root.ends_with("task-a/web"))
        .unwrap()
        .target
        .id;
    let task_b = harness
        .workspace
        .repos
        .iter()
        .find(|r| r.target.root.ends_with("task-b/web"))
        .unwrap()
        .target
        .id;
    harness.workspace.dispatch(Action::Select(task_b));
    assert!(!harness.workspace.folder_visible(group, task_a));
    harness.workspace.dispatch(Action::Select(task_a));
    assert!(harness.workspace.folder_visible(group, task_a));
    harness.workspace.dispatch(Action::Select(task_b));
    fs::remove_dir_all(container.join("task-b")).unwrap();
    fs::remove_file(container.join("task-c/web/.git")).unwrap();
    link("task-d/web");
    let version = harness.workspace.board_version;
    harness.workspace.dispatch(Action::SyncContainer(group));
    assert_eq!(harness.workspace.board_version, version);
    harness
        .workspace
        .dispatch(Action::CancelContainerScan(group));
    assert!(!harness.workspace.scanning_folder(group));
    harness.workspace.dispatch(Action::SyncContainer(group));
    harness.workspace.dispatch(Action::SyncContainer(group));
    harness.wait("review the folder", |ws| ws.container_discovery.is_some());
    let proposed = harness.workspace.container_discovery.clone().unwrap();
    let review = proposed.refresh.unwrap();
    assert_eq!(review.counts(), (1, 2));
    assert_eq!(harness.workspace.repos.len(), 5);
    assert!(harness.workspace.groups[0].members.contains(&task_b));
    let paths = proposed.repos.into_iter().map(|r| r.root).collect();
    harness
        .workspace
        .dispatch(Action::ApplyFolderChanges { review, paths });
    harness.wait("refresh the container", |ws| {
        ws.repos
            .iter()
            .any(|r| r.target.root.ends_with("task-d/web"))
    });
    assert_eq!(
        folders(&harness.workspace),
        [None, named("task-a"), named("task-a"), named("task-d")]
    );
    assert!(container.join("task-c/web").is_dir());

    // An unavailable container must not empty the group.
    let moved = root.join("moved");
    super::sync_recovery::rename_fixture_dir(&container, &moved).unwrap();
    harness.workspace.message = None;
    harness.workspace.dispatch(Action::SyncContainer(group));
    harness.wait("report the missing container", |ws| {
        !ws.scanning_folder(group) && ws.message.is_some()
    });
    assert!(harness.workspace.container_discovery.is_none());
    assert_eq!(harness.workspace.groups[0].members.len(), 4);
    assert_eq!(harness.workspace.repos.len(), 6);
    assert!(
        harness
            .workspace
            .groups
            .iter()
            .any(|g| g.id.is_none() && g.members.contains(&task_b))
    );
    super::sync_recovery::rename_fixture_dir(&moved, &container).unwrap();
    drop(harness);

    let harness = Harness::open(&database);
    let collapsed = &harness
        .workspace
        .directory_view(githalo::workspace::DirectoryScope::Group(Some(group)))
        .unwrap()
        .collapsed;
    assert_eq!(collapsed.iter().collect::<Vec<_>>(), ["task-a"]);
}

#[test]
fn container_refresh_preserves_nested_repositories_and_reports_a_truncated_scan() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let main = clone_worktree(&root, &remote, "main-clone", "base");
    let container = root.join("git_work");
    let link = |path: &str| {
        let path = container.join(path);
        git(
            &main,
            &[
                "worktree",
                "add",
                "--quiet",
                "--detach",
                path.to_str().unwrap(),
            ],
        );
        path
    };
    let parent_root = link("task-a/web");
    let child_root = link("task-a/web/sub");
    let kept = link("task-b/web");

    let mut harness = Harness::open(&root.join("refresh.sqlite3"));
    harness.workspace.dispatch(Action::ImportContainerByFolder {
        container: container.clone(),
        paths: vec![parent_root.clone(), kept.clone()],
    });
    harness.wait("import task worktrees", |ws| ws.repos.len() == 2);
    let group = harness.workspace.groups[0].id.unwrap();
    let parent = harness
        .workspace
        .repos
        .iter()
        .find(|r| r.target.root == parent_root)
        .unwrap()
        .target
        .id;
    harness.workspace.dispatch(Action::AdoptNested {
        parent,
        paths: vec![child_root.clone()],
        mode: NestedAdoptMode::UnderParent,
    });
    harness.wait("attach the nested worktree", |ws| ws.repos.len() == 3);

    // The parent may briefly lose its marker while the nested checkout stays valid.
    let child = harness.workspace.nested[&parent].children[0];
    let saved = root.join("marker");
    fs::rename(parent_root.join(".git"), &saved).unwrap();
    harness.workspace.dispatch(Action::SyncContainer(group));
    harness.wait("report the missing parent", |ws| {
        ws.container_discovery.is_some()
    });
    let review = harness
        .workspace
        .container_discovery
        .clone()
        .unwrap()
        .refresh
        .unwrap();
    assert_eq!(review.counts(), (0, 1));
    assert_eq!(
        harness.workspace.repo(child).unwrap().target.root,
        child_root
    );
    fs::rename(&saved, parent_root.join(".git")).unwrap();
    harness.workspace.message = None;
    harness.workspace.dispatch(Action::ApplyFolderChanges {
        review,
        paths: vec![parent_root.clone()],
    });
    harness.wait("reject an obsolete removal", |ws| {
        ws.message
            .as_ref()
            .is_some_and(|msg| msg.contains("Scan again"))
    });
    assert!(harness.workspace.groups[0].members.contains(&parent));
    assert_eq!(harness.workspace.nested[&parent].children, [child]);
    fs::rename(parent_root.join(".git"), &saved).unwrap();

    // An incomplete scan must not claim that the folder is up to date.
    for i in 0..=githalo::nested::DEFAULT_MAX_DIRS {
        fs::create_dir(container.join(format!("a{i:05}"))).unwrap();
    }
    harness.workspace.message = None;
    harness.workspace.dispatch(Action::SyncContainer(group));
    harness.wait("report the truncated scan", |ws| !ws.scanning_folder(group));
    assert!(harness.workspace.container_discovery.is_none());
    assert_eq!(harness.workspace.repos.len(), 3);
    let message = harness.workspace.message.as_deref().unwrap();
    assert!(message.contains("safety limit"), "{message}");
}

#[test]
#[ignore = "manual timing benchmark"]
fn first_release_timings() {
    const WORKTREES: usize = 8;
    const ROUNDS: usize = 3;
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let database = root.join("workspace.sqlite3");
    let remote = bare_remote(&root);
    let mut registry = Registry::open(&database).unwrap();
    let group = Some(registry.create_group("Timing group").unwrap());
    let worktrees: Vec<_> = (0..WORKTREES)
        .map(|index| {
            let branch = if index % 2 == 0 { "local" } else { "upstream" };
            let repo = clone_worktree(&root, &remote, &format!("worktree-{index}"), branch);
            registry.register(&repo, group).unwrap()
        })
        .collect();
    drop(registry);

    let milliseconds = |elapsed: Duration| elapsed.as_secs_f64() * 1_000.0;
    println!(
        "Workspace benchmark: {WORKTREES} warm-cache worktrees, 1 group, {ROUNDS} rounds, debug_assertions={}",
        cfg!(debug_assertions)
    );
    let mut prior_fetch_times = vec![None; WORKTREES];
    for round in 1..=ROUNDS {
        Registry::open(&database)
            .unwrap()
            .set_group_expanded(group, false)
            .unwrap();
        let start = Instant::now();
        let mut harness = Harness::open(&database);
        let startup = start.elapsed();
        assert!(!harness.group(group).expanded);

        let start = Instant::now();
        harness.workspace.dispatch(Action::ToggleGroup(group));
        harness.wait(
            "expand the group and finish local sync counts",
            |workspace| {
                workspace
                    .groups
                    .iter()
                    .any(|row| row.id == group && row.expanded)
                    && workspace.repos.len() == WORKTREES
                    && workspace
                        .repos
                        .iter()
                        .all(|row| !row.loading && row.issue.is_none() && row.counts.is_some())
            },
        );
        let local_counts = start.elapsed();
        harness.wait("settle the initial detail reads", settled);

        let start = Instant::now();
        harness.workspace.dispatch(Action::Select(worktrees[1]));
        harness.wait(
            "read the second worktree's first commit and changes",
            |workspace| {
                workspace.selected == Some(worktrees[1])
                    && workspace.selected_commit.is_some()
                    && !workspace.history_loading
                    && !workspace.changes_loading
                    && !workspace.changes.is_empty()
            },
        );
        let first_changed_path = harness.workspace.changes[0].path.clone();
        harness
            .workspace
            .dispatch(Action::SelectFile(first_changed_path));
        harness.wait(
            "read the first text diff after changing worktrees",
            |workspace| {
                !workspace.diff_loading
                    && workspace
                        .diff
                        .as_deref()
                        .is_some_and(|diff| diff.contains("\n@@"))
            },
        );
        let first_diff = start.elapsed();

        let toggle_to_base = round % 2 == 1;
        for (branch, tip) in [
            ("refs/heads/local", LOCAL),
            ("refs/heads/upstream", UPSTREAM),
        ] {
            git(
                &remote,
                &[
                    "update-ref",
                    branch,
                    if toggle_to_base { BASE } else { tip },
                ],
            );
        }
        let start = Instant::now();
        harness.workspace.dispatch(Action::RefreshGroup(group));
        harness.wait("finish the local-remote fetch jobs", |workspace| {
            workspace.repos.iter().all(|row| !row.fetching)
        });
        let fetch_jobs = start.elapsed();
        harness.wait(
            "finish post-fetch comparisons and persist their times",
            |workspace| {
                workspace
                    .repos
                    .iter()
                    .zip(&prior_fetch_times)
                    .enumerate()
                    .all(|(index, (row, prior))| {
                        let ahead = if toggle_to_base {
                            if index % 2 == 0 { 2 } else { 1 }
                        } else {
                            0
                        };
                        !row.loading
                            && row.issue.is_none()
                            && row.last_fetch > *prior
                            && row.counts == Some(SyncCounts { ahead, behind: 0 })
                    })
            },
        );
        let fetch_visible = start.elapsed();
        prior_fetch_times = harness
            .workspace
            .repos
            .iter()
            .map(|row| row.last_fetch)
            .collect();
        harness.wait("settle the post-fetch detail reads", settled);

        println!(
            "round={round} ready_ms={:.1} expanded_local_counts_ms={:.1} switch_first_diff_ms={:.1} local_fetch_jobs_ms={:.1} local_fetch_with_counts_and_times_ms={:.1}",
            milliseconds(startup),
            milliseconds(local_counts),
            milliseconds(first_diff),
            milliseconds(fetch_jobs),
            milliseconds(fetch_visible),
        );
    }
}

#[test]
fn group_cleanup_and_nested_repo_removal_avoid_ungrouped_clutter() {
    let dir = tempdir().unwrap();
    let database = dir.path().join("cleanup-flow.sqlite");
    let parent_a = init_plain_repo(dir.path(), "parent-a");
    let child_a1 = init_plain_repo(&parent_a, "sub-a1");
    let child_a2 = init_plain_repo(&parent_a, "sub-a2");
    let shared_repo = init_plain_repo(dir.path(), "shared-repo");
    let ungrouped_parent = init_plain_repo(dir.path(), "ungrouped-parent");
    let ungrouped_child = init_plain_repo(&ungrouped_parent, "ungrouped-sub");

    let mut harness = Harness::open(&database);
    let group_a = harness.create_group("WorkspaceA");
    let group_b = harness.create_group("WorkspaceB");

    let parent_a_id = harness.add_repo(&parent_a, Some(group_a));
    let shared_id = harness.add_repo(&shared_repo, Some(group_a));
    harness.workspace.dispatch(Action::AddMember {
        id: shared_id,
        group: group_b,
    });
    harness.wait("add shared repo to second group", |w| {
        w.groups
            .iter()
            .any(|g| g.id == Some(group_b) && g.members.contains(&shared_id))
    });

    harness.workspace.dispatch(Action::AdoptNested {
        parent: parent_a_id,
        paths: vec![child_a1, child_a2],
        mode: githalo::workspace::NestedAdoptMode::UnderParent,
    });
    harness.wait("attach nested children under parent-a", |w| {
        w.nested
            .get(&parent_a_id)
            .is_some_and(|n| n.children.len() == 2)
    });

    let (impact, _) = harness.workspace.removal_impact_for_group(Some(group_a));
    assert_eq!(impact.top_level, 1);
    assert_eq!(impact.nested, 2);
    assert_eq!(impact.kept_in_other_groups, 1);

    // Delete group A along with its exclusive repo + nested children; shared_repo stays in B.
    harness
        .workspace
        .dispatch(Action::DeleteGroupWithRepos(group_a));
    harness.wait("delete group A with exclusive repositories", |w| {
        !w.groups.iter().any(|g| g.id == Some(group_a)) && w.repos.len() == 1
    });
    assert!(harness.workspace.repo(shared_id).is_some());
    assert!(harness.workspace.groups.iter().all(|g| g.id.is_some()));

    // Register an ungrouped parent with a nested child, then verify ClearGroup(None) clears both.
    let ungrouped_id = harness.add_repo(&ungrouped_parent, None);
    harness.workspace.dispatch(Action::AdoptNested {
        parent: ungrouped_id,
        paths: vec![ungrouped_child],
        mode: githalo::workspace::NestedAdoptMode::UnderParent,
    });
    harness.wait("attach nested child under ungrouped parent", |w| {
        w.nested
            .get(&ungrouped_id)
            .is_some_and(|n| n.children.len() == 1)
    });

    let (repo_impact, _) = harness
        .workspace
        .removal_impact_for_repo(ungrouped_id, true);
    assert_eq!(repo_impact.top_level, 1);
    assert_eq!(repo_impact.nested, 1);

    let (ungrouped_impact, _) = harness.workspace.removal_impact_for_group(None);
    assert_eq!(ungrouped_impact.top_level, 1);
    assert_eq!(ungrouped_impact.nested, 1);

    harness.workspace.dispatch(Action::ClearGroup(None));
    harness.wait("clear ungrouped section", |w| {
        !w.groups.iter().any(|g| g.id.is_none()) && w.repos.len() == 1
    });
    assert!(harness.workspace.repo(shared_id).is_some());
}

fn init_plain_repo(base: &Path, name: &str) -> PathBuf {
    let path = base.join(name);
    fs::create_dir_all(&path).unwrap();
    git(&path, &["init", "-q"]);
    path.canonicalize().unwrap()
}

#[test]
fn refresh_active_defers_collapsed_repos_and_refreshes_on_expand_with_fingerprint() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let visible_repo = clone_worktree(&root, &remote, "visible-repo", "base");
    let hidden_repo = clone_worktree(&root, &remote, "hidden-repo", "base");

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let visible_group = harness.create_group("Visible");
    let hidden_group = harness.create_group("Collapsed");
    let visible_id = harness.add_repo(&visible_repo, Some(visible_group));
    let hidden_id = harness.add_repo(&hidden_repo, Some(hidden_group));
    harness.wait("settle initial reads", settled);

    // Collapse the second group (optimistic immediate update).
    harness
        .workspace
        .dispatch(Action::ToggleGroup(Some(hidden_group)));
    assert!(!harness.group(Some(hidden_group)).expanded);

    // Mutate local refs in both repos externally (using existing commit `base~1` -> behind 1).
    git(&visible_repo, &["update-ref", "refs/heads/base", "base~1"]);
    git(&hidden_repo, &["update-ref", "refs/heads/base", "base~1"]);

    // Window activation triggers RefreshActive: visible repo refreshes via fingerprint mismatch,
    // collapsed repo is marked stale without spawning git processes.
    harness.workspace.dispatch(Action::RefreshActive);
    assert!(harness.workspace.repo(hidden_id).unwrap().stale);
    assert!(!harness.workspace.repo(hidden_id).unwrap().loading);

    harness.wait("refresh visible repo on activation", |ws| {
        settled(ws) && ws.repo(visible_id).unwrap().counts == behind(1)
    });
    // Hidden repo still has old cached count until its group is expanded.
    assert_eq!(harness.workspace.repo(hidden_id).unwrap().counts, behind(0));
    assert!(harness.workspace.repo(hidden_id).unwrap().stale);

    // Expanding the collapsed group optimistically flips expanded and triggers on-demand refresh.
    harness
        .workspace
        .dispatch(Action::ToggleGroup(Some(hidden_group)));
    assert!(harness.group(Some(hidden_group)).expanded);
    harness.wait("refresh stale repo upon group expansion", |ws| {
        settled(ws) && ws.repo(hidden_id).unwrap().counts == behind(1)
    });
    assert!(!harness.workspace.repo(hidden_id).unwrap().stale);
}

#[test]
fn group_fetch_includes_detached_subrepos_and_batch_imports_many_repos() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let container = root.join("many-subrepos");
    fs::create_dir_all(&container).unwrap();

    // Create 12 repos (> 8 threshold to exercise parallel discovery + single-tx register_batch).
    let mut paths = Vec::new();
    for i in 0..12 {
        let repo = clone_worktree(&container, &remote, &format!("svc-{i:02}"), "base");
        if i >= 2 {
            git(&repo, &["switch", "--quiet", "--detach", BASE]);
        }
        paths.push(repo);
    }

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    harness.workspace.dispatch(Action::ImportContainerRepos {
        paths: paths.clone(),
        new_group_name: Some("BatchImport".into()),
        group: None,
    });
    harness.wait("batch import all 12 repos and load their statuses", |ws| {
        ws.repos.len() == 12 && settled(ws)
    });
    let group_id = harness
        .workspace
        .groups
        .iter()
        .find(|g| g.name == "BatchImport")
        .and_then(|g| g.id)
        .expect("BatchImport group");

    // Even detached worktrees may have local branches with incoming changes.
    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);
    harness
        .workspace
        .dispatch(Action::RefreshGroup(Some(group_id)));
    // Only the first two have a current branch. Every repository is fetched.
    let fetching_count = harness
        .workspace
        .repos
        .iter()
        .filter(|r| r.fetching)
        .count();
    assert_eq!(fetching_count, 12);

    harness.wait("finish group fetch on tracked repos", |ws| {
        settled(ws) && ws.repos.iter().filter(|r| r.counts == behind(1)).count() == 2
    });
    assert_eq!(harness.workspace.batch_fetch_progress(), None);
}

#[test]
fn batch_fetch_reports_progress_and_can_cancel_queued_repos() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let container = root.join("cancel-batch");
    fs::create_dir_all(&container).unwrap();

    // Create 10 tracked repos + 2 detached repos.
    let mut paths = Vec::new();
    for i in 0..12 {
        let repo = clone_worktree(&container, &remote, &format!("repo-{i:02}"), "base");
        if i >= 10 {
            git(&repo, &["switch", "--quiet", "--detach", BASE]);
        }
        paths.push(repo);
    }

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    harness.workspace.dispatch(Action::ImportContainerRepos {
        paths,
        new_group_name: Some("CancelGroup".into()),
        group: None,
    });
    harness.wait("import and settle all 12 repos", |ws| {
        ws.repos.len() == 12 && settled(ws)
    });
    let group_id = harness
        .workspace
        .groups
        .iter()
        .find(|g| g.name == "CancelGroup")
        .and_then(|g| g.id)
        .expect("CancelGroup");

    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);
    harness
        .workspace
        .dispatch(Action::RefreshGroup(Some(group_id)));

    let progress = harness
        .workspace
        .batch_fetch_progress()
        .expect("active batch fetch progress");
    assert_eq!(progress.label, "CancelGroup");
    assert_eq!(progress.total, 12);
    assert_eq!(progress.skipped, 0);
    assert!(!progress.cancelling);

    // Immediately cancel the batch fetch and confirm all rows cleanly exit `fetching`.
    harness.workspace.dispatch(Action::CancelBatchFetch);
    assert!(
        harness
            .workspace
            .batch_fetch_progress()
            .is_some_and(|p| p.cancelling)
    );

    harness.wait("settle cancelled batch fetch", |ws| {
        ws.batch_fetch_progress().is_none() && settled(ws)
    });
    assert!(harness.workspace.repos.iter().all(|r| !r.fetching));
    assert!(
        harness
            .workspace
            .message
            .as_deref()
            .is_some_and(|m| m.contains("取消") || m.to_lowercase().contains("cancel"))
    );
}

#[test]
fn fetch_repo_discovers_colleague_branch_and_updates_branches_panel() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    // 使用标准全分支 clone（携带 +refs/heads/*:refs/remotes/origin/*）模拟真实工作仓。
    let repo = root.join("team-repo");
    successful_git(
        git_command(&root)
            .args(["clone", "--quiet", "--no-local", "--branch", "base"])
            .arg(githalo::platform::git_path(&remote))
            .arg(githalo::platform::git_path(&repo)),
    );
    let repo = repo.canonicalize().unwrap();

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let id = harness.add_repo(&repo, None);
    harness.wait("settle initial workspace reads", settled);

    // 同事向远端推送新分支。
    git(
        &remote,
        &["update-ref", "refs/heads/feature/colleague-push", LOCAL],
    );

    harness.workspace.dispatch(Action::FetchRepo(id));
    harness.wait("complete FetchRepo and reload branches", |ws| {
        settled(ws)
            && ws.daily.branches.as_ref().is_some_and(|snapshot| {
                snapshot
                    .remote_branches()
                    .iter()
                    .any(|b| b.name == "origin/feature/colleague-push")
            })
    });

    let row = harness.workspace.repo(id).unwrap();
    assert!(row.last_fetch.is_some());
    assert!(harness.workspace.daily.recheck_tags_after_fetch);
    assert!(
        harness
            .workspace
            .message
            .as_deref()
            .is_some_and(|m| m.contains("新增 1 个分支") || m.contains("1 new branch"))
    );
}

#[test]
fn fetch_does_not_request_tag_checks_for_failed_or_inactive_worktrees() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let a = clone_worktree(&root, &remote, "a", "base");
    let b = clone_worktree(&root, &remote, "b", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    let first = h.add_repo(&a, None);
    let second = h.add_repo(&b, None);
    h.workspace.dispatch(Action::Select(first));
    h.wait("load active checkout", settled);
    h.workspace.dispatch(Action::FetchRepo(first));
    h.workspace.dispatch(Action::Select(second));
    h.wait("complete the previous checkout's fetch", settled);
    assert!(h.workspace.repo(first).unwrap().last_fetch.is_some());
    assert!(!h.workspace.daily.recheck_tags_after_fetch);
    git(&b, &["remote", "set-url", "origin", "./missing.git"]);
    h.workspace.dispatch(Action::FetchRepo(second));
    h.wait("fail the active checkout's fetch", settled);
    assert!(h.workspace.repo(second).unwrap().issue.is_some());
    assert!(!h.workspace.daily.recheck_tags_after_fetch);
}

#[test]
fn expand_project_dir_opens_nested_folders_along_relative_path() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let repo = root.join("docs-repo");
    fs::create_dir_all(repo.join("部署运维/本地环境/configs")).unwrap();
    git(&repo, &["init", "-q"]);
    fs::write(repo.join("README.md"), "# Root\n").unwrap();
    fs::write(repo.join("部署运维/本地环境/configs/app.md"), "# Config\n").unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=GitHalo Tests",
            "-c",
            "user.email=githalo-test@example.invalid",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let _id = harness.add_repo(&repo, None);
    harness.wait("settle initial workspace", settled);

    harness
        .workspace
        .dispatch(Action::ShowPanel(Panel::ProjectFiles));
    harness
        .workspace
        .dispatch(Action::ExpandProjectDir(PathBuf::from(
            "部署运维/本地环境/configs",
        )));
    harness.wait("expand nested project directories", |ws| {
        settled(ws)
            && ws
                .tree
                .iter()
                .any(|row| row.path == Path::new("部署运维/本地环境/configs/app.md"))
    });

    for dir in ["部署运维", "部署运维/本地环境", "部署运维/本地环境/configs"] {
        assert!(
            harness
                .workspace
                .tree
                .iter()
                .any(|row| row.path == Path::new(dir) && row.is_dir && row.expanded),
            "expected expanded directory {dir} in tree"
        );
    }
}

#[test]
fn focus_fetch_with_interval_off_is_silent_full_and_repeatable() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let db_path = root.join("workspace.sqlite3");
    let parent = clone_worktree(&root, &remote, "parent", "base");
    let child = clone_worktree(&parent, &remote, "child", "base");
    let loose = clone_worktree(&root, &remote, "loose", "base");
    let hidden = clone_worktree(&root, &remote, "hidden", "base");
    for worktree in [&parent, &child, &loose, &hidden] {
        git(worktree, &["remote", "set-branches", "origin", "*"]);
        fs::write(worktree.join(".git/FETCH_HEAD"), b"preserve").unwrap();
    }
    git(&child, &["branch", "--no-track", "next", "base"]);
    git(&child, &["config", "branch.next.remote", "origin"]);
    git(&child, &["config", "branch.next.merge", "refs/heads/next"]);
    git(&hidden, &["switch", "-q", "--detach"]);
    git(&loose, &["branch", "--unset-upstream"]);
    let mut db = Registry::open(&db_path).unwrap();
    let group = db.create_group("hidden").unwrap();
    let parent_id = db.register(&parent, Some(group)).unwrap();
    let child_id = db
        .attach_nested_repos(parent_id, std::slice::from_ref(&child))
        .unwrap()[0];
    let hidden_id = db.register(&hidden, Some(group)).unwrap();
    db.register(&loose, None).unwrap();
    db.set_nested_expanded(parent_id, false).unwrap();
    db.set_group_expanded(Some(group), false).unwrap();
    drop(db);
    let mut h = Harness::open(&db_path);
    h.workspace.dispatch(Action::Select(parent_id));
    h.workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Off,
            scope: AutoFetchScope::ActiveRepo,
        }));
    h.wait("initial status", |ws| {
        settled(ws)
            && ws
                .repos
                .iter()
                .all(|r| r.has_status() && r.branch_summary.is_some())
    });
    let original = h.workspace.selected_commit.clone();
    for (tip, behind) in [(UPSTREAM, 1), (LOCAL, 2)] {
        git(&remote, &["update-ref", "refs/heads/next", tip]);
        assert!(h.workspace.reserve_focus_fetch());
        assert!(!h.workspace.reserve_focus_fetch());
        h.workspace.start_focus_fetch(&[hidden_id]);
        assert!(h.workspace.repo(parent_id).unwrap().is_auto_fetching());
        assert!(h.workspace.repo(hidden_id).unwrap().is_auto_fetching());
        assert!(!h.workspace.reserve_focus_fetch());
        h.workspace.check_due_auto_fetches();
        h.wait("apply all silent remote updates", |ws| {
            assert!(ws.batch_fetch_progress().is_none() && ws.message.is_none());
            assert!(ws.repos.iter().all(|r| !r.fetching));
            assert!(ws.repos.iter().filter(|r| r.is_auto_fetching()).count() <= 2);
            settled(ws)
                && !ws.focus_fetch_active()
                && ws
                    .repo(child_id)
                    .unwrap()
                    .repository_counts()
                    .is_some_and(|c| c.behind == behind)
        });
        assert_eq!(h.workspace.selected_commit, original);
        assert_eq!(h.workspace.selected, Some(parent_id));
        assert!(!h.workspace.daily.recheck_tags_after_fetch);
        assert!(!h.group(Some(group)).expanded);
        assert!(!h.workspace.nested[&parent_id].expanded);
        assert_eq!(
            h.workspace.repo(child_id).unwrap().counts.unwrap().behind,
            0
        );
        for worktree in [&parent, &child, &loose, &hidden] {
            assert_eq!(
                git(worktree, &["rev-parse", "refs/remotes/origin/next"]).trim(),
                tip
            );
            assert_eq!(git(worktree, &["rev-parse", "HEAD"]).trim(), BASE);
            assert_eq!(
                fs::read(worktree.join(".git/FETCH_HEAD")).unwrap(),
                b"preserve"
            );
        }
    }
}

#[test]
fn focus_fetch_yields_to_manual_batches_and_honors_cancellation() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    let repos =
        ["first", "second", "third"].map(|name| clone_worktree(&root, &remote, name, "base"));
    for path in &repos {
        h.add_repo(path, None);
    }
    h.wait("read initial status", settled);
    assert!(h.workspace.reserve_focus_fetch());
    h.workspace.dispatch(Action::FetchAllRepositories);
    assert!(!h.workspace.reserve_focus_fetch());
    h.workspace.dispatch(Action::CancelBatchFetch);
    assert!(!h.workspace.reserve_focus_fetch());
    h.wait("cancel manual batch", |ws| {
        settled(ws) && ws.batch_fetch_progress().is_none()
    });
    h.workspace.start_focus_fetch(&[]);
    assert!(!h.workspace.focus_fetch_active());
    assert!(h.workspace.reserve_focus_fetch());
    h.workspace.start_focus_fetch(&[]);
    assert_eq!(
        h.workspace
            .repos
            .iter()
            .filter(|r| r.is_auto_fetching())
            .count(),
        2
    );
    h.workspace.cancel_focus_fetch();
    assert!(!h.workspace.reserve_focus_fetch());
    h.wait("let cancelled foreground workers exit", |ws| {
        !ws.focus_fetch_active()
    });
    assert!(
        h.workspace
            .repos
            .iter()
            .all(|r| !h.workspace.auto_fetch_failed(r.target.id) && !r.is_auto_fetching())
    );
}

#[test]
fn auto_fetch_active_repo_silently_updates_refs_without_toast_or_spinner() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let repo = root.join("active-repo");
    successful_git(
        git_command(&root)
            .args(["clone", "--quiet", "--no-local", "--branch", "base"])
            .arg(githalo::platform::git_path(&remote))
            .arg(githalo::platform::git_path(&repo)),
    );
    let repo = repo.canonicalize().unwrap();

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let id = harness.add_repo(&repo, None);
    harness.wait("settle initial workspace reads", settled);
    // 借由单线程 SQLite FIFO 队列排空前面 apply_status 发出的 FetchTime 查询。
    let _ = harness.create_group("sync-1");
    while let Ok(u) = harness.updates.try_recv() {
        harness.workspace.apply(u);
    }
    assert!(harness.workspace.repo(id).unwrap().last_fetch.is_none());

    // 远端主分支推进一个提交并新增一条分支，同时确保未到间隔时不重复触发。
    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);
    git(
        &remote,
        &["update-ref", "refs/heads/feature/auto-sync", LOCAL],
    );

    harness
        .workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes5,
            scope: AutoFetchScope::ActiveRepo,
        }));
    let fetch_head = repo.join(".git/FETCH_HEAD");
    fs::write(&fetch_head, b"preserve manual fetch").unwrap();
    harness.workspace.set_auto_fetch_activity(false, false);
    harness.workspace.check_due_auto_fetches();
    assert!(!harness.workspace.repo(id).unwrap().is_auto_fetching());
    harness.workspace.set_auto_fetch_activity(false, true);
    harness.workspace.dispatch(Action::AutoFetchTick {
        reset_stale_backoff: false,
    });

    harness.wait("finish silent active auto-fetch", |ws| {
        settled(ws)
            && !ws.repo(id).unwrap().is_auto_fetching()
            && ws.repo(id).unwrap().counts == behind(1)
            && ws.repo(id).unwrap().last_fetch.is_some()
            && ws.daily.branches.as_ref().is_some_and(|snapshot| {
                snapshot
                    .remote_branches()
                    .iter()
                    .any(|b| b.name == "origin/feature/auto-sync")
            })
    });

    let row = harness.workspace.repo(id).unwrap();
    assert!(!row.fetching);
    assert!(!row.is_auto_fetching());
    assert_eq!(harness.workspace.message, None);

    assert_eq!(fs::read(fetch_head).unwrap(), b"preserve manual fetch");
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).trim(), BASE);
    // 未到 5 分钟间隔再次 tick，不应重复拉取。
    git(
        &remote,
        &["update-ref", "refs/heads/feature/not-due-yet", UPSTREAM],
    );
    harness.workspace.dispatch(Action::AutoFetchTick {
        reset_stale_backoff: false,
    });
    assert!(!harness.workspace.repo(id).unwrap().is_auto_fetching());
    while let Ok(u) = harness.updates.try_recv() {
        harness.workspace.apply(u);
    }
    let probe = git_command(&repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            "refs/remotes/origin/feature/not-due-yet",
        ])
        .output()
        .unwrap();
    assert!(!probe.status.success());
}

#[test]
fn auto_fetch_failure_stays_completely_silent_and_backs_off() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let repo = clone_worktree(&root, &remote, "offline-repo", "base");

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let id = harness.add_repo(&repo, None);
    harness.wait("settle initial workspace reads", settled);
    let _ = harness.create_group("sync-2");
    while let Ok(u) = harness.updates.try_recv() {
        harness.workspace.apply(u);
    }

    // 删除远端模拟断网/远端不可达，验证静默失败不弹 Toast、不标红且进入退避期。
    fs::remove_dir_all(&remote).unwrap();

    harness
        .workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes5,
            scope: AutoFetchScope::ActiveRepo,
        }));
    harness.workspace.dispatch(Action::AutoFetchTick {
        reset_stale_backoff: false,
    });
    assert!(harness.workspace.repo(id).unwrap().is_auto_fetching());

    let first = harness.receive("finish silent auto-fetch failure", Instant::now() + WAIT);
    harness.workspace.apply(first);
    harness.wait("settle failed auto-fetch", |ws| {
        settled(ws) && !ws.repo(id).unwrap().is_auto_fetching()
    });

    let row = harness.workspace.repo(id).unwrap();
    assert_eq!(harness.workspace.message, None);
    assert_eq!(row.issue, None);
    assert!(!row.historical);
    assert!(row.last_fetch.is_none());
    assert!(!row.fetching);

    assert!(harness.workspace.auto_fetch_failed(id));
    harness.workspace.set_auto_fetch_activity(false, false);
    harness.workspace.set_auto_fetch_activity(true, false);
    harness
        .workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes5,
            scope: AutoFetchScope::ActiveAndAllTopLevel,
        }));
    // 处于指数退避期内，再次 tick 不应立即重试。
    harness.workspace.dispatch(Action::AutoFetchTick {
        reset_stale_backoff: false,
    });
    assert!(!harness.workspace.repo(id).unwrap().is_auto_fetching());
}

#[test]
fn auto_fetch_visible_and_all_scopes_handle_collapsed_ungrouped_and_nested_repos() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let active_repo = clone_worktree(&root, &remote, "active-repo", "base");
    let visible_top = clone_worktree(&root, &remote, "visible-top", "base");
    let nested_child = clone_worktree(&visible_top, &remote, "nested-child", "base");
    let collapsed_repo = clone_worktree(&root, &remote, "collapsed-repo", "base");

    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let expanded_group = harness.create_group("Expanded");
    let collapsed_group = harness.create_group("Collapsed");
    let active_id = harness.add_repo(&active_repo, Some(expanded_group));
    let visible_top_id = harness.add_repo(&visible_top, Some(expanded_group));
    let collapsed_id = harness.add_repo(&collapsed_repo, Some(collapsed_group));
    let ungrouped = clone_worktree(&root, &remote, "ungrouped", "base");
    // Use ordinary all-branch refspecs so a mistaken full fetch would be observable.
    for repo in [&nested_child, &ungrouped] {
        git(repo, &["remote", "set-branches", "origin", "*"]);
    }
    let ungrouped_id = harness.add_repo(&ungrouped, None);
    if harness.group(None).expanded {
        harness.workspace.dispatch(Action::ToggleGroup(None));
    }
    harness.wait("settle top-level repos", settled);

    harness.workspace.dispatch(Action::AdoptNested {
        parent: visible_top_id,
        paths: vec![nested_child.clone()],
        mode: NestedAdoptMode::UnderParent,
    });
    harness.wait("adopt nested child under visible_top", |ws| {
        settled(ws)
            && ws
                .nested
                .get(&visible_top_id)
                .is_some_and(|n| n.children.len() == 1)
    });
    let child_id = harness.workspace.nested[&visible_top_id].children[0];
    if !harness.workspace.nested[&visible_top_id].expanded {
        harness
            .workspace
            .dispatch(Action::ToggleNested(visible_top_id));
    }
    harness
        .workspace
        .dispatch(Action::ToggleGroup(Some(collapsed_group)));
    assert!(!harness.group(Some(collapsed_group)).expanded);

    harness.workspace.dispatch(Action::Select(active_id));
    harness.wait("settle selected active repo and nested child", |ws| {
        settled(ws)
            && ws.selected == Some(active_id)
            && ws.repo(active_id).is_some_and(|r| r.has_status())
            && ws.repo(visible_top_id).is_some_and(|r| r.has_status())
            && ws.repo(child_id).is_some_and(|r| r.has_status())
    });
    let _ = harness.create_group("sync-3");
    while let Ok(u) = harness.updates.try_recv() {
        harness.workspace.apply(u);
    }

    // 远端推进提交：仅当前仓和已展开顶层仓应静默同步，子仓与折叠组均应被跳过。
    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);

    harness
        .workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes5,
            scope: AutoFetchScope::ActiveAndVisibleTopLevel,
        }));
    harness.workspace.dispatch(Action::AutoFetchTick {
        reset_stale_backoff: false,
    });

    harness.wait(
        "finish auto-fetch for active and visible top-level repos",
        |ws| {
            settled(ws)
                && !ws.repo(active_id).unwrap().is_auto_fetching()
                && !ws.repo(visible_top_id).unwrap().is_auto_fetching()
                && ws.repo(active_id).unwrap().counts == behind(1)
                && ws.repo(visible_top_id).unwrap().counts == behind(1)
                && ws.repo(active_id).unwrap().last_fetch.is_some()
                && ws.repo(visible_top_id).unwrap().last_fetch.is_some()
        },
    );
    while let Ok(u) = harness.updates.try_recv() {
        harness.workspace.apply(u);
    }

    assert_eq!(harness.workspace.message, None);
    let child_row = harness.workspace.repo(child_id).unwrap();
    assert!(!child_row.is_auto_fetching());
    assert!(child_row.last_fetch.is_none());
    assert_eq!(child_row.counts, behind(0));
    assert_eq!(
        git(&nested_child, &["rev-parse", "refs/remotes/origin/base"]).trim(),
        BASE
    );

    let collapsed_row = harness.workspace.repo(collapsed_id).unwrap();
    assert!(!collapsed_row.is_auto_fetching());
    assert!(collapsed_row.last_fetch.is_none());
    assert_eq!(collapsed_row.counts, behind(0));
    assert_eq!(
        git(&collapsed_repo, &["rev-parse", "refs/remotes/origin/base"]).trim(),
        BASE
    );
    assert_eq!(harness.workspace.auto_fetch_scope_count(), 2);
    assert_eq!(
        harness.workspace.repo(ungrouped_id).unwrap().last_fetch,
        None
    );
    // Simulate another client fetching this ref while GitHalo is inactive.
    // Our fetch will be a no-op but the old sidebar count must still change.
    git(&ungrouped, &["fetch", "--quiet", "origin", "base"]);
    assert_eq!(
        git(&ungrouped, &["rev-parse", "refs/remotes/origin/base"]).trim(),
        UPSTREAM
    );
    assert_eq!(
        harness.workspace.repo(ungrouped_id).unwrap().counts,
        behind(0)
    );
    let head = ungrouped.join(".git/FETCH_HEAD");
    fs::write(&head, b"do not replace").unwrap();
    git(&remote, &["update-ref", "refs/heads/unrelated", UPSTREAM]);
    harness.workspace.set_auto_fetch_activity(false, true);
    harness
        .workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes5,
            scope: AutoFetchScope::ActiveAndAllTopLevel,
        }));
    assert_eq!(harness.workspace.auto_fetch_scope_count(), 4);
    harness.workspace.check_due_auto_fetches();
    harness.wait("fetch both collapsed groups in the background", |ws| {
        settled(ws)
            && [collapsed_id, ungrouped_id].iter().all(|&id| {
                ws.repo(id).is_some_and(|r| {
                    !r.is_auto_fetching() && r.counts == behind(1) && r.last_fetch.is_some()
                })
            })
    });
    assert_eq!(harness.workspace.selected, Some(active_id));
    assert_eq!(harness.workspace.message, None);
    assert!(!harness.group(None).expanded);
    assert!(!harness.group(Some(collapsed_group)).expanded);
    assert_eq!(fs::read(head).unwrap(), b"do not replace");
    assert!(git(&ungrouped, &["branch", "-r", "--list", "origin/unrelated"]).is_empty());
    assert_eq!(
        git(&nested_child, &["rev-parse", "refs/remotes/origin/base"]).trim(),
        BASE
    );
    harness.workspace.dispatch(Action::Select(child_id));
    harness.workspace.check_due_auto_fetches();
    harness.wait("the selected child gets a full fetch", |ws| {
        settled(ws)
            && ws
                .repo(child_id)
                .is_some_and(|r| r.last_fetch.is_some() && r.counts == behind(1))
    });
    assert_eq!(harness.workspace.auto_fetch_scope_count(), 5);
    assert_eq!(
        git(
            &nested_child,
            &["rev-parse", "refs/remotes/origin/unrelated"]
        )
        .trim(),
        UPSTREAM
    );
}

#[test]
fn auto_fetch_shared_worktrees_only_credit_the_checked_upstream() {
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let active = clone_worktree(&root, &remote, "independent", "base");
    let first = clone_worktree(&root, &remote, "primary", "base");
    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let active_id = harness.add_repo(&active, None);
    let first_id = harness.add_repo(&first, None);
    git(&first, &["remote", "set-branches", "origin", "*"]);
    git(&first, &["fetch", "--quiet", "origin"]);
    let mut linked_ids = vec![];
    for (branch, upstream) in [("same", "base"), ("other", "upstream")] {
        let path = root.join(branch);
        successful_git(
            git_command(&first)
                .args(["worktree", "add", "--quiet", "-b", branch])
                .arg(githalo::platform::git_path(&path))
                .arg("base"),
        );
        git(
            &path,
            &["branch", "--set-upstream-to", &format!("origin/{upstream}")],
        );
        linked_ids.push(harness.add_repo(&path, None));
    }
    harness.workspace.dispatch(Action::Select(active_id));
    harness.wait("load all worktrees", settled);
    harness.create_group("sync");
    let ws = &mut harness.workspace;
    ws.dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
        interval: AutoFetchInterval::Minutes10,
        scope: AutoFetchScope::ActiveAndAllTopLevel,
    }));
    ws.check_due_auto_fetches();
    assert!(ws.repo(first_id).unwrap().is_auto_fetching());
    assert!(!ws.repo(linked_ids[0]).unwrap().is_auto_fetching());
    assert!(!ws.repo(linked_ids[1]).unwrap().is_auto_fetching());
    harness.wait("record the shared reference only", |ws| {
        ws.repos.iter().all(|r| !r.is_auto_fetching())
            && ws.repo(linked_ids[0]).unwrap().last_fetch.is_some()
    });
    assert_eq!(
        harness.workspace.repo(linked_ids[1]).unwrap().last_fetch,
        None
    );
    harness.workspace.check_due_auto_fetches();
    assert!(
        harness
            .workspace
            .repo(linked_ids[1])
            .unwrap()
            .is_auto_fetching()
    );
    harness.wait("check the other upstream on the next pass", |ws| {
        ws.repo(linked_ids[1]).unwrap().last_fetch.is_some()
    });
}

#[cfg(unix)]
fn prepare_git_wrapper(path: &Path) {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    // A parallel fork can briefly inherit the writer before exec closes it.
    // Wait only for the fixture to become executable, never retry Git operations.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Command::new(path).arg("--version").output() {
            Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            result => {
                let output = result.expect("execute test Git wrapper");
                assert!(output.status.success(), "{output:?}");
                return;
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn stalled_recovery_summary_cannot_hide_an_available_worktree() {
    use githalo::git_env::set_test_repo_override;
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_test_repo_override(&self.0, None);
        }
    }
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let db = root.join("board.sqlite3");
    let first = clone_worktree(&root, Path::new(BUNDLE), "active", "base");
    let second = root.join("rebuilt");
    let mut registry = Registry::open(&db).unwrap();
    let active = registry.register(&first, None).unwrap();
    let other = registry.register(&second, None).unwrap();
    drop(registry);
    let mut h = Harness::open(&db);
    h.wait("report a missing secondary worktree", |ws| {
        settled(ws) && ws.repo(other).unwrap().unavailable()
    });
    assert_eq!(h.workspace.selected, Some(active));
    clone_worktree(&root, Path::new(BUNDLE), "rebuilt", "local");
    let script = root.join("slow-summary");
    fs::write(
        &script,
        r#"#!/bin/sh
case " $* " in
  *" --get-regexp "*) if mkdir "$0.seen" 2>/dev/null; then sleep 30; fi ;;
esac
exec git "$@"
"#,
    )
    .unwrap();
    prepare_git_wrapper(&script);
    let _guard = Restore(second.clone());
    set_test_repo_override(&second, Some(&script));
    h.workspace.dispatch(Action::RefreshActive);
    h.wait("recover despite a stalled branch summary", |ws| {
        let row = ws.repo(other).unwrap();
        !row.loading && !row.unavailable() && !row.summary_pending()
    });
    let row = h.workspace.repo(other).unwrap();
    assert!(root.join("slow-summary.seen").is_dir());
    assert_eq!(row.branch, "local");
    assert!(row.branch_summary.is_some() && !row.summary_failed);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
}

#[cfg(unix)]
#[test]
fn stalled_local_git_releases_its_row_and_keeps_other_tabs_usable() {
    use githalo::git_env::set_test_repo_override;
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_test_repo_override(&self.0, None);
        }
    }
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "offline", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "online", "base");
    let db = root.join("registry.sqlite3");
    let mut registry = Registry::open(&db).unwrap();
    let blocked = registry.register(&a, None).unwrap();
    let healthy = registry.register(&b, None).unwrap();
    drop(registry);
    let wrapper = root.join("slow-git");
    fs::write(
        &wrapper,
        "#!/bin/sh\n[ \"$1\" = --version ] && exit 0\nsleep 30\n",
    )
    .unwrap();
    prepare_git_wrapper(&wrapper);
    let guard = Restore(a.clone());
    set_test_repo_override(&a, Some(&wrapper));
    let mut h = Harness::open(&db);
    assert_eq!(h.workspace.selected, Some(blocked));
    h.workspace.dispatch(Action::Select(healthy));
    h.wait("read the other tab without waiting for the stall", |ws| {
        ws.selected_commit.as_deref() == Some(BASE) && ws.daily.branches.is_some()
    });
    assert!(h.workspace.repo(blocked).unwrap().loading);
    h.wait("finish the stalled status with an error", |ws| {
        ws.repo(blocked).unwrap().unavailable()
    });
    let row = h.workspace.repo(blocked).unwrap();
    assert!(!row.loading && !row.summary_pending());
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    drop(guard);
    h.workspace.dispatch(Action::Select(blocked));
    h.wait("retry the restored command", |ws| {
        settled(ws) && ws.selected_commit.as_deref() == Some(LOCAL)
    });
    assert!(!h.workspace.active_repo_unavailable());
    assert!(h.workspace.daily.error.is_none());
}

#[cfg(unix)]
#[test]
fn auto_fetch_pauses_queue_and_yields_to_manual_fetch_during_slow_network() {
    use githalo::git_env::{probe_git_executable, set_test_repo_override};

    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_test_repo_override(&self.0, None);
        }
    }

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let mut harness = Harness::open(&root.join("workspace.sqlite3"));
    let repos =
        ["active", "running", "queued"].map(|name| clone_worktree(&root, &remote, name, "base"));
    let [active, running, queued] = repos.each_ref().map(|repo| harness.add_repo(repo, None));
    harness.workspace.dispatch(Action::Select(active));
    harness.wait("settle the foreground repository", settled);
    harness.create_group("sync");
    git(&remote, &["update-ref", "refs/heads/base", UPSTREAM]);

    // Stall only the automatic network command. The manual request needs
    // the same shared directory and must not inherit the noninteractive mode.
    let marker = root.join("started");
    let real_git = probe_git_executable("").unwrap().executable;
    let wrapper = root.join("git");
    fs::write(
        &wrapper,
        format!(
            r#"#!/bin/sh
case " $* " in
  *" credential.interactive=false "*" fetch "*)
    test "$GCM_INTERACTIVE" = Never && test "$GIT_TERMINAL_PROMPT" = 0 || exit 2
    touch '{}'
    sleep 25
    ;;
esac
exec '{}' "$@"
"#,
            marker.display(),
            real_git.display()
        ),
    )
    .unwrap();
    prepare_git_wrapper(&wrapper);
    let _guard = Restore(repos[0].clone());
    set_test_repo_override(&repos[0], Some(&wrapper));
    harness
        .workspace
        .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes5,
            scope: AutoFetchScope::ActiveAndAllTopLevel,
        }));
    harness.workspace.check_due_auto_fetches();
    assert!(harness.workspace.repo(active).unwrap().is_auto_fetching());
    assert!(harness.workspace.repo(running).unwrap().is_auto_fetching());
    assert!(!harness.workspace.repo(queued).unwrap().is_auto_fetching());
    harness.workspace.set_auto_fetch_activity(false, false);
    let deadline = Instant::now() + WAIT;
    while !marker.exists() {
        assert!(
            Instant::now() < deadline,
            "automatic Git did not use noninteractive credentials"
        );
        thread::sleep(Duration::from_millis(10));
    }
    harness.workspace.dispatch(Action::FetchRepo(active));
    harness.wait(
        "manual fetch preempts the automatic fetch, other job drains",
        |ws| {
            settled(ws)
                && [active, running].iter().all(|&id| {
                    ws.repo(id).is_some_and(|r| {
                        !r.is_auto_fetching() && !r.fetching && r.counts == behind(1)
                    })
                })
        },
    );
    assert!(!harness.workspace.auto_fetch_failed(active));
    assert!(!harness.workspace.repo(queued).unwrap().is_auto_fetching());
    assert_eq!(harness.workspace.repo(queued).unwrap().last_fetch, None);
    assert_eq!(
        git(&repos[2], &["rev-parse", "refs/remotes/origin/base"]).trim(),
        BASE
    );
    harness.workspace.set_auto_fetch_activity(true, false);
    harness.workspace.check_due_auto_fetches();
    harness.wait("resume only the outstanding job", |ws| {
        settled(ws)
            && ws
                .repo(queued)
                .is_some_and(|r| r.last_fetch.is_some() && r.counts == behind(1))
    });
}

#[cfg(unix)]
#[test]
fn per_repo_git_path_override_isolates_and_inherits_across_subrepos() {
    use githalo::git_env::{
        effective_override_for, probe_git_executable, resolve_git_executable,
        set_test_repo_override,
    };
    use githalo::worktree::{SyncStatus, WorktreeTarget};

    struct OverrideGuard(PathBuf);
    impl Drop for OverrideGuard {
        fn drop(&mut self) {
            set_test_repo_override(&self.0, None);
        }
    }

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let repo_a = clone_worktree(&root, &remote, "repo-a", "base");
    let sub_pkg = clone_worktree(&repo_a, &remote, "sub-pkg", "base");
    let repo_b = clone_worktree(&root, &remote, "repo-b", "base");

    let real_git = probe_git_executable("").unwrap().executable;
    let marker_a = root.join("invoked-a.log");
    let wrapper_dir = root.join("custom-git/bin");
    fs::create_dir_all(&wrapper_dir).unwrap();
    let wrapper = wrapper_dir.join("git");
    let script = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        marker_a.display(),
        real_git.display(),
    );
    fs::write(&wrapper, script).unwrap();
    prepare_git_wrapper(&wrapper);
    fs::remove_file(&marker_a).unwrap(); // Discard the --version probe.

    // 目录自动探测（传安装根目录而非具体二进制）也能解析到 custom-git/bin/git。
    let resolved = resolve_git_executable(root.join("custom-git").to_str().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(resolved, wrapper);

    let _guard = OverrideGuard(repo_a.clone());
    set_test_repo_override(&repo_a, Some(&resolved));

    // 父仓本身命中直接覆盖，子仓自动继承父仓配置。
    let parent_eff = effective_override_for(&repo_a).unwrap();
    assert!(!parent_eff.inherited);
    let child_eff = effective_override_for(&sub_pkg).unwrap();
    assert!(child_eff.inherited);
    assert!(effective_override_for(&repo_b).is_none());

    let snap_a = githalo::git::read_sync(&WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: repo_a.clone(),
        path_revision: 1,
    });
    assert!(
        matches!(snap_a.status, SyncStatus::Branch { .. }),
        "parent repository status: {:?}",
        snap_a.status
    );
    assert!(marker_a.exists());

    fs::remove_file(&marker_a).unwrap();
    let snap_sub = githalo::git::read_sync(&WorktreeTarget {
        id: WorktreeId::new(2).unwrap(),
        root: sub_pkg.clone(),
        path_revision: 1,
    });
    assert!(
        matches!(snap_sub.status, SyncStatus::Branch { .. }),
        "nested repository status: {:?}",
        snap_sub.status
    );
    assert!(marker_a.exists());

    // 未配置的独立仓库 repo_b 绝不触发 repo_a 的包装脚本。
    fs::remove_file(&marker_a).unwrap();
    let snap_b = githalo::git::read_sync(&WorktreeTarget {
        id: WorktreeId::new(3).unwrap(),
        root: repo_b.clone(),
        path_revision: 1,
    });
    assert!(
        matches!(snap_b.status, SyncStatus::Branch { .. }),
        "independent repository status: {:?}",
        snap_b.status
    );
    assert!(!marker_a.exists());
}

#[test]
fn cached_history_patch_is_scoped_by_options_and_worktree() {
    let d = tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let first = clone_worktree(&root, Path::new(BUNDLE), "first", "local");
    let second = clone_worktree(&root, Path::new(BUNDLE), "second", "upstream");
    let mut h = Harness::open(&root.join("board.sqlite3"));
    let id = h.add_repo(&first, None);
    let other = h.add_repo(&second, None);
    h.wait("first history", settled);
    h.open_main_diff(id, LOCAL);
    let saved = h.workspace.diff.clone().unwrap();
    h.workspace.dispatch(Action::CloseDiff);
    h.workspace.dispatch(Action::SelectFile(MAIN_FILE.into()));
    assert!(!h.workspace.diff_loading);
    assert!(std::sync::Arc::ptr_eq(
        &saved,
        h.workspace.diff.as_ref().unwrap()
    ));
    h.workspace.dispatch(Action::SetDiffIgnoreWhitespace(true));
    assert!(h.workspace.diff_loading);
    h.workspace.dispatch(Action::Select(other));
    h.wait("second history", settled);
    h.open_main_diff(other, UPSTREAM);
    assert!(!std::sync::Arc::ptr_eq(
        &saved,
        h.workspace.diff.as_ref().unwrap()
    ));
    assert!(h.workspace.diff.as_ref().unwrap().contains("ffmpeg_next"));
}

#[test]
fn project_ignore_refresh_is_scoped_and_preserves_open_files_and_tree_selection() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let first = clone_worktree(&root, Path::new(BUNDLE), "first", "base");
    let second = clone_worktree(&root, Path::new(BUNDLE), "second", "base");
    let config = Path::new(".env");
    for repo in [&first, &second] {
        fs::create_dir(repo.join("output")).unwrap();
        fs::write(repo.join("output/generated.log"), "generated").unwrap();
        fs::write(repo.join(config), "local setting").unwrap();
    }
    fs::write(first.join(".gitignore"), "output/\n.env\n").unwrap();
    fs::write(second.join(".gitignore"), "").unwrap();
    let mut h = Harness::open(&root.join("board.sqlite3"));
    let a = h.add_repo(&first, None);
    let b = h.add_repo(&second, None);
    h.workspace.dispatch(Action::Select(a));
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("load root", |w| {
        !w.tree_loading && has_tree_entry(w, ".env")
    });
    let version = h.workspace.tree_version;
    let rows: Vec<_> = (0..h.workspace.tree.len()).collect();
    h.workspace.request_project_ignores(&rows);
    assert!(!h.workspace.project_path_ignored(config));
    h.wait("decorate root", |w| {
        w.project_path_ignored(config) && w.project_path_ignored(Path::new("output"))
    });
    assert_eq!(h.workspace.tree_version, version);
    assert!(!h.workspace.needs_project_ignore(config));
    assert!(!h.workspace.needs_project_ignore(Path::new(".gitignore")));
    h.workspace.dispatch(Action::ToggleDir("output".into()));
    h.wait("expand ignored directory", |w| {
        has_tree_entry(w, "output/generated.log")
    });
    let path = Path::new("output/generated.log");
    h.workspace.dispatch(Action::OpenProjectFile(path.into()));
    h.wait("editor has its own lookup", |w| {
        w.project_path_ignored(path)
            && w.open_project_files
                .iter()
                .any(|f| f.path == path && f.content.is_some())
    });
    let revision = h.workspace.open_project_files[0].revision;
    h.workspace.dispatch(Action::ToggleDir("output".into()));
    assert!(!has_tree_entry(&h.workspace, "output/generated.log"));
    assert!(h.workspace.project_path_ignored(path));
    fs::write(first.join(".gitignore"), ".env\n").unwrap();
    h.workspace.dispatch(Action::ReloadProjectTree);
    assert!(h.workspace.project_path_ignored(path));
    h.wait("release ignored file", |w| {
        !w.tree_loading
            && !w.project_path_ignored(path)
            && !w.project_path_ignored(Path::new("output"))
    });
    assert_eq!(h.workspace.open_project_files[0].revision, revision);
    assert_eq!(h.workspace.active_project_file.as_deref(), Some(path));
    assert!(h.workspace.project_path_ignored(config));
    git(&first, &["add", "-f", "--", ".env"]);
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.wait("indexed file wins", |w| {
        !w.project_path_ignored(config) && w.project_git_status.contains_key(config)
    });
    git(&first, &["restore", "--staged", "--", ".env"]);
    h.workspace.dispatch(Action::RefreshActive);
    h.wait("index is re-read", |w| w.project_path_ignored(config));
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.workspace.dispatch(Action::Select(b));
    h.workspace.dispatch(Action::Select(a));
    h.workspace.dispatch(Action::Select(b));
    assert!(!h.workspace.project_path_ignored(config));
    h.wait("second root", |w| has_tree_entry(w, ".env"));
    h.workspace.request_project_ignores(&rows);
    h.wait("second state", |w| {
        w.project_git_status.contains_key(config)
    });
    assert!(!h.workspace.project_path_ignored(config));
    assert!(h.workspace.open_project_files.is_empty());
}

#[test]
fn project_tree_keeps_rows_until_one_batch_and_respects_intervening_collapse() {
    let d = tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "folders", "local");
    let mut h = Harness::open(&root.join("board.sqlite3"));
    h.add_repo(&repo, None);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("list root", |w| !w.tree_loading);
    h.workspace.dispatch(Action::ToggleDir("src".into()));
    h.wait("list src", |w| {
        !w.tree_loading && has_tree_entry(w, MAIN_FILE)
    });
    let version = h.workspace.tree_version;
    fs::write(repo.join("src/new-file.rs"), "test").unwrap();
    h.workspace.dispatch(Action::ShowPanel(Panel::Repositories));
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    assert!(has_tree_entry(&h.workspace, MAIN_FILE));
    h.wait("refresh folder", |w| !w.tree_loading);
    assert_eq!(h.workspace.tree_version, version + 1);
    assert!(has_tree_entry(&h.workspace, "src/new-file.rs"));
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.workspace.dispatch(Action::ToggleDir("src".into()));
    h.wait("keep collapsed", |w| !w.tree_loading);
    assert!(!has_tree_entry(&h.workspace, MAIN_FILE));
}

#[cfg(feature = "desktop")]
#[test]
fn image_diff_uses_the_net_range_and_distinguishes_index_from_disk() {
    use githalo::{
        image_diff::Request,
        staging::{self, DiffSide},
    };
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "pictures", "local");
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "user.name", "Test"]);
    let name = "a picture.PNG";
    let picture = |width: u32| {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(
                &vec![42; width as usize * 4],
                width,
                1,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        fs::write(repo.join(name), bytes).unwrap();
    };
    for i in 1..=3 {
        picture(i);
        git(&repo, &["add", "--", name]);
        git(&repo, &["commit", "-qm", "test picture"]);
    }
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("initial image commit", settled);
    let oids: Vec<_> = h
        .workspace
        .commits
        .iter()
        .take(3)
        .map(|c| c.oid.clone())
        .collect();
    let load = |h: &mut Harness, count: usize| {
        h.workspace.dispatch(Action::SelectCommits {
            oids: oids[..count].to_vec(),
            primary: Some(oids[0].clone()),
            anchor: None,
        });
        h.wait("read range", |w| !w.changes_loading);
        h.workspace.dispatch(Action::SelectFile(name.into()));
        assert!(h.workspace.diff.is_none() && !h.workspace.diff_loading);
        let request = h.workspace.image_diff.clone().unwrap();
        h.workspace.dispatch(Action::CloseDiff);
        assert!(h.workspace.image_diff.is_none());
        request
    };
    let single = load(&mut h, 1);
    assert_eq!(single.before.unwrap().load(&repo).unwrap().width, 2);
    assert_eq!(single.after.unwrap().load(&repo).unwrap().width, 3);
    let pair = load(&mut h, 2);
    assert_eq!(pair.before.unwrap().load(&repo).unwrap().width, 1);
    assert_eq!(pair.after.unwrap().load(&repo).unwrap().width, 3);
    assert!(load(&mut h, 3).before.is_none());
    picture(4);
    git(&repo, &["add", "--", name]);
    picture(5);
    let snapshot = staging::changes(h.workspace.active_target().unwrap()).unwrap();
    let staged = staging::diff(&snapshot, DiffSide::Staged, &snapshot.staged[0]).unwrap();
    let unstaged = staging::diff(&snapshot, DiffSide::Unstaged, &snapshot.unstaged[0]).unwrap();
    for (d, b, a) in [(&staged, 3, 4), (&unstaged, 4, 5)] {
        let request = Request::working(d, 1).unwrap();
        assert_eq!(request.before.unwrap().load(&repo).unwrap().width, b);
        assert_eq!(request.after.unwrap().load(&repo).unwrap().width, a);
    }
}

#[cfg(feature = "desktop")]
#[test]
fn project_images_are_read_only_and_refresh_does_not_reuse_a_closed_tab() {
    use githalo::project_files::ProjectFileContent;
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "viewer", "local");
    let path = PathBuf::from("src/snapshot.PNG");
    let pointer = "version https://git-lfs.github.com/spec/v1\n";
    fs::write(repo.join(&path), pointer).unwrap();
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("open project", settled);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.workspace.dispatch(Action::OpenProjectFile(path.clone()));
    let image_revision = |w: &Workspace| {
        let file = &w.open_project_files[0];
        assert_eq!(w.active_project_file.as_deref(), Some(path.as_path()));
        assert!(!file.loading && file.error.is_none());
        assert_eq!(file.content, Some(ProjectFileContent::Image));
        file.revision
    };
    let first = image_revision(&h.workspace);
    h.workspace.dispatch(Action::SaveProjectFile {
        path: path.clone(),
        content: "should not write".into(),
    });
    h.workspace.dispatch(Action::OpenProjectFile(path.clone()));
    assert_eq!(image_revision(&h.workspace), first);
    h.workspace
        .dispatch(Action::ReloadProjectFile(path.clone()));
    let fresh = image_revision(&h.workspace);
    assert!(fresh > first);
    h.workspace.dispatch(Action::CloseProjectFile(path.clone()));
    h.workspace.dispatch(Action::OpenProjectFile(path.clone()));
    assert!(image_revision(&h.workspace) > fresh);
    let text = path.with_extension("txt");
    h.workspace.dispatch(Action::RenameProjectEntry {
        from: path.clone(),
        to: text.clone(),
    });
    h.wait("image renamed to a text file",|w| w.active_project_file.as_ref()==Some(&text)
        && matches!(&w.open_project_files[0].content,Some(ProjectFileContent::Text{ content,..}) if content==pointer));
    h.workspace.dispatch(Action::RenameProjectEntry {
        from: text,
        to: path.clone(),
    });
    h.wait("restore image preview", |w| {
        w.active_project_file.as_ref() == Some(&path)
    });
    assert!(image_revision(&h.workspace) > fresh);
    assert_eq!(fs::read_to_string(repo.join(&path)).unwrap(), pointer);
}

#[test]
fn cross_history_merges_requests_by_registration_and_previews_without_writes() {
    use githalo::cross_history::{Query, Results, files, patch};
    use githalo::worktree::WorktreeTarget;
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicBool;
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "one", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "two", "upstream");
    let target = |i, root| WorktreeTarget {
        id: WorktreeId::new(i).unwrap(),
        root,
        path_revision: 1,
    };
    let targets = vec![
        target(1, a.clone()),
        target(2, b.clone()),
        target(1, a.clone()),
        target(3, root.join("does-not-exist")),
    ];
    let cancel = AtomicBool::new(false);
    let query = |word: &str| Query::parse("2000-01-01", "2099-12-31", word).unwrap();
    let result = Results::default().search(targets.clone(), query(""), 100, &cancel);
    assert_eq!(result.failures.len(), 1, "{:?}", result.failures);
    assert!(
        result
            .hits
            .windows(2)
            .all(|w| w[0].timestamp >= w[1].timestamp)
    );
    assert_eq!(result.hits.iter().filter(|h| h.oid == LOCAL).count(), 1);
    let item = result.hits.iter().find(|h| h.oid == LOCAL).unwrap();
    let day = &item.time[..10];
    let q = Query::parse(day, day, &LOCAL[..12]).unwrap();
    let hits = Results::default().search(targets.clone(), q, 10, &cancel);
    // A single-branch clone from the fixture bundle can contain objects
    // that are not on any of its branches. ID lookup searches the local store.
    let expected: BTreeSet<_> = targets[..2]
        .iter()
        .filter(|t| {
            git_command(&t.root)
                .args(["cat-file", "-e", LOCAL])
                .output()
                .unwrap()
                .status
                .success()
        })
        .map(|t| t.id)
        .collect();
    assert_eq!(hits.hash_count, expected.len());
    assert_eq!(hits.hits.len(), expected.len());
    assert!(hits.hits.iter().all(|h| h.oid == LOCAL));
    assert_eq!(
        hits.hits
            .iter()
            .map(|h| h.target.id)
            .collect::<BTreeSet<_>>(),
        expected
    );
    let list = files(item, &cancel).unwrap();
    assert!(!list.is_empty());
    let lines = patch(item, &list[0], &cancel).unwrap();
    assert!(lines.iter().any(|s| s.starts_with("diff --git")));
    let words = Results::default().search(targets.clone(), query("FEAT: FFMPEG"), 50, &cancel);
    assert_eq!(words.hits.len(), 1);
    assert_eq!(words.hits[0].oid, UPSTREAM);
    let limited = Results::default().search(targets.clone(), query(""), 1, &cancel);
    assert!(limited.limited);
    assert_eq!(limited.hits.len(), 1);
    let none = Results::default().search(targets.clone(), query("unmatched xyz"), 20, &cancel);
    assert!(none.hits.is_empty());
    assert!(Query::parse("2026-01-02", "2026-01-01", "").is_err());
    assert!(Query::parse("2026-01-01", "2026-01-02", &"a".repeat(513)).is_err());
    assert!(
        Results::default()
            .search(targets, query(""), 100, &AtomicBool::new(true))
            .hits
            .is_empty()
    );
    assert!(git(&a, &["status", "--porcelain"]).is_empty());
    assert!(git(&b, &["status", "--porcelain"]).is_empty());
}

#[test]
fn tab_restore_preserves_view_but_never_grants_a_write_from_cached_rows() {
    use githalo::{staging::DiffSide, workspace::DailyAction};
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "one", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "two", "upstream");
    let db = root.join("workspace.sqlite3");
    let mut registry = Registry::open(&db).unwrap();
    let one = registry.register(&a, None).unwrap();
    let two = registry.register(&b, None).unwrap();
    drop(registry);
    fs::write(a.join(MAIN_FILE), "first edit\n").unwrap();
    let mut h = Harness::open(&db);
    h.workspace.dispatch(Action::ShowPanel(Panel::Commit));
    h.wait("commit files", settled);
    let a_target = h.workspace.repo(one).unwrap().target.clone();
    let b_target = h.workspace.repo(two).unwrap().target.clone();
    let snapshot = h.workspace.daily.changes.clone().unwrap();
    h.workspace.dispatch(Action::Daily(DailyAction::OpenChange {
        snapshot: snapshot.clone(),
        side: DiffSide::Unstaged,
        path: MAIN_FILE.into(),
    }));
    h.wait("first diff", settled);
    assert!(h.workspace.daily.diff.is_some());
    h.workspace
        .activate_tab(Some(&b_target), Panel::Repositories, None, None, 200);
    assert!(h.workspace.daily.display_changes().is_none());
    fs::write(a.join(MAIN_FILE), "second edit\n").unwrap();
    h.workspace.activate_tab(
        Some(&a_target),
        Panel::Commit,
        Some("HEAD".into()),
        None,
        200,
    );
    assert!(h.workspace.daily.awaiting_validation());
    assert!(
        h.workspace
            .daily
            .display_diff()
            .unwrap()
            .text
            .contains("first edit")
    );
    assert!(h.workspace.daily.diff.is_none());
    assert!(h.workspace.daily.changes.is_none());
    h.workspace.dispatch(Action::Daily(DailyAction::BatchStage {
        snapshot,
        paths: vec![MAIN_FILE.into()],
    }));
    assert!(!h.workspace.writing(one));
    h.wait("revalidate commit preview", settled);
    assert!(
        h.workspace
            .daily
            .diff
            .as_ref()
            .unwrap()
            .text
            .contains("second edit")
    );
    assert!(git(&a, &["diff", "--cached", "--name-only"]).is_empty());
    let mut stale = a_target.clone();
    stale.path_revision += 1;
    assert!(
        !h.workspace
            .activate_tab(Some(&stale), Panel::Repositories, None, None, 200)
    );
    h.workspace.activate_tab(
        Some(&b_target),
        Panel::Repositories,
        Some(UPSTREAM.into()),
        Some(UPSTREAM.into()),
        200,
    );
    h.wait("locate on other repo", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(UPSTREAM));
    h.workspace
        .activate_tab(None, Panel::Repositories, None, None, 200);
    assert!(h.workspace.selected.is_none() && h.workspace.commits.is_empty());
    h.workspace.dispatch(Action::Reload);
    h.wait("all tabs closed", settled);
    assert_eq!(h.workspace.selected, None);
}

#[test]
fn cross_history_searches_bodies_and_retries_only_failed_worktrees() {
    use githalo::cross_history::{Query, Results};
    use githalo::worktree::WorktreeTarget;
    use std::sync::atomic::AtomicBool;

    let directory = tempdir().unwrap();
    let dir = directory.path().canonicalize().unwrap();
    let a = clone_worktree(&dir, Path::new(BUNDLE), "a", "local");
    let b = dir.join("b");
    let source = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: a.clone(),
        path_revision: 1,
    };
    let failed = WorktreeTarget {
        id: WorktreeId::new(2).unwrap(),
        root: b.clone(),
        path_revision: 1,
    };
    // Only in the test's disposable clone. The search word appears in the body, never the title.
    successful_git(git_command(&a).args([
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--allow-empty",
        "-m",
        "Only a title",
        "-m",
        "Sample text: invoice.refund[7]",
    ]));
    let q = Query::parse("2000-01-01", "2099-12-31", "invoice.refund[7]").unwrap();
    let stop = AtomicBool::new(false);
    let first = Results::default().search(vec![source, failed.clone()], q.clone(), 100, &stop);
    assert_eq!(first.hits.len(), 1);
    assert_eq!(first.hits[0].subject, "Only a title");
    assert!(first.hits[0].body.contains("invoice.refund[7]"));
    assert!(first.failures.contains_key(&failed.id));
    fs::create_dir(&b).unwrap();
    git(&b, &["init", "--quiet"]);
    let second = first.search(vec![failed], q, 100, &stop);
    assert!(second.failures.is_empty(), "{:?}", second.failures);
    assert_eq!(second.hits.len(), 1);
}

#[test]
fn tab_indicators_stay_stable_through_each_update_without_restoring_action_snapshots() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let db = root.join("board.sqlite3");
    let mut registry = Registry::open(&db).unwrap();
    let [one, two] = ["one", "two"].map(|name| {
        let path = clone_worktree(&root, Path::new(BUNDLE), name, "local");
        let id = registry.register(&path, None).unwrap();
        git(&path, &["config", "user.name", "Test"]);
        git(&path, &["config", "user.email", "test@example.invalid"]);
        fs::write(path.join(MAIN_FILE), "stored\n").unwrap();
        git(&path, &["stash", "push", "-m", "stored"]);
        fs::write(path.join(MAIN_FILE), "shelved\n").unwrap();
        githalo::shelf::shelve_files(
            &githalo::worktree::WorktreeTarget {
                id,
                root: path.clone(),
                path_revision: 1,
            },
            "saved",
            &[MAIN_FILE.into()],
            false,
        )
        .unwrap();
        fs::write(path.join(MAIN_FILE), "pending\n").unwrap();
        id
    });
    let clean = registry
        .register(
            &clone_worktree(&root, Path::new(BUNDLE), "clean", "local"),
            None,
        )
        .unwrap();
    drop(registry);
    let mut h = Harness::open(&db);
    let [a, b, c] = [one, two, clean].map(|id| h.workspace.repo(id).unwrap().target.clone());
    let visit = |w: &mut Workspace, target, panel| {
        assert!(w.activate_tab(Some(target), panel, Some("HEAD".into()), None, 200));
    };
    let ready = |w: &Workspace| settled(w) && !w.repo_ops.worktrees_loading;
    visit(&mut h.workspace, &a, Panel::Repositories);
    h.wait("first tab", ready);
    let expected = h.workspace.tab_indicators();
    assert_eq!(expected.changes.unwrap().files, 1);
    assert_eq!(expected.staged_and_unstaged, Some((0, 1)));
    assert_eq!(expected.stash, Some(1));
    assert_eq!(expected.shelf, Some(1));
    assert_eq!(expected.worktree_total, Some(1));

    visit(&mut h.workspace, &b, Panel::Repositories);
    assert_eq!(
        h.workspace.tab_indicators().stash,
        None,
        "cold tab must not borrow another tab's stash"
    );
    h.wait("second tab", ready);
    assert_eq!(h.workspace.tab_indicators(), expected);
    visit(&mut h.workspace, &c, Panel::Repositories);
    h.wait("clean tab", ready);
    let zero = h.workspace.tab_indicators();
    assert_eq!(zero.changes.unwrap().files, 0);
    assert_eq!((zero.stash, zero.shelf), (Some(0), Some(0)));

    for panel in [
        Panel::Repositories,
        Panel::Stash,
        Panel::Worktrees,
        Panel::Commit,
    ] {
        for (target, counts) in [(&b, expected), (&c, zero), (&b, expected), (&a, expected)] {
            visit(&mut h.workspace, target, panel);
            assert_eq!(h.workspace.tab_indicators(), counts);
            assert!(h.workspace.daily.changes.is_none());
            assert!(
                h.workspace.stashes.snapshot.is_none() && h.workspace.shelves.snapshot.is_none()
            );
            assert!(h.workspace.cherry_pick.loading && h.workspace.repo_ops.loading);
        }
        let deadline = Instant::now() + WAIT;
        while !ready(&h.workspace) {
            let event = h.receive("revalidate current tab", deadline);
            h.workspace.apply_to_view(event);
            assert_eq!(h.workspace.tab_indicators(), expected);
        }
        assert!(!h.workspace.cherry_pick.state_failed && !h.workspace.repo_ops.state_failed);
    }

    // A genuine change must replace the hints as soon as the fresh reads finish.
    visit(&mut h.workspace, &c, Panel::Repositories);
    git(&a.root, &["restore", "--", MAIN_FILE]);
    git(&a.root, &["stash", "drop"]);
    visit(&mut h.workspace, &a, Panel::Repositories);
    h.wait("real change to zero", ready);
    let updated = h.workspace.tab_indicators();
    assert_eq!(updated.changes.unwrap().files, 0);
    assert_eq!((updated.stash, updated.shelf), (Some(0), Some(1)));
    assert!(
        h.workspace
            .activate_tab(None, Panel::Repositories, None, None, 200)
    );
    assert_eq!(h.workspace.tab_indicators(), Default::default());
}

#[test]
fn repository_notes_are_bound_to_the_clone_and_only_repaint_the_sidebar() {
    use githalo::workspace::RepoOpAction;
    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let db = root.join("workspace.sqlite3");
    let remote = bare_remote(&root);
    let mut h = Harness::open(&db);
    let group = h.create_group("Product");
    let first = clone_worktree(&root, &remote, "first", "local");
    let first_id = h.add_repo(&first, None);
    h.workspace.dispatch(Action::Select(first_id));
    let second = root.join("second");
    let clone = |note: &str| {
        Action::RepoOp(Box::new(RepoOpAction::CloneRepository {
            url: remote.to_string_lossy().into_owned(),
            destination: second.clone(),
            branch: Some("local".into()),
            group: Some(group),
            note: note.into(),
            proxy_override: None,
            save_proxy_override: false,
        }))
    };
    h.workspace.dispatch(clone("支付\nOn call"));
    h.wait("register the successful clone with a note", |w| {
        w.repos.len() == 2 && settled(w)
    });
    let second_id = h.group(Some(group)).members[0];
    let target = h.workspace.repo(second_id).unwrap().target.clone();
    assert_eq!(target.root, second);
    assert_eq!(
        h.workspace.repository_note(second_id).unwrap().as_ref(),
        "支付\nOn call"
    );
    assert!(h.workspace.repository_note(first_id).is_none());
    let version = h.workspace.catalog_version;
    let saved = h
        .workspace
        .save_repository_note(target.clone(), "Revised".into());
    h.wait("edit a note without rebuilding the catalog", |_| {
        !saved.is_empty()
    });
    saved.try_recv().unwrap().unwrap();
    assert_eq!(h.workspace.catalog_version, version);
    assert_eq!(h.workspace.selected, Some(first_id));
    assert_eq!(
        h.workspace.repository_note(second_id).unwrap().as_ref(),
        "Revised"
    );
    let mut stale = target.clone();
    stale.path_revision += 1;
    let failed = h.workspace.save_repository_note(stale, "obsolete".into());
    h.wait("reject a stale note edit", |_| !failed.is_empty());
    assert!(failed.try_recv().unwrap().is_err());
    h.workspace
        .dispatch(clone("Must not overwrite a note on failure"));
    h.wait("fail cloning into a non-empty destination", |w| {
        !w.repo_ops.admin_busy
    });
    assert_eq!(
        h.workspace.repository_note(second_id).unwrap().as_ref(),
        "Revised"
    );
    let mut reopened = Harness::open(&db);
    assert_eq!(
        reopened
            .workspace
            .repository_note(second_id)
            .unwrap()
            .as_ref(),
        "Revised"
    );
    let clear = reopened.workspace.save_repository_note(target, "  ".into());
    reopened.wait("clear the repository note", |_| !clear.is_empty());
    clear.try_recv().unwrap().unwrap();
    assert!(reopened.workspace.repository_note(second_id).is_none());
    assert!(
        Registry::open(&db)
            .unwrap()
            .board()
            .unwrap()
            .notes
            .is_empty()
    );
}

#[test]
fn project_editor_rejects_overwriting_a_changed_or_deleted_file() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "save", "base");
    let path = Path::new("src/编辑 本地.txt");
    let file = repo.join(path);
    fs::write(&file, b"one\r\n").unwrap();
    let mut h = Harness::open(&root.join("board.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("settle", settled);
    h.workspace.dispatch(Action::OpenProjectFile(path.into()));
    h.wait("read original", |w| {
        w.open_project_files[0].content.is_some()
    });
    let save = |h: &mut Harness, draft: &str| {
        h.workspace.message = None;
        h.workspace.dispatch(Action::SaveProjectFile {
            path: path.into(),
            content: draft.into(),
        });
        h.wait("finish save", |w| w.message.is_some());
    };
    let revision = h.workspace.open_project_files[0].revision;
    fs::write(&file, b"two\r\n").unwrap();
    save(&mut h, "draft");
    assert_eq!(fs::read(&file).unwrap(), b"two\r\n");
    assert_eq!(h.workspace.open_project_files[0].revision, revision);
    h.workspace.dispatch(Action::ReloadProjectFile(path.into()));
    h.wait("explicit reload", |w| {
        w.open_project_files[0].revision > revision
    });
    save(&mut h, "new\r\n");
    assert_eq!(fs::read(&file).unwrap(), b"new\r\n");
    save(&mut h, "again");
    assert_eq!(fs::read(&file).unwrap(), b"again");
    fs::remove_file(&file).unwrap();
    save(&mut h, "stale");
    assert!(!file.exists());
}

#[cfg(windows)]
#[test]
fn project_editor_reuses_search_and_tree_paths_after_a_case_only_rename() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "spelling", "base");
    let disk = Path::new("Src/Main.RS");
    fs::rename(repo.join("src"), repo.join("temp-dir")).unwrap();
    fs::rename(repo.join("temp-dir"), repo.join("Src")).unwrap();
    fs::rename(repo.join("Src/main.rs"), repo.join("Src/temp.rs")).unwrap();
    fs::rename(repo.join("Src/temp.rs"), repo.join(disk)).unwrap();
    if !repo.join(MAIN_FILE).exists() {
        // A case-sensitive parent does not have an alias for the old name.
        return;
    }
    let mut h = Harness::open(&root.join("board.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("settle", settled);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.workspace.set_file_search(r"SRC\main.rs", false);
    h.wait("find tracked path", |w| w.file_search.ready());
    let hit = h.workspace.file_search.results().unwrap().get(0).unwrap();
    assert_eq!(hit.path, Path::new(MAIN_FILE));
    h.workspace
        .dispatch(Action::OpenProjectFile(hit.path.clone()));
    h.wait("load search result", |w| {
        w.open_project_files.iter().any(|f| f.content.is_some())
    });
    assert_eq!(h.workspace.active_project_file.as_deref(), Some(disk));
    h.workspace.dispatch(Action::OpenProjectFile(disk.into()));
    assert_eq!(h.workspace.open_project_files.len(), 1);
    h.workspace.dispatch(Action::OpenProjectFile(hit.path));
    h.wait("reuse the same editor", |w| {
        w.open_project_files.iter().all(|f| !f.loading)
    });
    assert_eq!(h.workspace.open_project_files.len(), 1);
    assert_eq!(h.workspace.active_project_file.as_deref(), Some(disk));
    assert_eq!(
        githalo::project_files::disk_spelling(&repo, Path::new(MAIN_FILE)),
        disk
    );
    h.workspace.dispatch(Action::CloseProjectFile(disk.into()));
    h.workspace
        .dispatch(Action::OpenProjectFile(MAIN_FILE.into()));
    h.workspace.dispatch(Action::OpenProjectFile(disk.into()));
    h.wait("coalesce concurrent opens", |w| {
        w.open_project_files.iter().all(|f| !f.loading)
    });
    assert_eq!(h.workspace.open_project_files.len(), 1);
    assert_eq!(h.workspace.active_project_file.as_deref(), Some(disk));
    fs::rename(repo.join(disk), repo.join("Src/move.rs")).unwrap();
    fs::rename(repo.join("Src/move.rs"), repo.join("Src/main.rs")).unwrap();
    h.workspace
        .dispatch(Action::OpenProjectFile("Src/main.rs".into()));
    h.wait("reuse the tab after a second rename", |w| {
        w.open_project_files.iter().all(|f| !f.loading)
    });
    assert_eq!(h.workspace.open_project_files.len(), 1);
    assert_eq!(h.workspace.active_project_file.as_deref(), Some(disk));
}

#[test]
fn project_editor_batch_rejects_stale_drafts_even_after_a_background_read() {
    use githalo::project_files::ProjectFileSave;
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "batch", "base");
    let mut h = Harness::open(&root.join("board.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("settle", settled);
    for name in ["a.txt", "b.txt"] {
        fs::write(repo.join(name), "old\n").unwrap();
        h.workspace.dispatch(Action::OpenProjectFile(name.into()));
    }
    h.wait("read both", |w| {
        w.open_project_files.iter().all(|f| f.version.is_some())
    });
    let drafts = h
        .workspace
        .open_project_files
        .iter()
        .map(|f| ProjectFileSave {
            path: f.path.clone(),
            content: "new\n".into(),
            expected: f.version.unwrap(),
        })
        .collect();
    fs::write(repo.join("b.txt"), "ext\n").unwrap();
    h.workspace
        .dispatch(Action::ReloadProjectFile("b.txt".into()));
    h.wait("newer disk snapshot", |w| {
        w.open_project_files[1].revision > 1
    });
    let reply = h.workspace.save_project_files(drafts);
    h.wait("partial batch", |_| !reply.is_empty());
    assert!(reply.try_recv().unwrap().is_err());
    assert!(h.workspace.open_project_files[0].from_save);
    assert!(!h.workspace.open_project_files[1].from_save);
    assert_eq!(fs::read(repo.join("a.txt")).unwrap(), b"new\n");
    assert_eq!(fs::read(repo.join("b.txt")).unwrap(), b"ext\n");
}

#[cfg(windows)]
#[test]
#[ignore = "requires WSL2 with a case-sensitive filesystem and GITHALO_TEST_WSL_DISTRO"]
fn wsl_live_project_editor_keeps_case_distinct_files_independent() {
    let distro = std::env::var("GITHALO_TEST_WSL_DISTRO").unwrap();
    let tmp = tempfile::Builder::new()
        .prefix("githalo-case-")
        .tempdir_in(format!(r"\\wsl.localhost\{distro}\tmp"))
        .unwrap();
    let db = tempdir().unwrap();
    let repo =
        githalo::repo_admin::init_repository(&tmp.path().join("repo"), Some("main")).unwrap();
    let mut h = Harness::open(&db.path().join("board.sqlite3"));
    fs::write(repo.join("demo.txt"), "lower").unwrap();
    fs::write(repo.join("Demo.txt"), "upper").unwrap();
    h.add_repo(&repo, None);
    for name in ["demo.txt", "Demo.txt"] {
        h.workspace.dispatch(Action::OpenProjectFile(name.into()));
        h.wait("open case-sensitive file", |w| {
            w.open_project_files.iter().all(|f| !f.loading)
        });
        assert_eq!(
            h.workspace.active_project_file.as_deref(),
            Some(Path::new(name))
        );
    }
    assert_eq!(h.workspace.open_project_files.len(), 2);
    let file = &h.workspace.open_project_files[1];
    let reply = h
        .workspace
        .save_project_files(vec![githalo::project_files::ProjectFileSave {
            path: file.path.clone(),
            expected: file.version.unwrap(),
            content: "changed".into(),
        }]);
    h.wait("write one WSL file", |_| !reply.is_empty());
    reply.try_recv().unwrap().unwrap();
    assert_eq!(fs::read(repo.join("Demo.txt")).unwrap(), b"changed");
    assert_eq!(fs::read(repo.join("demo.txt")).unwrap(), b"lower");
}

#[test]
fn file_search_uses_a_worktree_snapshot_and_preserves_the_tree_during_refresh() {
    fn hits(w: &Workspace) -> Vec<PathBuf> {
        let rows = w.file_search.results().unwrap();
        (0..rows.len()).map(|i| rows.get(i).unwrap().path).collect()
    }
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let first = clone_worktree(&root, Path::new(BUNDLE), "first", "base");
    let second = clone_worktree(&root, Path::new(BUNDLE), "second", "base");
    for dir in ["src/checkout", "build/output"] {
        fs::create_dir_all(first.join(dir)).unwrap();
    }
    fs::write(first.join(".gitignore"), "build/\n").unwrap();
    fs::write(first.join("src/checkout/index.js"), "A").unwrap();
    fs::write(first.join("build/output/index.js"), "ignored").unwrap();
    fs::write(second.join("index.js"), "B").unwrap();

    let mut h = Harness::open(&root.join("board.sqlite3"));
    let a = h.add_repo(&first, None);
    let b = h.add_repo(&second, None);
    h.workspace.dispatch(Action::Select(a));
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("read tree", |w| !w.tree_loading && has_tree_entry(w, "src"));
    assert!(!h.workspace.file_search.has_index());
    assert!(!has_tree_entry(&h.workspace, "src/checkout/index.js"));
    let tree = h.workspace.tree.clone();
    h.workspace.set_file_search("unused", false);
    h.workspace.set_file_search("INDEX.JS", false);
    h.wait("find untracked nested file", |w| w.file_search.ready());
    let nested = PathBuf::from("src/checkout/index.js");
    assert_eq!(hits(&h.workspace), std::slice::from_ref(&nested));
    assert_eq!(h.workspace.tree, tree);
    h.workspace.set_file_search("INDEX.JS", true);
    h.wait("include ignored files", |w| {
        w.file_search.ready() && !w.file_search.busy()
    });
    assert_eq!(
        hits(&h.workspace),
        [nested.clone(), "build/output/index.js".into()]
    );
    assert!(
        h.workspace
            .file_search
            .results()
            .unwrap()
            .get(1)
            .unwrap()
            .ignored
    );

    h.workspace.set_file_search("", false);
    assert!(h.workspace.file_search.has_index());
    assert!(h.workspace.file_search.results().is_none());
    assert_eq!(h.workspace.tree, tree);
    h.workspace.set_file_search("index.js", false);
    h.wait("repeat query", |w| w.file_search.ready());
    h.workspace.file_search.select(0);
    fs::write(first.join("index.js"), "new").unwrap();
    h.workspace.dispatch(Action::ReloadProjectTree);
    assert!(!h.workspace.file_search.ready());
    assert_eq!(hits(&h.workspace), std::slice::from_ref(&nested));
    h.wait("pick up new file on refresh", |w| w.file_search.ready());
    assert_eq!(
        hits(&h.workspace),
        [PathBuf::from("index.js"), nested.clone()]
    );
    assert_eq!(h.workspace.file_search.cursor(), 1);
    h.workspace.set_file_search("src/checkout", false);
    h.workspace.file_search.defer_query();
    h.workspace.set_file_search("checkout/index", false);
    h.workspace.set_file_search("src/js", false);
    h.wait("latest match only", |w| w.file_search.ready());
    assert_eq!(hits(&h.workspace), std::slice::from_ref(&nested));
    fs::write(first.join(".gitignore"), "build/\nsrc/checkout/\n").unwrap();
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.wait("new ignore rule", |w| w.file_search.ready());
    assert!(hits(&h.workspace).is_empty());
    h.workspace.set_file_search("index.js", true);
    h.workspace.dispatch(Action::Select(b));
    assert!(!h.workspace.file_search.has_index());
    assert!(h.workspace.file_search.results().is_none());
    h.workspace.set_file_search("index.js", false);
    h.wait("isolate other worktree", |w| w.file_search.ready());
    assert_eq!(hits(&h.workspace), [PathBuf::from("index.js")]);
    h.workspace.dispatch(Action::ShowPanel(Panel::Repositories));
    assert!(h.workspace.file_search.results().is_none());
    assert!(!h.workspace.file_search.busy());
}

#[test]
fn project_file_status_resolves_untracked_directories_without_marking_ignored_or_nested_files() {
    use githalo::workspace::FileGitStatus::{Added, Untracked};
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "web-app", "base");
    fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
    let file = Path::new("src/local/deep/bridge.js");
    let ignored = Path::new("src/local/debug.log");
    let nested = Path::new("src/local/nested/src/main.rs");
    // The nested worktree must not taint the next sibling in tree order.
    let sibling = Path::new("src/local/z-other/ordinary.js");
    fs::create_dir_all(repo.join(sibling.parent().unwrap())).unwrap();
    fs::write(repo.join(sibling), "regular").unwrap();
    fs::create_dir_all(repo.join("src/local/deep")).unwrap();
    fs::write(repo.join(file), "export default true;").unwrap();
    fs::write(repo.join(ignored), "ignored").unwrap();
    clone_worktree(&repo.join("src/local"), Path::new(BUNDLE), "nested", "base");

    let mut h = Harness::open(&root.join("board.sqlite3"));
    let id = h.add_repo(&repo, None);
    h.workspace.dispatch(Action::Select(id));
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("get collapsed untracked directory", |w| {
        w.project_git_status.get(Path::new("src/local")) == Some(&Untracked)
    });
    assert!(!h.workspace.project_git_status.contains_key(file));
    // Opening directly from a search must work even without expanded ancestors.
    h.workspace
        .dispatch(Action::OpenProjectFile(file.to_owned()));
    h.wait("resolve active file status", |w| {
        w.project_file_status(file) == Some(Untracked)
    });
    assert!(!has_tree_entry(&h.workspace, "src/local/deep/bridge.js"));
    h.workspace.dispatch(Action::ExpandProjectDir(PathBuf::from(
        "src/local/nested/src",
    )));
    h.workspace
        .dispatch(Action::ExpandProjectDir(PathBuf::from("src/local/deep")));
    h.workspace
        .dispatch(Action::ExpandProjectDir(PathBuf::from("src/local/z-other")));
    h.wait("expand parent folders", |w| {
        !w.tree_loading && w.tree.iter().any(|e| e.path == nested)
    });
    let viewport = (0..h.workspace.tree.len()).collect::<Vec<_>>();
    h.workspace.request_project_ignores(&viewport);
    h.wait("check mixed contents", |w| w.project_path_ignored(ignored));
    assert_eq!(h.workspace.project_file_status(file), Some(Untracked));
    assert_eq!(h.workspace.project_file_status(ignored), None);
    assert_eq!(h.workspace.project_file_status(nested), None);
    assert_eq!(
        h.workspace.project_file_decoration(sibling),
        (Some(Untracked), false)
    );
    assert_eq!(h.workspace.project_file_decoration(ignored), (None, true));
    assert_eq!(
        h.workspace.project_file_status(Path::new("src/main.rs")),
        None
    );

    h.workspace.set_file_search("bridge.js", false);
    h.wait("get search result", |w| w.file_search.ready());
    let hit = h.workspace.file_search.results().unwrap().get(0).unwrap();
    assert_eq!(hit.path, file);
    assert!(hit.untracked);
    git(&repo, &["add", "--", "src/local/deep/bridge.js"]);
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.wait("show staged file", |w| {
        w.project_file_status(file) == Some(Added) && w.file_search.ready()
    });
    assert!(
        !h.workspace
            .file_search
            .results()
            .unwrap()
            .get(0)
            .unwrap()
            .untracked
    );
    git(
        &repo,
        &["restore", "--staged", "--", "src/local/deep/bridge.js"],
    );
    fs::write(repo.join(".gitignore"), "*.log\nbridge.js\n").unwrap();
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.wait("switch to ignored", |w| {
        w.project_path_ignored(file) && w.file_search.ready()
    });
    assert_eq!(h.workspace.project_file_status(file), None);
    assert!(h.workspace.file_search.results().unwrap().is_empty());
}

#[test]
fn project_ignore_refresh_follows_a_return_to_already_cached_rows() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "viewport", "base");
    fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
    for name in ["a.log", "b.log"] {
        fs::write(repo.join(name), "test").unwrap();
    }
    let mut h = Harness::open(&root.join("board.sqlite3"));
    let id = h.add_repo(&repo, None);
    h.workspace.dispatch(Action::Select(id));
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("read tree", |w| {
        !w.tree_loading && has_tree_entry(w, "b.log")
    });
    let mut first = None;
    for name in ["a.log", "b.log"] {
        let row = h
            .workspace
            .tree
            .iter()
            .position(|e| e.path == Path::new(name))
            .unwrap();
        first.get_or_insert(row);
        h.workspace.request_project_ignores(&[row]);
        h.wait("cache row", |w| w.project_path_ignored(Path::new(name)));
    }
    let row = first.unwrap();
    assert!(!h.workspace.needs_project_ignore(Path::new("a.log")));
    // The first row is visible again without a new check-ignore command.
    h.workspace.remember_project_viewport(row..row + 1);
    fs::write(repo.join(".gitignore"), "b.log\n").unwrap();
    h.workspace.dispatch(Action::ReloadProjectTree);
    h.wait("revalidate the visible row", |w| {
        !w.needs_project_ignore(Path::new("a.log")) && w.needs_project_ignore(Path::new("b.log"))
    });
    assert!(!h.workspace.project_path_ignored(Path::new("a.log")));
}

#[test]
fn project_file_bomless_utf16_opens_and_reloads_read_only() {
    use githalo::project_files::{ProjectFileContent, TextEncoding};

    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "utf16", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    let path = PathBuf::from("sample.cpp");
    let source = "int main() { return 42; }\r\n";
    let bytes: Vec<_> = source.encode_utf16().flat_map(u16::to_be_bytes).collect();
    fs::write(repo.join(&path), &bytes).unwrap();

    for action in [
        Action::PreviewProjectFile(path.clone()),
        Action::OpenProjectFile(path.clone()),
        Action::SetProjectFileEncoding {
            path: path.clone(),
            encoding: TextEncoding::Utf16Be,
        },
        Action::ReloadProjectFile(path.clone()),
    ] {
        h.workspace.dispatch(action);
        h.wait("read UTF-16 source", |w| !w.open_project_files[0].loading);
        let file = &h.workspace.open_project_files[0];
        assert!(matches!(
            &file.content,
            Some(ProjectFileContent::Text {
                content,
                encoding: TextEncoding::Utf16Be,
                ..
            }) if content == source
        ));
        assert_eq!(file.version, None);
    }
    assert_eq!(fs::read(repo.join(path)).unwrap(), bytes);
}

#[test]
fn project_file_preview_replaces_in_place_and_never_demotes_an_open_editor() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "tabs", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.wait("initial history", settled);
    let commit = h.workspace.selected_commit.clone();
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    assert!(h.workspace.open_project_files.is_empty());
    let first = PathBuf::from("README.md");
    let second = PathBuf::from("Cargo.toml");
    let third = PathBuf::from(MAIN_FILE);
    h.workspace
        .dispatch(Action::PreviewProjectFile(first.clone()));
    h.wait("preview text", |w| {
        w.open_project_files[0].version.is_some()
    });
    assert!(h.workspace.open_project_files[0].preview);
    let version = h.workspace.open_project_files[0].version.unwrap();
    let blocked = h
        .workspace
        .save_project_files(vec![githalo::project_files::ProjectFileSave {
            path: first.clone(),
            expected: version,
            content: "must not save".into(),
        }]);
    assert!(blocked.try_recv().unwrap().is_err());
    let revision = h.workspace.open_project_files[0].revision;
    h.workspace.dispatch(Action::OpenProjectFile(first.clone()));
    assert!(!h.workspace.open_project_files[0].preview);
    assert_eq!(h.workspace.open_project_files[0].revision, revision);
    assert!(!h.workspace.open_project_files[0].loading);
    h.workspace
        .dispatch(Action::PreviewProjectFile(second.clone()));
    h.workspace
        .dispatch(Action::PreviewProjectFile(first.clone()));
    assert_eq!(h.workspace.active_project_file, Some(first.clone()));
    assert!(!h.workspace.open_project_files[0].preview);
    assert!(h.workspace.open_project_files[1].preview);

    // No update has been applied for the second tab yet. Promotion must
    // carry through even if the first read completes after the second click.
    h.workspace
        .dispatch(Action::PreviewProjectFile(third.clone()));
    h.workspace.dispatch(Action::OpenProjectFile(third.clone()));
    h.wait("pin pending file", |w| {
        w.open_project_files[1].version.is_some()
    });
    assert_eq!(h.workspace.open_project_files.len(), 2);
    assert_eq!(h.workspace.open_project_files[1].path, third);
    assert_eq!(h.workspace.open_project_files[1].revision, 1);
    assert!(!h.workspace.open_project_files[1].preview);
    h.workspace
        .dispatch(Action::PreviewProjectFile(second.clone()));
    h.wait("third file", |w| w.open_project_files[2].version.is_some());
    h.workspace.dispatch(Action::ShowPanel(Panel::Repositories));
    assert_eq!(h.workspace.active_project_file, None);
    assert_eq!(h.workspace.selected_commit, commit);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    assert_eq!(h.workspace.active_project_file, Some(second.clone()));
    assert!(h.workspace.open_project_files[2].preview);
    h.workspace
        .dispatch(Action::PreviewProjectFile(first.clone()));
    h.workspace
        .dispatch(Action::PreviewProjectFile(second.clone()));
    h.workspace.dispatch(Action::CloseProjectFile(second));
    assert_eq!(h.workspace.active_project_file, Some(first.clone()));
    for path in [third, first] {
        h.workspace.dispatch(Action::CloseProjectFile(path));
    }
    assert!(h.workspace.open_project_files.is_empty());
    assert_eq!(h.workspace.active_project_file, None);
    assert_eq!(h.workspace.panel, Panel::ProjectFiles);
    assert_eq!(h.workspace.selected_commit, commit);
}

#[test]
fn project_file_preview_tabs_restore_lazily_only_in_their_worktree() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "first", "base");
    let b = clone_worktree(&root, Path::new(BUNDLE), "second", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    let a_id = h.add_repo(&a, None);
    let b_id = h.add_repo(&b, None);
    h.workspace.dispatch(Action::Select(a_id));
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.workspace
        .dispatch(Action::OpenProjectFile("README.md".into()));
    h.workspace
        .dispatch(Action::PreviewProjectFile(MAIN_FILE.into()));
    h.wait("load both files", |w| {
        w.open_project_files.iter().all(|f| f.version.is_some())
    });
    h.workspace.dispatch(Action::ShowPanel(Panel::Repositories));
    let snapshot = h.workspace.project_tabs();
    h.workspace.dispatch(Action::Select(b_id));
    h.workspace.restore_project_tabs(snapshot.clone());
    assert!(h.workspace.open_project_files.is_empty());
    h.workspace.dispatch(Action::Select(a_id));
    h.workspace.restore_project_tabs(snapshot);
    assert_eq!(h.workspace.open_project_files.len(), 2);
    assert!(
        h.workspace
            .open_project_files
            .iter()
            .all(|f| !f.loading && f.content.is_none())
    );
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("restore selected preview", |w| {
        w.open_project_files[1].version.is_some()
    });
    assert_eq!(
        h.workspace.active_project_file.as_deref(),
        Some(Path::new(MAIN_FILE))
    );
    assert!(h.workspace.open_project_files[1].preview);
    assert!(h.workspace.open_project_files[0].content.is_none());
    h.workspace
        .dispatch(Action::CloseProjectFile(MAIN_FILE.into()));
    h.wait("load restored neighbor", |w| {
        w.open_project_files[0].version.is_some()
    });
    assert!(!h.workspace.open_project_files[0].preview);
}

#[test]
fn project_file_preview_rejects_late_results_and_keeps_failures_replaceable() {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "rapid", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.wait("load tree", settled);
    for n in 0..120 {
        h.workspace
            .dispatch(Action::PreviewProjectFile(format!("gone-{n}").into()));
    }
    h.workspace
        .dispatch(Action::PreviewProjectFile(MAIN_FILE.into()));
    h.wait("read latest file", |w| {
        w.open_project_files[0].version.is_some()
    });
    assert_eq!(h.workspace.open_project_files.len(), 1);
    assert_eq!(h.workspace.open_project_files[0].path, Path::new(MAIN_FILE));
    h.workspace
        .dispatch(Action::PreviewProjectFile("missing".into()));
    h.wait("missing preview", |w| {
        w.open_project_files[0].error.is_some()
    });
    assert!(h.workspace.open_project_files[0].preview);
    h.workspace
        .dispatch(Action::PreviewProjectFile("README.md".into()));
    h.wait("replace failed tab", |w| {
        w.open_project_files[0].version.is_some()
    });
    assert_eq!(h.workspace.open_project_files.len(), 1);
    assert_eq!(
        h.workspace.open_project_files[0].path,
        Path::new("README.md")
    );
    assert!(h.workspace.open_project_files[0].error.is_none());
}

#[cfg(feature = "desktop")]
#[test]
fn project_file_preview_pins_binary_views_without_reopening_them() {
    use githalo::project_files::ProjectFileContent;
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "binaries", "base");
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    h.add_repo(&repo, None);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    for (i, (path, kind)) in [
        ("orders.xlsx", ProjectFileContent::Spreadsheet),
        ("icon.png", ProjectFileContent::Image),
    ]
    .into_iter()
    .enumerate()
    {
        h.workspace
            .dispatch(Action::PreviewProjectFile(path.into()));
        let file = &h.workspace.open_project_files[i];
        let revision = file.revision;
        assert!(file.preview);
        assert_eq!(file.content.as_ref(), Some(&kind));
        h.workspace.dispatch(Action::OpenProjectFile(path.into()));
        let file = &h.workspace.open_project_files[i];
        assert!(!file.preview);
        assert_eq!(file.version, None);
        assert_eq!(file.revision, revision);
    }
}

#[test]
fn sync_focus_fetch_recovers_without_an_upstream_or_ref_changes() {
    use githalo::workspace::ComparisonIssue;

    for (args, expected) in [
        (
            &["branch", "--unset-upstream"][..],
            ComparisonIssue::NoUpstream,
        ),
        (&["switch", "-q", "--detach"][..], ComparisonIssue::Detached),
    ] {
        let directory = tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let remote = bare_remote(&root);
        let repo = clone_worktree(&root, &remote, "offline", "base");
        git(&repo, args);
        let mut h = Harness::open(&root.join("workspace.sqlite3"));
        let id = h.add_repo(&repo, None);
        h.wait("load untracked checkout", |w| {
            settled(w) && w.repo(id).unwrap().branch_summary.is_some()
        });
        let row = h.workspace.repo(id).unwrap();
        assert_eq!(row.comparison_issue(), Some(expected));
        let original_issue = row.issue.clone();
        let offline = root.join("offline.git");
        fs::rename(&remote, &offline).unwrap();
        h.workspace.dispatch(Action::FetchRepo(id));
        h.wait("record manual fetch failure", |w| {
            settled(w)
                && w.repo(id).unwrap().comparison_issue() == Some(ComparisonIssue::FetchFailed)
        });
        assert!(h.workspace.repo(id).unwrap().branch_counts_stale());
        fs::rename(&offline, &remote).unwrap();
        assert!(h.workspace.reserve_focus_fetch());
        h.workspace.start_focus_fetch(&[id]);
        h.wait("recover on focus", |w| {
            settled(w) && !w.focus_fetch_active()
        });
        let row = h.workspace.repo(id).unwrap();
        assert!(row.last_fetch.is_some());
        assert_eq!(row.comparison_issue(), Some(expected));
        assert_eq!(row.issue, original_issue);
        assert!(!row.branch_counts_stale());
        assert!(
            h.workspace
                .summary_is_current(row.branch_summary.as_ref().unwrap())
        );
    }
}

#[test]
fn sync_focus_fetch_preserves_failure_on_partial_recovery_without_upstream() {
    use githalo::workspace::ComparisonIssue;

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let repo = clone_worktree(&root, &remote, "partial", "base");
    git(&repo, &["branch", "--unset-upstream"]);
    git(&repo, &["remote", "add", "offline", "../missing.git"]);
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    let id = h.add_repo(&repo, None);
    h.workspace.dispatch(Action::FetchRepo(id));
    h.wait("report unavailable second remote", |w| {
        settled(w) && w.repo(id).unwrap().comparison_issue() == Some(ComparisonIssue::FetchFailed)
    });
    assert!(h.workspace.reserve_focus_fetch());
    h.workspace.start_focus_fetch(&[id]);
    h.wait("finish partial focus fetch", |w| !w.focus_fetch_active());
    let row = h.workspace.repo(id).unwrap();
    assert!(h.workspace.auto_fetch_failed(id));
    assert!(row.last_fetch.is_none());
    assert_eq!(row.comparison_issue(), Some(ComparisonIssue::FetchFailed));
    assert!(row.branch_counts_stale());
}

#[test]
fn sync_explicit_push_rules_match_the_direct_preview() {
    use githalo::branch_ops::{RemoteOperation, preview_push};

    for rule in [
        "refs/heads/upstream:refs/heads/base",
        "upstream:base",
        "HEAD:refs/heads/base",
        "refs/heads/upstream:base",
    ] {
        let directory = tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let remote = bare_remote(&root);
        let repo = root.join("rules");
        successful_git(
            git_command(&root)
                .args(["clone", "--quiet", "--no-local", "--branch", "upstream"])
                .arg(githalo::platform::git_path(&remote))
                .arg(githalo::platform::git_path(&repo)),
        );
        git(&repo, &["config", "push.default", "current"]);
        git(&repo, &["config", "remote.origin.push", rule]);
        let mut h = Harness::open(&root.join("workspace.sqlite3"));
        let id = h.add_repo(&repo, None);
        h.wait("read push counts", |w| {
            settled(w) && w.repo(id).unwrap().branch_summary.is_some()
        });
        let row = h.workspace.repo(id).unwrap();
        let preview = preview_push(&row.target).unwrap();
        assert_eq!(
            preview.remote_ref(),
            std::ffi::OsStr::new("refs/heads/base")
        );
        let summary = row.branch_summary.as_ref().unwrap();
        assert_eq!(summary.totals.ahead, 1, "{rule}");
        assert_eq!(summary.candidates(RemoteOperation::Push).len(), 1, "{rule}");
        assert!(summary.current().unwrap().matches(&preview), "{rule}");
        assert!(!summary.incomplete, "{rule}");
    }
}

#[test]
fn sync_shorthand_pushes_use_distinct_custom_tracking_refs_in_one_batch() {
    use githalo::branch_ops::{RemoteOperation, preview_push_branch};

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let remote = bare_remote(&root);
    let repo = clone_worktree(&root, &remote, "custom", "upstream");
    git(
        &repo,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/cache/*",
        ],
    );
    git(&repo, &["fetch", "--quiet", "origin"]);
    git(&repo, &["branch", "--no-track", "other", "HEAD"]);
    git(&repo, &["branch", "--no-track", "missing", "HEAD"]);
    for rule in ["upstream:base", "other:local", "missing:absent"] {
        git(&repo, &["config", "--add", "remote.origin.push", rule]);
    }
    let mut h = Harness::open(&root.join("workspace.sqlite3"));
    let id = h.add_repo(&repo, None);
    h.wait("compare separate mapped targets", |w| {
        settled(w) && w.repo(id).unwrap().branch_summary.is_some()
    });
    let row = h.workspace.repo(id).unwrap();
    let summary = row.branch_summary.as_ref().unwrap();
    assert_eq!(summary.candidates(RemoteOperation::Push).len(), 2);
    assert_eq!(summary.totals.ahead, 2);
    for (name, diverged) in [("refs/heads/upstream", false), ("refs/heads/other", true)] {
        let branch = summary.branch(name.as_ref(), UPSTREAM).unwrap();
        assert_eq!(branch.push_diverged, diverged);
        assert_eq!(branch.counts.ahead, 1);
        let preview = preview_push_branch(&row.target, name.as_ref()).unwrap();
        assert!(branch.matches(&preview));
    }
    assert!(summary.incomplete);
    assert!(
        summary
            .branch("refs/heads/missing".as_ref(), UPSTREAM)
            .unwrap()
            .push
            .is_none()
    );
}

#[test]
fn snapshot_restore_updates_the_open_file_without_replacing_history_or_another_worktree() {
    use githalo::history_ops::FileVersion;
    use githalo::workspace::{ProjectFileContent, RepoOpAction};
    use std::sync::Arc;

    let directory = tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "first", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "second", "upstream");
    // Exercise a CRLF checkout even when the host Git defaults to LF.
    git(&a, &["config", "--local", "core.autocrlf", "true"]);
    let db = root.join("workspace.sqlite3");
    let mut registry = Registry::open(&db).unwrap();
    let first = registry.register(&a, None).unwrap();
    let second = registry.register(&b, None).unwrap();
    drop(registry);
    let mut h = Harness::open(&db);
    h.wait("load first checkout", settled);
    h.workspace
        .dispatch(Action::OpenProjectFile(MAIN_FILE.into()));
    h.wait("open the working version", |w| {
        w.open_project_files[0].version.is_some()
    });
    let rev = h.workspace.open_project_files[0].revision;
    let history = h.workspace.commits.clone();
    let file = FileVersion {
        target: h.workspace.active_target().unwrap().clone(),
        commit: BASE.to_owned(),
        path: MAIN_FILE.into(),
        blob: git(&a, &["rev-parse", &format!("{BASE}:{MAIN_FILE}")])
            .trim()
            .to_owned(),
        executable: false,
    };
    let review = Arc::new(file.review_restore(|| true).unwrap());
    let action = || Action::RepoOp(Box::new(RepoOpAction::RestoreFile(review.clone())));
    h.workspace.dispatch(action());
    assert!(h.workspace.writing(first));
    assert!(h.workspace.open_project_files[0].content.is_some());
    h.wait("restore and refresh only the working file", |w| {
        !w.writing(first) && w.open_project_files[0].revision > rev && settled(w)
    });
    assert_eq!(h.workspace.daily.error, None);
    assert!(Arc::ptr_eq(&h.workspace.commits, &history));
    assert_eq!(git(&a, &["hash-object", MAIN_FILE]).trim(), file.blob);
    assert!(
        fs::read_to_string(a.join(MAIN_FILE))
            .unwrap()
            .contains("\r\n")
    );
    assert!(matches!(&h.workspace.open_project_files[0].content,
        Some(ProjectFileContent::Text { content, .. }) if *content == fs::read_to_string(a.join(MAIN_FILE)).unwrap()));

    let second_before = fs::read(b.join(MAIN_FILE)).unwrap();
    h.workspace.dispatch(Action::Select(second));
    h.wait("switch worktrees", settled);
    h.workspace.dispatch(action());
    assert!(!h.workspace.writing(first) && !h.workspace.writing(second));
    assert!(h.workspace.daily.error.is_some());
    assert_eq!(fs::read(b.join(MAIN_FILE)).unwrap(), second_before);
}

mod repo_batch {
    use super::*;
    use githalo::workspace::{BatchOperation, BatchPhase, BatchStatus};
    use githalo::worktree::WorktreeTarget;

    fn fixtures(root: &Path, count: usize) -> (Harness, Vec<WorktreeTarget>, PathBuf) {
        let remote = bare_remote(root);
        let database = root.join("batch.sqlite3");
        let mut registry = Registry::open(&database).unwrap();
        let mut targets = Vec::new();
        for i in 0..count {
            let dir = clone_worktree(root, &remote, &format!("repo {i}"), "base");
            git(&dir, &["config", "protocol.allow", "never"]);
            git(&dir, &["config", "protocol.file.allow", "always"]);
            let id = registry.register(&dir, None).unwrap();
            targets.push(registry.worktree(id).unwrap().unwrap());
        }
        drop(registry);
        (Harness::open(&database), targets, remote)
    }
    fn review(h: &mut Harness) -> u64 {
        h.wait("prepare batch", |w| {
            w.repo_batch()
                .is_some_and(|b| b.phase == BatchPhase::Review)
        });
        h.workspace.repo_batch().unwrap().id
    }
    fn finish(h: &mut Harness) {
        h.wait("finish batch", |w| {
            w.repo_batch()
                .is_some_and(|b| b.phase == BatchPhase::Finished)
        });
    }
    fn branch(t: &WorktreeTarget) -> String {
        git(&t.root, &["symbolic-ref", "--short", "HEAD"])
            .trim()
            .to_string()
    }

    #[test]
    fn branch_review_deduplicates_and_honors_exclusions_and_stale_checkout() {
        let tmp = tempdir().unwrap();
        let (mut h, targets, _) = fixtures(tmp.path(), 5);
        let name = "feature/订单";
        git(&targets[1].root, &["branch", name]);
        fs::write(targets[2].root.join("unsaved.txt"), b"keep me").unwrap();
        let mut repeated = targets.clone();
        repeated.push(targets[0].clone());
        h.workspace
            .prepare_repo_batch(repeated, BatchOperation::CreateBranch(name.into()), None);
        let id = review(&mut h);
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.rows.len(), b.included, b.blocked), (5, 3, 2));
        assert!(targets.iter().all(|t| branch(t) == "base"));
        h.workspace.dispatch(Action::Select(targets[1].id));
        h.workspace.toggle_batch_row(id, 3);
        git(&targets[4].root, &["switch", "-c", "changed"]);
        h.workspace.confirm_repo_batch(id + 1, None);
        assert_eq!(h.workspace.repo_batch().unwrap().phase, BatchPhase::Review);
        h.workspace.confirm_repo_batch(id, None);
        finish(&mut h);
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.succeeded, b.failed, b.blocked), (1, 1, 2));
        assert_eq!(b.rows[3].status, BatchStatus::Excluded);
        assert_eq!(b.rows[4].status, BatchStatus::Failed);
        assert_eq!(h.workspace.selected, Some(targets[1].id));
        assert_eq!(branch(&targets[0]), name);
        assert_eq!(branch(&targets[1]), "base");
        assert_eq!(branch(&targets[2]), "base");
        assert_eq!(
            fs::read(targets[2].root.join("unsaved.txt")).unwrap(),
            b"keep me"
        );
        assert_eq!(branch(&targets[3]), "base");
        assert_eq!(branch(&targets[4]), "changed");
    }

    #[test]
    fn pull_uses_reviewed_upstreams_and_isolates_changed_and_untracked_repositories() {
        let tmp = tempdir().unwrap();
        let (mut h, targets, remote) = fixtures(tmp.path(), 4);
        git(&targets[1].root, &["branch", "--unset-upstream"]);
        git(&remote, &["update-ref", "refs/heads/base", UPSTREAM, BASE]);
        h.workspace
            .prepare_repo_batch(targets.clone(), BatchOperation::Pull, None);
        let id = review(&mut h);
        assert_eq!(h.workspace.repo_batch().unwrap().included, 3);
        assert_eq!(git(&targets[0].root, &["rev-parse", "HEAD"]).trim(), BASE);
        git(
            &targets[2].root,
            &["config", "branch.base.merge", "refs/heads/local"],
        );
        fs::write(targets[3].root.join("after-review"), b"new edit").unwrap();
        h.workspace.confirm_repo_batch(id, None);
        finish(&mut h);
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.succeeded, b.failed, b.blocked), (1, 2, 1));
        assert_eq!(
            git(&targets[0].root, &["rev-parse", "HEAD"]).trim(),
            UPSTREAM
        );
        for t in &targets[1..] {
            assert_eq!(git(&t.root, &["rev-parse", "HEAD"]).trim(), BASE);
        }
        assert!(targets[3].root.join("after-review").is_file());
    }

    #[test]
    fn moving_to_a_queued_repository_and_editing_while_running_protects_the_draft() {
        let tmp = tempdir().unwrap();
        let (mut h, targets, _) = fixtures(tmp.path(), 4);
        let op = BatchOperation::CreateBranch("feature/queued".into());
        h.workspace.prepare_repo_batch(targets.clone(), op, None);
        let id = review(&mut h);
        h.workspace.confirm_repo_batch(id, None);
        h.workspace.dispatch(Action::Select(targets[2].id));
        let deadline = Instant::now() + WAIT;
        while h.workspace.repo_batch().unwrap().phase != BatchPhase::Finished {
            let update = h.receive("check draft before starting next write", deadline);
            h.workspace.guard_batch_editor(&update, || true);
            h.workspace.apply(update);
        }
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.succeeded, b.failed), (3, 1));
        assert_eq!(b.rows[2].status, BatchStatus::Failed);
        assert_eq!(branch(&targets[2]), "base");
        assert_eq!(branch(&targets[3]), "feature/queued");
    }

    #[test]
    fn divergence_discovered_only_after_fetch_never_merges_or_rewrites_the_checkout() {
        let tmp = tempdir().unwrap();
        let (mut h, targets, remote) = fixtures(tmp.path(), 2);
        git(&targets[0].root, &["fetch", "origin", "refs/heads/local"]);
        git(&targets[0].root, &["switch", "-c", "topic", LOCAL]);
        git(
            &targets[0].root,
            &["branch", "--set-upstream-to=origin/base"],
        );
        h.workspace
            .prepare_repo_batch(targets.clone(), BatchOperation::Pull, None);
        let id = review(&mut h);
        assert_eq!(h.workspace.repo_batch().unwrap().included, 2);
        git(&remote, &["update-ref", "refs/heads/base", UPSTREAM, BASE]);
        h.workspace.confirm_repo_batch(id, None);
        finish(&mut h);
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.succeeded, b.failed), (1, 1));
        assert_eq!(git(&targets[0].root, &["rev-parse", "HEAD"]).trim(), LOCAL);
        assert!(git(&targets[0].root, &["status", "--porcelain"]).is_empty());
        assert!(!targets[0].root.join(".git/MERGE_HEAD").exists());
        assert_eq!(
            git(&targets[1].root, &["rev-parse", "HEAD"]).trim(),
            UPSTREAM
        );
        h.workspace
            .prepare_repo_batch(targets, BatchOperation::Pull, None);
        review(&mut h);
        assert_eq!(
            h.workspace.repo_batch().unwrap().rows[0].status,
            BatchStatus::Blocked
        );
    }

    #[test]
    fn linked_worktrees_share_branch_names_and_keep_the_first_reviewed_target() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (mut h, mut targets, _) = fixtures(&root, 1);
        let linked = root.join("linked");
        successful_git(
            git_command(&targets[0].root)
                .args(["worktree", "add", "--quiet", "-b", "linked"])
                .arg(githalo::platform::git_path(&linked))
                .arg("base~1"),
        );
        let other = h.add_repo(&linked, None);
        h.wait("settle linked checkout", settled);
        targets.push(h.workspace.repo(other).unwrap().target.clone());
        let op = BatchOperation::CreateBranch("feature/shared".into());
        h.workspace.prepare_repo_batch(targets.clone(), op, None);
        let id = review(&mut h);
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.included, b.blocked), (1, 1));
        assert_eq!(b.rows[1].status, BatchStatus::Blocked);
        h.workspace.confirm_repo_batch(id, None);
        finish(&mut h);
        assert_eq!(branch(&targets[0]), "feature/shared");
        assert_eq!(branch(&targets[1]), "linked");
        assert_eq!(git(&linked, &["rev-parse", "feature/shared"]).trim(), BASE);
    }

    #[test]
    fn repeated_review_and_stop_never_execute_superseded_or_queued_targets() {
        let tmp = tempdir().unwrap();
        let (mut h, targets, _) = fixtures(tmp.path(), 5);
        h.workspace.prepare_repo_batch(
            targets.clone(),
            BatchOperation::CreateBranch("obsolete".into()),
            None,
        );
        let stale = h.workspace.repo_batch().unwrap().id;
        h.workspace.prepare_repo_batch(
            targets.clone(),
            BatchOperation::CreateBranch("feature/test".into()),
            None,
        );
        h.workspace.confirm_repo_batch(stale, None);
        let id = review(&mut h);
        h.workspace.confirm_repo_batch(id, Some(targets[4].id));
        h.workspace.stop_repo_batch(id);
        h.workspace.dismiss_repo_batch(id);
        finish(&mut h);
        let b = h.workspace.repo_batch().unwrap();
        assert_eq!((b.succeeded, b.cancelled, b.blocked), (2, 2, 1));
        assert_eq!(b.completed(), b.included);
        for (i, t) in targets.iter().enumerate() {
            assert_eq!(branch(t), if i < 2 { "feature/test" } else { "base" });
            assert!(git(&t.root, &["branch", "--list", "obsolete"]).is_empty());
        }
    }
}

mod deep_discovery {
    use super::*;
    use githalo::nested::{ScanMode, ScanUpdate};

    #[test]
    fn deep_scan_of_known_repos_adds_only_selected_roots_under_the_visible_owner() {
        let temp = tempdir().unwrap();
        let root = init_plain_repo(temp.path(), "project");
        let platform = init_plain_repo(&root, "platform");
        let a = init_plain_repo(&platform, "backend/sdk");
        let b = init_plain_repo(&platform, "frontend/sdk");
        let untouched = init_plain_repo(&a, "plugin");
        let db = temp.path().join("catalog.sqlite3");
        let mut registry = Registry::open(&db).unwrap();
        let parent = registry.register(&root, None).unwrap();
        let child = registry
            .attach_nested_repos(parent, std::slice::from_ref(&platform))
            .unwrap()[0];
        drop(registry);
        let mut h = Harness::open(&db);
        let owner = h.workspace.repo(parent).unwrap().target.clone();
        let scope = h.workspace.repo(child).unwrap().target.clone();
        assert_eq!(h.workspace.scan_owner(child, None), parent);
        for (mode, total) in [(ScanMode::Quick, 0), (ScanMode::Deep, 3)] {
            let rx = h.workspace.scan_nested_for_review(&owner, &owner, mode);
            loop {
                if let ScanUpdate::Finished(result) = rx.recv_blocking().unwrap() {
                    assert_eq!(result.unwrap().repos.len(), total);
                    break;
                }
            }
        }
        assert_eq!(h.workspace.repos.len(), 2);
        h.workspace.adopt_scanned(
            owner,
            scope,
            vec![a.clone(), b.clone()],
            NestedAdoptMode::UnderParent,
        );
        h.wait(
            "attach chosen grandchildren to the top-level repository",
            |ws| ws.repos.len() == 4,
        );
        assert!(!h.workspace.nested.contains_key(&child));
        assert_eq!(h.workspace.nested[&parent].children.len(), 3);
        assert!(h.workspace.repos.iter().all(|r| r.target.root != untouched));
        let reopened = Harness::open(&db);
        for path in [&a, &b] {
            let row = reopened
                .workspace
                .repos
                .iter()
                .find(|r| r.target.root == *path)
                .unwrap();
            let label = reopened
                .workspace
                .nested_label(parent, row.target.id)
                .unwrap();
            assert_eq!(
                label,
                path.strip_prefix(&platform)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            );
        }
        assert_eq!(reopened.workspace.nested_label(parent, child), None);
    }

    #[test]
    fn legacy_grandchildren_are_visible_and_detach_preserves_the_registered_checkout() {
        let temp = tempdir().unwrap();
        let root = init_plain_repo(temp.path(), "owner");
        let branch = init_plain_repo(&root, "platform");
        let leaf = init_plain_repo(&branch, "service");
        let db = temp.path().join("registry.sqlite3");
        let mut r = Registry::open(&db).unwrap();
        let owner = r.register(&root, None).unwrap();
        let middle = r.attach_nested_repos(owner, &[branch]).unwrap()[0];
        let child = r
            .attach_nested_repos(middle, std::slice::from_ref(&leaf))
            .unwrap()[0];
        let mut h = Harness::open(&db);
        assert_eq!(h.workspace.nested[&owner].children, [middle, child]);
        assert_eq!(r.board().unwrap().nested[&middle].children, [child]);
        assert_eq!(
            h.workspace.removal_impact_for_repo(middle, true).0.nested,
            1
        );
        h.workspace.dispatch(Action::DetachNested {
            parent: owner,
            child,
        });
        h.wait("detach displayed descendant from its real parent", |w| {
            w.nested[&owner].children == [middle]
        });
        assert!(!r.board().unwrap().nested.contains_key(&middle));
        assert_eq!(h.workspace.repo(child).unwrap().target.root, leaf);
        assert!(h.group(None).members.contains(&child));
    }

    #[test]
    fn repaired_scan_source_rejects_a_late_import_without_leaving_an_empty_group() {
        let temp = tempdir().unwrap();
        let root = init_plain_repo(temp.path(), "project");
        let child = init_plain_repo(&root, "platform");
        let candidate = init_plain_repo(&child, "sdk");
        let replacement = init_plain_repo(&root, "replacement");
        let db = temp.path().join("catalog.sqlite3");
        let mut registry = Registry::open(&db).unwrap();
        let parent = registry.register(&root, None).unwrap();
        let scope = registry.attach_nested_repos(parent, &[child]).unwrap()[0];
        let mut h = Harness::open(&db);
        let owner = h.workspace.repo(parent).unwrap().target.clone();
        let preview = h.workspace.repo(scope).unwrap().target.clone();
        registry.repair_path(scope, &replacement).unwrap();
        let before = registry.board().unwrap();
        h.workspace.adopt_scanned(
            owner,
            preview,
            vec![candidate],
            NestedAdoptMode::NewGroup("stale".into()),
        );
        h.wait(
            "recheck the current registration in the transaction",
            |ws| ws.pending_nested_imports == 0,
        );
        assert_eq!(
            h.workspace.message.as_deref(),
            Some(githalo::tr!(NESTED_RESCAN_CHANGED))
        );
        assert_eq!(registry.board().unwrap(), before);
    }

    #[test]
    fn removed_git_marker_cannot_import_the_enclosing_checkout_or_create_a_group() {
        let temp = tempdir().unwrap();
        let root = init_plain_repo(temp.path(), "project");
        let inner = init_plain_repo(&root, "service");
        let leaf = init_plain_repo(&inner, "sdk");
        let mut h = Harness::open(&temp.path().join("catalog.sqlite3"));
        let id = h.add_repo(&root, None);
        h.wait("initial state", settled);
        let owner = h.workspace.repo(id).unwrap().target.clone();
        fs::rename(leaf.join(".git"), leaf.join(".saved")).unwrap();
        h.workspace.message = None;
        h.workspace.adopt_scanned(
            owner.clone(),
            owner,
            vec![leaf],
            NestedAdoptMode::NewGroup("unwanted".into()),
        );
        h.wait("reject an invalidated scan", |w| {
            w.pending_nested_imports == 0
        });
        assert_eq!(
            h.workspace.message.as_deref(),
            Some(githalo::tr!(NESTED_RESCAN_CHANGED))
        );
        assert_eq!(h.workspace.repos.len(), 1);
        assert!(h.workspace.groups.iter().all(|g| g.name != "unwanted"));
    }
}

#[cfg(feature = "desktop")]
mod working_edit {
    use super::*;
    use githalo::{
        project_files::ProjectFileSave,
        staging::{ChangeDiff, DiffSide, WorkingEditSource},
        workspace::DailyAction,
    };
    use std::sync::Arc;

    fn review(dir: &Path) -> (Harness, Arc<ChangeDiff>, WorktreeId) {
        let root = dir.canonicalize().unwrap();
        let a = clone_worktree(&root, Path::new(BUNDLE), "edit", "base");
        let b = clone_worktree(&root, Path::new(BUNDLE), "elsewhere", "upstream");
        git(&a, &["config", "core.autocrlf", "false"]);
        fs::write(a.join(MAIN_FILE), "staged\r\n").unwrap();
        git(&a, &["add", "--", MAIN_FILE]);
        fs::write(a.join(MAIN_FILE), "original\r\n").unwrap();
        let database = root.join("catalog.sqlite3");
        let mut r = Registry::open(&database).unwrap();
        r.register(&a, None).unwrap();
        let other = r.register(&b, None).unwrap();
        drop(r);
        let mut h = Harness::open(&database);
        h.workspace.dispatch(Action::ShowPanel(Panel::Commit));
        h.wait("editable changes", settled);
        h.workspace.dispatch(Action::Daily(DailyAction::OpenChange {
            snapshot: h.workspace.daily.changes.clone().unwrap(),
            side: DiffSide::Unstaged,
            path: MAIN_FILE.into(),
        }));
        h.wait("verified diff", settled);
        let shown = h.workspace.daily.diff.clone().unwrap();
        (h, shown, other)
    }

    fn save(h: &mut Harness, source: &Arc<ChangeDiff>, text: &str) -> Result<(), String> {
        let expected = h
            .workspace
            .open_project_files
            .iter()
            .find(|f| f.path == Path::new(MAIN_FILE))
            .unwrap()
            .version
            .unwrap();
        let rx = h.workspace.save_working_edit(
            source.clone(),
            ProjectFileSave {
                path: MAIN_FILE.into(),
                expected,
                content: text.to_owned(),
            },
        );
        let deadline = Instant::now() + WAIT;
        while rx.is_empty() {
            let update = h.receive("save from diff", deadline);
            h.workspace.apply(update);
        }
        rx.try_recv().unwrap()
    }

    #[test]
    fn consecutive_saves_refresh_only_the_working_tree_and_refuse_external_edits() {
        let dir = tempdir().unwrap();
        let (mut h, shown, _) = review(dir.path());
        let repo = &shown.worktree.root;
        let hash = git(repo, &["rev-parse", ":src/main.rs"]);
        let base = h
            .workspace
            .install_working_edit(WorkingEditSource::prepare(shown.clone()).unwrap())
            .unwrap();
        assert_eq!(base.text, "staged\n");
        assert_eq!(h.workspace.panel, Panel::Commit);
        assert_eq!(h.workspace.open_project_files.len(), 1);
        assert!(!h.workspace.open_project_files[0].preview);
        for contents in ["第一次\r\n", "第二次\r\n"] {
            save(&mut h, &shown, contents).unwrap();
            h.wait("diff after save", settled);
            assert_eq!(fs::read(repo.join(MAIN_FILE)).unwrap(), contents.as_bytes());
            assert!(
                h.workspace
                    .daily
                    .diff
                    .as_ref()
                    .unwrap()
                    .text
                    .contains(contents.trim())
            );
            assert_eq!(git(repo, &["rev-parse", ":src/main.rs"]), hash);
        }
        fs::write(repo.join(MAIN_FILE), "external edit\n").unwrap();
        assert!(save(&mut h, &shown, "must not overwrite").is_err());
        assert_eq!(fs::read(repo.join(MAIN_FILE)).unwrap(), b"external edit\n");
    }

    #[test]
    fn switching_repositories_discards_late_edit_preparation() {
        let dir = tempdir().unwrap();
        let (mut h, shown, other) = review(dir.path());
        let prepared = WorkingEditSource::prepare(shown).unwrap();
        h.workspace.dispatch(Action::Select(other));
        assert!(h.workspace.install_working_edit(prepared).is_err());
        assert!(h.workspace.open_project_files.is_empty());
        assert_eq!(h.workspace.selected, Some(other));
    }

    #[test]
    fn an_external_branch_switch_at_the_same_commit_invalidates_save() {
        let dir = tempdir().unwrap();
        let (mut h, shown, _) = review(dir.path());
        h.workspace
            .install_working_edit(WorkingEditSource::prepare(shown.clone()).unwrap())
            .unwrap();
        git(&shown.worktree.root, &["switch", "-c", "other"]);
        assert!(save(&mut h, &shown, "wrong branch").is_err());
        assert_eq!(
            fs::read(shown.worktree.root.join(MAIN_FILE)).unwrap(),
            b"original\r\n"
        );
    }
}

#[test]
fn missing_worktrees_settle_after_a_burst_of_refreshes() {
    let tmp = tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let db = base.join("board.sqlite3");
    let root = base.join("offline");
    let mut reg = Registry::open(&db).unwrap();
    let owner = reg.register(&root, None).unwrap();
    let children: Vec<_> = (0..103).map(|i| root.join(format!("module-{i}"))).collect();
    reg.attach_nested_repos(owner, &children).unwrap();
    let mut h = Harness::open(&db);
    h.wait("finish initial offline reads", |ws| {
        settled(ws)
            && ws
                .repos
                .iter()
                .all(|r| r.unavailable() && !r.is_dirty_loading())
    });
    let ws = &mut h.workspace;
    assert_eq!(ws.selected, Some(owner));
    assert_eq!(ws.repos.len(), 104);
    for _ in 0..50 {
        ws.dispatch(Action::RefreshActive);
    }
    let deadline = Instant::now() + WAIT;
    let mut replies = 0;
    let mut count = std::collections::BTreeMap::new();
    while h.workspace.repos.iter().any(|r| r.loading) {
        let update = h.receive("coalesce overlapping offline checks", deadline);
        let id = h.workspace.status_update_target(&update);
        let repaint = h.workspace.apply_to_view(update);
        replies += 1;
        assert!(replies < 512, "background replies did not settle");
        if let Some(id) = id {
            let n = count.entry(id).or_insert(0);
            *n += 1;
            assert!(*n <= 2, "multiple follow-up checks for {id:?}");
            if id != owner {
                assert!(!repaint, "unchanged background error woke the window");
            }
        }
        // Simulate the branch drawer checking for work after every update.
        assert!(!h.workspace.ensure_initial_branch_read());
    }
    assert_eq!(count.len(), 104);
    assert!(settled(&h.workspace));
    init_plain_repo(&base, "offline");
    h.workspace.dispatch(Action::Select(owner));
    h.wait("recheck the active path", |ws| {
        settled(ws) && !ws.active_repo_unavailable()
    });
    assert!(!h.workspace.history_failed && h.workspace.commits.is_empty());
}

#[test]
fn head_history_distinguishes_a_missing_checkout_from_an_unborn_branch() {
    let tmp = tempdir().unwrap();
    let parent = clone_worktree(tmp.path(), Path::new(BUNDLE), "parent", "base");
    let child = parent.join("child");
    let read = || githalo::history::recent_for_branch(&child, 5, Some("HEAD"));
    assert!(read().is_err());
    fs::create_dir(&child).unwrap();
    // Git discovery must not silently show the parent's log mid-rebuild.
    assert!(read().is_err());
    git(&child, &["init", "-q"]);
    assert!(read().unwrap().is_empty());
}

#[test]
fn identical_files_in_a_replacement_checkout_do_not_authorize_stale_writes() {
    use githalo::project_files::ProjectFileSave;
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "child", "base");
    let next = clone_worktree(&root, Path::new(BUNDLE), "next", "base");
    let path = PathBuf::from(MAIN_FILE);
    let original = fs::read(repo.join(&path)).unwrap();
    let mut h = Harness::open(&root.join("board.sqlite3"));
    h.add_repo(&repo, None);
    h.workspace.dispatch(Action::ShowPanel(Panel::ProjectFiles));
    h.workspace.dispatch(Action::OpenProjectFile(path.clone()));
    h.wait("open editor in original checkout", |ws| {
        settled(ws) && ws.daily.changes.is_some() && ws.open_project_files[0].version.is_some()
    });
    let draft = ProjectFileSave {
        path: path.clone(),
        expected: h.workspace.open_project_files[0].version.unwrap(),
        content: "draft".into(),
    };
    let move_checkout = |name: &str| {
        let dest = root.join(name);
        // Background Git reads can briefly hold the directory open after
        // the editor is ready. Retry only the fixture move on Windows.
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
            for delay in [10, 20, 40, 80, 160, 320] {
                match fs::rename(&repo, &dest) {
                    Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                        thread::sleep(Duration::from_millis(delay));
                    }
                    result => return result.unwrap(),
                }
            }
        }
        fs::rename(&repo, dest).unwrap();
    };
    move_checkout("old");
    fs::rename(next, &repo).unwrap();
    assert_eq!(fs::read(repo.join(&path)).unwrap(), original);
    let reply = h.workspace.save_project_files(vec![draft]);
    h.wait("reject stale save", |_| !reply.is_empty());
    assert!(reply.try_recv().unwrap().is_err());
    for action in [
        Action::CreateProjectFile("new.txt".into()),
        Action::CreateProjectDir("new-dir".into()),
        Action::RenameProjectEntry {
            from: path.clone(),
            to: "renamed".into(),
        },
        Action::DeleteProjectEntry(path.clone()),
    ] {
        h.workspace.message = None;
        h.workspace.dispatch(action);
        h.wait("reject stale entry mutation", |ws| ws.message.is_some());
    }
    assert_eq!(fs::read(repo.join(&path)).unwrap(), original);
    for name in ["new.txt", "new-dir", "renamed"] {
        assert!(!repo.join(name).exists());
    }

    move_checkout("holding");
    h.workspace.dispatch(Action::RefreshActive);
    h.wait("suspend the open editor", |ws| {
        settled(ws) && ws.active_repo_unavailable()
    });
    assert_eq!(h.workspace.active_project_file.as_ref(), Some(&path));
    let revision = h.workspace.open_project_files[0].revision;
    fs::rename(root.join("holding"), &repo).unwrap();
    fs::write(repo.join(&path), "rebuilt").unwrap();
    h.workspace.dispatch(Action::RefreshActive);
    h.wait("refresh open files after recovery", |ws| {
        settled(ws) && !ws.active_repo_unavailable() && ws.open_project_files[0].revision > revision
    });
    assert_eq!(h.workspace.active_project_file.as_ref(), Some(&path));
    assert!(matches!(&h.workspace.open_project_files[0].content,
        Some(githalo::workspace::ProjectFileContent::Text { content, .. }) if content == "rebuilt"));
}

#[test]
fn rebuilding_nested_checkouts_suspends_reads_and_recovers_without_a_fetch() {
    use githalo::workspace::{ComparisonIssue, DailyAction, RecoveryPhase};
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let db = root.join("registry.sqlite3");
    let parent = clone_worktree(&root, Path::new(BUNDLE), "parent", "base");
    let tree = parent.join("generated");
    fs::create_dir(&tree).unwrap();
    let a = clone_worktree(&tree, Path::new(BUNDLE), "a", "local");
    let b = clone_worktree(&tree, Path::new(BUNDLE), "b", "local");
    let mut reg = Registry::open(&db).unwrap();
    let owner = reg.register(&parent, None).unwrap();
    let children = reg.attach_nested_repos(owner, &[a.clone(), b]).unwrap();
    let other = reg.register(&root.join("unrelated"), None).unwrap();
    let (first, second) = (children[0], children[1]);
    fs::write(a.join("dirty"), "before").unwrap();
    let mut h = Harness::open(&db);
    h.workspace.dispatch(Action::Select(first));
    h.wait("show a healthy child", |ws| {
        settled(ws) && ws.daily.changes.is_some()
    });
    let target = h.workspace.active_target().unwrap().clone();
    assert_eq!(target.root, a);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
    assert!(h.workspace.daily.branches.is_some());
    assert_eq!(h.workspace.tab_indicators().changes.unwrap().files, 1);

    fs::rename(&tree, root.join("old")).unwrap();
    h.workspace.dispatch(Action::RefreshActive);
    // The visible frame is still the old, internally consistent snapshot.
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
    h.wait("report the whole unavailable subtree", |ws| {
        settled(ws)
            && children
                .iter()
                .all(|id| ws.repo(*id).unwrap().unavailable())
    });
    assert_eq!(h.workspace.active_target(), Some(&target));
    assert_eq!(h.workspace.nested[&owner].children, children);
    assert!(h.workspace.history_failed && h.workspace.commits.is_empty());
    assert!(h.workspace.daily.changes.is_none() && h.workspace.daily.branches.is_none());
    assert!(h.workspace.tab_indicators().changes.is_none());
    assert!(h.workspace.repo(first).unwrap().branch_summary.is_none());
    assert!(h.workspace.repo(first).unwrap().local_changes.is_none());
    for _ in 0..100 {
        assert!(!h.workspace.ensure_initial_branch_read());
    }
    h.workspace
        .dispatch(Action::Daily(DailyAction::LoadBranches));
    assert!(!h.workspace.daily.branches_loading);

    // Recreating a directory alone is not enough, even inside another checkout.
    fs::create_dir_all(&a).unwrap();
    h.workspace.dispatch(Action::FetchRepo(first));
    h.wait("failed fetch reports the local problem", settled);
    assert_eq!(
        h.workspace.repo(first).unwrap().comparison_issue(),
        Some(ComparisonIssue::Unavailable)
    );
    h.workspace.dispatch(Action::Select(owner));
    h.wait("parent still works", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    h.workspace.dispatch(Action::Select(first));
    assert!(h.workspace.commits.is_empty());
    h.wait("missing child remains idle", settled);
    assert!(h.workspace.active_repo_unavailable());
    clone_worktree(&tree, Path::new(BUNDLE), "a", "upstream");
    h.workspace.dispatch(Action::RetryHistory);
    assert!(h.workspace.repo(first).unwrap().loading);
    assert!(!h.workspace.repo(first).unwrap().fetching);
    assert!(!h.workspace.repo(other).unwrap().loading);
    assert!(h.workspace.active_repo_unavailable());
    h.wait(
        "open the active tab before the last checkout is ready",
        settled,
    );
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(UPSTREAM));
    assert!(h.workspace.repo(second).unwrap().unavailable());
    assert_eq!(h.workspace.recovery_phase(), Some(RecoveryPhase::FollowUp));
    let page = h.workspace.commits.clone();
    clone_worktree(&tree, Path::new(BUNDLE), "b", "base");
    h.workspace.recheck_recovery();
    assert!(h.workspace.repo(second).unwrap().loading);
    assert!(!h.workspace.repo(first).unwrap().loading);
    assert!(!h.workspace.repo(other).unwrap().loading);
    h.wait("finish the remaining checkout only", |ws| {
        settled(ws) && !ws.repo(second).unwrap().unavailable()
    });
    let ws = &h.workspace;
    assert_eq!(ws.recovery_phase(), None);
    assert!(std::sync::Arc::ptr_eq(&page, &ws.commits));
    assert_eq!(ws.active_target(), Some(&target));
    assert_eq!(ws.selected_commit.as_deref(), Some(UPSTREAM));
    assert_eq!(ws.active_branch(), Some("upstream"));
    assert_eq!(ws.repo(second).unwrap().branch, "base");
    assert_eq!(
        ws.daily.branches.as_ref().unwrap().head_oid(),
        Some(UPSTREAM)
    );
    assert_eq!(ws.tab_indicators().changes.unwrap().files, 0);
    assert!(!ws.history_failed && ws.daily.error.is_none() && ws.message.is_none());
    assert!(ws.repo(other).unwrap().unavailable());
    assert!(ws.repos.iter().all(|r| r.last_fetch.is_none()));
    assert_eq!(reg.board().unwrap().nested[&owner].children, children);
}

#[test]
fn a_reappearing_empty_checkout_stays_readable_while_its_first_branch_arrives() {
    use githalo::workspace::RecoveryPhase;

    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let db = root.join("board.sqlite3");
    let path = root.join("checkout");
    let id = Registry::open(&db).unwrap().register(&path, None).unwrap();
    let mut h = Harness::open(&db);
    h.wait("offline status", settled);
    assert_eq!(h.workspace.recovery_phase(), Some(RecoveryPhase::Missing));
    init_plain_repo(&root, "checkout");
    h.workspace.recheck_recovery();
    h.wait("open an actual empty repository", settled);
    assert_eq!(h.workspace.recovery_phase(), Some(RecoveryPhase::FollowUp));
    assert!(!h.workspace.active_repo_unavailable());
    assert!(!h.workspace.history_failed && h.workspace.commits.is_empty());

    // A clone can have a symbolic HEAD before any of its refs are present.
    let reference = git(&path, &["symbolic-ref", "HEAD"]);
    successful_git(
        git_command(&path)
            .args(["fetch", "--no-tags"])
            .arg(githalo::platform::git_path(Path::new(BUNDLE)))
            .arg("refs/heads/base"),
    );
    git(&path, &["update-ref", reference.trim(), "FETCH_HEAD"]);
    h.workspace.recheck_recovery();
    h.wait("refresh the now populated branch", |ws| {
        settled(ws) && ws.selected_commit.as_deref() == Some(BASE)
    });
    assert_eq!(h.workspace.recovery_phase(), None);
    h.workspace.recheck_recovery();
    assert!(!h.workspace.repo(id).unwrap().loading);
}

#[test]
fn selecting_an_unavailable_tab_rechecks_it_and_ignores_late_reads_after_switching() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let db = root.join("tabs.sqlite3");
    let mut reg = Registry::open(&db).unwrap();
    let active = reg
        .register(
            &clone_worktree(&root, Path::new(BUNDLE), "active", "base"),
            None,
        )
        .unwrap();
    let other = reg.register(&root.join("other"), None).unwrap();
    let mut h = Harness::open(&db);
    h.wait("read offline tab status", settled);
    let target = h.workspace.repo(other).unwrap().target.clone();
    let select = |ws: &mut Workspace| {
        assert!(ws.activate_bookmark(Some(&target), Panel::Repositories, Default::default(), None));
    };
    select(&mut h.workspace);
    h.wait("let the first local retry fail", settled);
    assert!(h.workspace.active_repo_unavailable());
    clone_worktree(&root, Path::new(BUNDLE), "other", "local");
    h.workspace.dispatch(Action::Select(other));
    assert!(h.workspace.repo(other).unwrap().loading);
    h.workspace.dispatch(Action::Select(active));
    h.wait("finish the hidden tab's recovery", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    assert_eq!(h.workspace.repo(other).unwrap().branch, "local");
    select(&mut h.workspace);
    h.wait("show recovered tab", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
    assert_eq!(h.workspace.active_branch(), Some("local"));
}

#[test]
fn unavailable_roots_skip_branch_counts_and_recover_on_refresh() {
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("missing.db");
    let root = tmp.path().canonicalize().unwrap();
    let mut registry = Registry::open(&db).unwrap();
    registry
        .register(&init_plain_repo(&root, "current"), None)
        .unwrap();
    let missing = registry.register(&root.join("missing"), None).unwrap();
    let mut h = Harness::open(&db);
    h.wait("get missing status", |ws| {
        ws.repo(missing)
            .is_some_and(|r| !r.loading && r.has_status())
    });
    let row = h.workspace.repo(missing).unwrap();
    assert_eq!(
        row.comparison_issue(),
        Some(githalo::workspace::ComparisonIssue::Unavailable)
    );
    assert!(!row.summary_pending() && row.branch_counts_stale());
    init_plain_repo(&root, "missing");
    h.workspace.dispatch(Action::RefreshRepo(missing));
    h.wait("verify restored paths", |ws| {
        ws.repo(missing).is_some_and(|r| {
            !r.loading
                && !r.summary_pending()
                && !r.branch_counts_stale()
                && r.branch_summary.is_some()
        })
    });
}

#[test]
fn directory_views_switch_without_reloading_and_persist_independently() {
    use githalo::workspace::DirectoryScope;
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("views.db");
    let owner = init_plain_repo(tmp.path(), "workspace");
    let web1 = init_plain_repo(&owner, "source/common/web");
    let web2 = init_plain_repo(&owner, "source/mobile/web");
    let other = init_plain_repo(&owner, "source/common/api");
    let mut reg = Registry::open(&db).unwrap();
    let group = reg.create_group("develop").unwrap();
    let parent = reg.register(&owner, None).unwrap();
    let ids = reg
        .attach_nested_repos(parent, &[web1, web2, other])
        .unwrap();
    for &i in &ids {
        reg.add_member(i, group).unwrap();
    }
    let before = reg.board().unwrap();
    let mut h = Harness::open(&db);
    let g = DirectoryScope::Group(Some(group));
    let p = DirectoryScope::Parent(parent);
    assert!(!h.workspace.directory_mode(p) && !h.workspace.directory_mode(g));
    let version = h.workspace.catalog_version;
    let selected = h.workspace.selected;
    for enabled in [true, false, true] {
        h.workspace.dispatch(Action::SetDirectoryMode(p, enabled));
        assert_eq!(h.workspace.directory_mode(p), enabled);
        assert_eq!(h.workspace.catalog_version, version);
        assert_eq!(h.workspace.selected, selected);
    }
    h.wait("materialize nested paths", |ws| {
        ws.directory_ready_in(None, p)
    });
    h.workspace.dispatch(Action::SetDirectoryExpanded(
        p,
        "source/common".into(),
        false,
    ));
    h.workspace.dispatch(Action::SetDirectoryMode(g, true));
    h.workspace
        .dispatch(Action::SetDirectoryExpanded(g, "mobile".into(), false));
    h.workspace.dispatch(Action::SetDirectoryMode(g, false));
    assert!(h.workspace.directory_view(g).unwrap().path_visible(ids[1]));
    assert!(!h.workspace.directory_view(p).unwrap().path_visible(ids[0]));
    h.workspace.dispatch(Action::Reload);
    h.wait("persist visible modes", |ws| ws.catalog_version > version);
    drop(h);
    let h = Harness::open(&db);
    assert!(h.workspace.directory_mode(p));
    assert!(!h.workspace.directory_mode(g));
    assert!(
        h.workspace
            .directory_view(g)
            .unwrap()
            .collapsed
            .contains("mobile")
    );
    assert!(
        h.workspace
            .directory_view(p)
            .unwrap()
            .collapsed
            .contains("source/common")
    );
    assert_eq!(h.workspace.nested_label(parent, ids[0]), None);
    let after = reg.board().unwrap();
    assert_eq!(after.worktrees, before.worktrees);
    assert_eq!(after.nested, before.nested);
    assert_eq!(after.groups, before.groups);
    assert!(after.containers.is_empty());
}

#[test]
fn directory_drop_inside_registered_parent_preserves_parent_and_only_adds_choices() {
    use githalo::workspace::DirectoryScope;
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("inner.db");
    let owner = init_plain_repo(tmp.path(), "workspace");
    let api = init_plain_repo(&owner, "sources/services/api");
    let web = init_plain_repo(&owner, "sources/client/web");
    let ignored = init_plain_repo(&owner, "sources/other/unselected");
    let mut reg = Registry::open(&db).unwrap();
    let parent = reg.register(&owner, None).unwrap();
    let first = reg
        .attach_nested_repos(parent, std::slice::from_ref(&api))
        .unwrap()[0];
    let mut h = Harness::open(&db);
    let drop_dir = || Action::AddRepos {
        paths: vec![owner.join("sources")],
        group: None,
    };
    h.workspace.dispatch(drop_dir());
    h.wait("find a folder inside a registered checkout", |ws| {
        ws.container_discovery.is_some()
    });
    let d = h.workspace.container_discovery.take().unwrap();
    assert_eq!(d.repos.len(), 2);
    assert!(d.repos.iter().any(|r| r.root == web));
    assert!(d.repos.iter().any(|r| r.root == ignored));
    let target = d.enclosing.unwrap();
    assert_eq!(target.id, parent);
    h.workspace.adopt_scanned(
        target.clone(),
        target,
        vec![web.clone()],
        NestedAdoptMode::ByDirectory,
    );
    h.wait("attach only checked roots", |ws| {
        ws.pending_nested_imports == 0
    });
    assert!(h.workspace.directory_mode(DirectoryScope::Parent(parent)));
    assert!(h.workspace.nested[&parent].children.contains(&first));
    let after = reg.board().unwrap();
    assert_eq!(after.worktrees.len(), 3);
    assert!(after.groups.is_empty());
    assert!(!after.worktrees.iter().any(|r| r.root == ignored));
    assert_eq!(after.nested[&parent].children.len(), 2);
}

#[test]
fn group_view_inherits_across_parents_and_isolates_shared_members_after_restart() {
    use githalo::workspace::DirectoryScope;
    let temp = tempdir().unwrap();
    let db = temp.path().join("group-views.sqlite");
    let mut registry = Registry::open(&db).unwrap();
    let group = registry.create_group("site").unwrap();
    let other = registry.create_group("another").unwrap();
    let root = init_plain_repo(temp.path(), "shared");
    let parent = registry.register(&root, Some(group)).unwrap();
    registry.add_member(parent, other).unwrap();
    let ids = registry
        .attach_nested_repos(
            parent,
            &[
                init_plain_repo(&root, "client/web"),
                init_plain_repo(&root, "admin/web"),
            ],
        )
        .unwrap();
    let g = DirectoryScope::Group(Some(group));
    let p = DirectoryScope::Parent(parent);
    let mut h = Harness::open(&db);
    let group_view = |ws: &Workspace| {
        ws.group_directory_selection(ws.groups.iter().find(|g| g.id == Some(group)).unwrap())
    };
    let sync = |h: &mut Harness| {
        let v = h.workspace.catalog_version;
        h.workspace.dispatch(Action::Reload);
        h.wait("flush the directory settings", |ws| ws.catalog_version > v);
    };
    // This is an ordinary group with only one direct member. Use the legacy
    // parent preference until the group gets an explicit choice.
    h.workspace.dispatch(Action::SetDirectoryMode(p, true));
    assert_eq!(group_view(&h.workspace), Some(true));
    let version = h.workspace.catalog_version;
    h.workspace.dispatch(Action::SetDirectoryMode(g, false));
    assert_eq!(h.workspace.catalog_version, version);
    assert!(!h.workspace.directory_mode_in(Some(group), p));
    assert!(h.workspace.directory_mode_in(Some(other), p));
    assert_eq!(
        h.workspace.directory_label(Some(group), p, ids[0]),
        Some("client/web")
    );
    assert_eq!(h.workspace.directory_label(Some(other), p, ids[0]), None);
    sync(&mut h);
    drop(h);
    let second = init_plain_repo(temp.path(), "second");
    let second_id = registry.register(&second, Some(group)).unwrap();
    registry
        .attach_nested_repos(
            second_id,
            &[
                init_plain_repo(&second, "services/a"),
                init_plain_repo(&second, "libraries/b"),
            ],
        )
        .unwrap();
    let second_scope = DirectoryScope::Parent(second_id);
    let mut h = Harness::open(&db);
    assert_eq!(group_view(&h.workspace), Some(false));
    assert!(!h.workspace.directory_mode_in(Some(group), second_scope));
    assert!(h.workspace.directory_mode_in(Some(other), p));

    let one = |enabled| Action::SetMemberDirectoryMode {
        group: Some(group),
        parent,
        enabled,
    };
    h.workspace.dispatch(one(true));
    assert_eq!(group_view(&h.workspace), None);
    h.workspace.dispatch(one(false));
    assert!(h.workspace.directory_mode_in(Some(other), p));
    h.workspace.dispatch(one(true));
    sync(&mut h);
    drop(h);
    let mut h = Harness::open(&db);
    assert_eq!(group_view(&h.workspace), None);
    assert!(h.workspace.directory_mode_in(Some(group), p));
    assert!(!h.workspace.directory_mode_in(Some(group), second_scope));
    // Reapplying the same group default must also clear individual exceptions.
    h.workspace.dispatch(Action::SetDirectoryMode(g, false));
    assert_eq!(group_view(&h.workspace), Some(false));
    h.workspace.dispatch(one(true));
    h.workspace.dispatch(Action::SetDirectoryMode(g, false));
    h.workspace.dispatch(Action::SetDirectoryMode(g, true));
    h.workspace
        .dispatch(Action::SetDirectoryExpanded(p, "admin".into(), false));
    h.workspace.dispatch(Action::RenameGroup {
        id: group,
        name: "site renamed".into(),
    });
    h.wait("rename after choosing group layout", |ws| {
        ws.groups.iter().any(|g| g.name == "site renamed")
    });
    drop(h);
    let h = Harness::open(&db);
    assert_eq!(group_view(&h.workspace), Some(true));
    assert!(h.workspace.directory_mode_in(Some(group), second_scope));
    assert!(
        h.workspace
            .directory_view(p)
            .unwrap()
            .collapsed
            .contains("admin")
    );
    assert_eq!(registry.board().unwrap().nested[&parent].children, ids);
}

#[test]
fn empty_group_remembers_future_layout_even_before_any_subfolders_exist() {
    use githalo::workspace::DirectoryScope;
    let temp = tempdir().unwrap();
    let db = temp.path().join("empty-group.db");
    let mut h = Harness::open(&db);
    let group = h.create_group("later");
    let scope = DirectoryScope::Group(Some(group));
    h.workspace.dispatch(Action::SetDirectoryMode(scope, true));
    let v = h.workspace.catalog_version;
    h.workspace.dispatch(Action::Reload);
    h.wait("save an empty group view", |ws| ws.catalog_version > v);
    drop(h);
    let mut registry = Registry::open(&db).unwrap();
    let r = init_plain_repo(temp.path(), "project");
    let parent = registry.register(&r, Some(group)).unwrap();
    registry
        .attach_nested_repos(
            parent,
            &[
                init_plain_repo(&r, "app/main"),
                init_plain_repo(&r, "tools/cli"),
            ],
        )
        .unwrap();
    let h = Harness::open(&db);
    assert!(
        h.workspace
            .directory_mode_in(Some(group), DirectoryScope::Parent(parent))
    );
}

#[test]
fn cross_hash_search_is_local_date_independent_typed_and_cancellable() {
    use githalo::cross_history::{Query, Results, Stage};
    use githalo::worktree::WorktreeTarget;
    use std::sync::atomic::{AtomicBool, Ordering};
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "first", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "second", "local");
    let targets = vec![a.clone(), b]
        .into_iter()
        .enumerate()
        .map(|(i, root)| WorktreeTarget {
            id: WorktreeId::new(i as i64 + 1).unwrap(),
            path_revision: 1,
            root,
        })
        .collect::<Vec<_>>();
    let query = |term: &str| Query::parse("2000-01-01", "2000-01-01", term).unwrap();
    let cancelled = AtomicBool::new(false);
    let prefix = LOCAL[..7].to_uppercase();
    assert_eq!(query(&prefix).hash_prefix().as_deref(), Some(&LOCAL[..7]));
    for term in [&LOCAL[..6], "#abcdef0", "--all", "123456g", &"e".repeat(65)] {
        assert!(query(term).hash_prefix().is_none());
    }
    let mut progress = Vec::new();
    let r = Results::default().search_progressive(
        targets.clone(),
        query(&prefix),
        1,
        &cancelled,
        false,
        |p, s| {
            if s.hash_count > 0 {
                progress.push((p.stage, s.hash_count));
            }
        },
    );
    assert_eq!(progress.first(), Some(&(Stage::Hashes, 1)));
    assert_eq!(r.hash_count, 2);
    assert_eq!(r.hits.len(), 2);
    assert!(r.failures.is_empty());
    assert!(r.hits.iter().all(|h| h.oid == LOCAL));
    assert_ne!(r.hits[0].target.id, r.hits[1].target.id);
    let mut phases = Vec::new();
    let again = r.hashes_only().search_progressive(
        targets.clone(),
        Query::parse("2000-01-01", "2099-12-31", &prefix).unwrap(),
        10,
        &cancelled,
        true,
        |p, _| phases.push(p.stage),
    );
    assert!(phases.iter().all(|s| *s == Stage::Messages));
    assert_eq!(again.hash_count, 2);
    assert_eq!(
        Results::default()
            .search(targets.clone(), query(LOCAL), 100, &cancelled)
            .hits
            .len(),
        2
    );
    assert!(
        Results::default()
            .search(targets.clone(), query(&LOCAL[..6]), 100, &cancelled)
            .hits
            .is_empty()
    );
    for obj in ["HEAD^{tree}", "HEAD:src/main.rs"] {
        let id = git(&a, &["rev-parse", obj]);
        let r = Results::default().search(targets.clone(), query(id.trim()), 100, &cancelled);
        assert!(r.hits.is_empty());
        assert!(r.failures.is_empty());
    }
    Results::default().search_progressive(targets, query(LOCAL), 100, &cancelled, false, |p, _| {
        assert_eq!(p.stage, Stage::Hashes);
        cancelled.store(true, Ordering::Release);
    });
    assert!(cancelled.load(Ordering::Acquire));
}

#[test]
fn cross_hash_retry_keeps_successes_and_recovers_a_missing_worktree() {
    use githalo::cross_history::{Query, Results};
    use githalo::worktree::WorktreeTarget;
    use std::sync::atomic::AtomicBool;
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "good", "local");
    let b = root.join("not-available");
    let target = |id, root| WorktreeTarget {
        id: WorktreeId::new(id).unwrap(),
        path_revision: 1,
        root,
    };
    let good = target(1, a);
    let absent = target(2, b);
    let cancel = AtomicBool::new(false);
    let q = Query::parse("2000-01-01", "2000-01-01", LOCAL).unwrap();
    let initial = Results::default().search(vec![good, absent.clone()], q.clone(), 10, &cancel);
    assert_eq!(initial.hash_count, 1);
    assert_eq!(initial.failures.len(), 1);
    clone_worktree(&root, Path::new(BUNDLE), "not-available", "local");
    let finished = initial.search(vec![absent], q, 10, &cancel);
    assert_eq!(finished.hash_count, 2);
    assert_eq!(finished.hits.len(), 2);
    assert_ne!(finished.hits[0].target.id, finished.hits[1].target.id);
    assert!(finished.failures.is_empty());
}

#[test]
fn cross_hash_retry_checks_detached_prefixes_before_falling_back_to_fragments() {
    use githalo::cross_history::{Query, Results, Stage};
    use githalo::worktree::WorktreeTarget;
    use std::sync::atomic::AtomicBool;

    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let restored = WorktreeTarget {
        id: WorktreeId::new(1).unwrap(),
        root: root.join("restored"),
        path_revision: 1,
    };
    let cancel = AtomicBool::new(false);
    let query = |term: &str| Query::parse("2000-01-01", "2000-01-01", term).unwrap();
    let search_offline = |term| {
        let failed = Results::default().search(vec![restored.clone()], query(term), 10, &cancel);
        assert!(failed.failures.contains_key(&restored.id));
        assert!(failed.hits.is_empty());
        failed
    };
    let prefix = &LOCAL[..9];
    let suffix = &LOCAL[31..];
    let by_prefix = search_offline(prefix);
    let by_suffix = search_offline(suffix);
    // Retrying while still offline must leave the failure available for another attempt.
    let failed = by_prefix.search(vec![restored.clone()], query(prefix), 10, &cancel);
    assert!(failed.failures.contains_key(&restored.id));

    let repo = init_plain_repo(&root, "restored");
    git(
        &repo,
        &["fetch", "-q", "--no-tags", BUNDLE, "refs/heads/local"],
    );
    git(&repo, &["switch", "-q", "--detach", "FETCH_HEAD"]);
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]).trim(), LOCAL);
    assert!(git(&repo, &["for-each-ref"]).is_empty());
    let retry = |failed: Results, term: &str| {
        let mut stages = Vec::new();
        let found = failed.search_progressive(
            vec![restored.clone()],
            query(term),
            10,
            &cancel,
            false,
            |p, _| stages.push(p.stage),
        );
        assert!(found.failures.is_empty());
        assert_eq!(found.hash_count, 1);
        assert_eq!(found.hits.len(), 1);
        assert_eq!(found.hits[0].oid, LOCAL);
        assert_eq!(found.hits[0].target.id, restored.id);
        assert_eq!(found.fragment_search, term == suffix);
        stages
    };
    assert_eq!(retry(failed, prefix), [Stage::Hashes, Stage::Messages]);
    git(&repo, &["branch", "visible", "HEAD"]);
    assert_eq!(
        retry(by_suffix, suffix),
        [Stage::Hashes, Stage::Fragments, Stage::Messages]
    );
}

#[test]
fn cross_hash_fragments_find_old_suffixes_and_infixes_without_widening_messages() {
    use githalo::cross_history::{Query, Results, Stage};
    use githalo::worktree::WorktreeTarget;
    use std::sync::atomic::AtomicBool;
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let targets = ["release", "sandbox"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| WorktreeTarget {
            id: WorktreeId::new(i as i64 + 1).unwrap(),
            root: clone_worktree(&root, Path::new(BUNDLE), name, "local"),
            path_revision: 1,
        })
        .collect::<Vec<_>>();
    let cancel = AtomicBool::new(false);
    for (term, expected, fragment) in [
        (&LOCAL[..9], 2, false),
        (&LOCAL[31..], 2, true),
        (&LOCAL[12..21], 2, true),
        ("0000000000000000000000000000000000000000", 0, false),
    ] {
        let mut stages = Vec::new();
        let q = Query::parse("2000-01-01", "2000-01-01", &term.to_uppercase()).unwrap();
        let result = Results::default().search_progressive(
            targets.clone(),
            q,
            100,
            &cancel,
            false,
            |p, _| stages.push(p.stage),
        );
        assert_eq!(stages.contains(&Stage::Fragments), fragment);
        assert_eq!(result.hash_count, expected);
        assert!(result.hits.iter().all(|h| h.oid == LOCAL));
        assert!(result.failures.is_empty());
        assert_eq!(result.fragment_search, fragment);
    }
}

#[test]
fn cross_location_refreshes_only_the_recovered_worktree_after_a_valid_jump() {
    use githalo::workspace::ComparisonIssue;

    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let db = root.join("registry.sqlite3");
    let mut registry = Registry::open(&db).unwrap();
    let id = registry.register(&root.join("restored"), None).unwrap();
    let other = registry.register(&root.join("offline"), None).unwrap();
    drop(registry);
    let mut h = Harness::open(&db);
    h.wait("initial offline status", settled);
    let row = h.workspace.repo(id).unwrap();
    assert_eq!(row.comparison_issue(), Some(ComparisonIssue::Unavailable));
    let target = row.target.clone();
    let repo = clone_worktree(&root, Path::new(BUNDLE), "restored", "local");
    git(&repo, &["switch", "-q", "--detach", "HEAD"]);

    let mut stale = target.clone();
    stale.path_revision += 1;
    assert!(
        !h.workspace
            .activate_search_result(&stale, Default::default(), LOCAL.into())
    );
    assert!(
        !h.workspace
            .activate_search_result(&target, Default::default(), "invalid".into())
    );
    assert!(!h.workspace.repo(id).unwrap().loading);

    assert!(
        h.workspace
            .activate_search_result(&target, Default::default(), LOCAL.into())
    );
    assert!(h.workspace.repo(id).unwrap().loading);
    assert!(!h.workspace.repo(other).unwrap().loading);
    h.wait("open the result and refresh its local status", settled);
    let row = h.workspace.repo(id).unwrap();
    assert_eq!(row.comparison_issue(), Some(ComparisonIssue::Detached));
    assert_eq!(row.branch, &LOCAL[..8]);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
    assert_eq!(
        h.workspace.repo(other).unwrap().comparison_issue(),
        Some(ComparisonIssue::Unavailable)
    );

    assert!(
        h.workspace
            .activate_search_result(&target, Default::default(), LOCAL.into())
    );
    assert!(!h.workspace.repo(id).unwrap().loading);
}

#[test]
fn cross_location_retains_newer_rows_and_reuses_the_loaded_page() {
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = clone_worktree(&root, Path::new(BUNDLE), "first", "local");
    let b = clone_worktree(&root, Path::new(BUNDLE), "second", "local");
    let mut h = Harness::open(&root.join("registry.sqlite3"));
    let one = h.add_repo(&a, None);
    let two = h.add_repo(&b, None);
    h.workspace.dispatch(Action::Select(one));
    h.wait("load first", settled);
    let first = h.workspace.repo(one).unwrap().target.clone();
    let second = h.workspace.repo(two).unwrap().target.clone();
    let page = h.workspace.commits.clone();
    assert!(
        h.workspace
            .activate_search_result(&first, Default::default(), BASE.into())
    );
    assert!(std::sync::Arc::ptr_eq(&page, &h.workspace.commits));
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    assert!(
        h.workspace
            .activate_search_result(&second, Default::default(), BASE.into())
    );
    h.wait("cross repository jump", settled);
    assert_eq!(h.workspace.branch_filter.as_deref(), Some("HEAD"));
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(BASE));
    assert_eq!(h.workspace.commits.first().unwrap().oid, LOCAL);
    assert!(h.workspace.commit_position(BASE).unwrap() > 0);
    assert_eq!(git(&b, &["rev-parse", "HEAD"]).trim(), LOCAL);
    assert!(
        h.workspace
            .activate_search_result(&first, Default::default(), BASE.into())
    );
    h.workspace.dispatch(Action::SelectCommit(LOCAL.to_owned()));
    h.wait("manual selection wins", settled);
    assert_eq!(h.workspace.selected_commit.as_deref(), Some(LOCAL));
}
