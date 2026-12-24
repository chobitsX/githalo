//! Locate the clicked change in this commit without selecting another diff.
//! Keep the change list mounted until the whole ancestor chain is ready.
use super::*;
use std::time::Instant;

pub(super) struct Pending {
    pub(super) target: WorktreeTarget,
    pub(super) commit: String,
    pub(super) slow: bool,
    token: Arc<()>,
}

impl Snapshot {
    pub(in crate::ui) fn cancel_reveal(&mut self) {
        self.reveal = None;
    }
}

// Only the leading, already cached part is looked up on the UI thread.
// Each step is a relative path and the row within its parent directory.
struct Route {
    file: PathBuf,
    next_oid: String,
    steps: Vec<(PathBuf, usize)>,
    additions: Vec<(PathBuf, Directory)>,
    bytes: usize,
}

impl Route {
    fn new(file: &Path, commit: &str) -> Result<Self, Failure> {
        if file.as_os_str().len() > 4096 || file.components().count() > MAX_DEPTH + 1 {
            return Err(Failure::Limit);
        }
        if file.as_os_str().is_empty()
            || !file
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
        {
            return Err(Failure::Invalid);
        }
        Ok(Self {
            file: file.into(),
            next_oid: commit.into(),
            steps: Vec::new(),
            additions: Vec::new(),
            bytes: 0,
        })
    }

    fn parent(&self) -> &Path {
        self.steps
            .last()
            .map_or(Path::new(""), |step| step.0.as_path())
    }

    fn step(&mut self, dir: &Directory) -> Result<bool, Failure> {
        let parent = self.parent();
        let mut suffix = self
            .file
            .strip_prefix(parent)
            .map_err(|_| Failure::Invalid)?
            .iter();
        let name = suffix.next().ok_or(Failure::Invalid)?;
        let folder = suffix.next().is_some();
        let index = dir.position(name, folder).ok_or(Failure::Unavailable)?;
        let path = parent.join(name);
        if folder {
            self.next_oid = dir.entry(index).ok_or(Failure::Invalid)?.oid.into();
        }
        self.steps.push((path, index));
        Ok(!folder)
    }

    fn cached(&mut self, tree: &Tree) -> Result<bool, Failure> {
        while let Some(folder) = tree.folders.get(self.parent()) {
            if self.step(&folder.dir)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn complete(mut self, root: &Path, alive: impl Fn() -> bool + Sync) -> Result<Self, Failure> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let path = self.parent().to_owned();
            let dir = commit_tree::read_directory(root, &self.next_oid, || {
                alive() && Instant::now() < deadline
            })
            .map_err(|error| {
                if Instant::now() >= deadline {
                    Failure::Timeout
                } else {
                    error
                }
            })?;
            self.bytes += dir.memory_usage();
            if self.bytes > MAX_MEMORY {
                return Err(Failure::Limit);
            }
            let done = self.step(&dir)?;
            self.additions.push((path, dir));
            if done {
                return Ok(self);
            }
        }
    }
}

impl Tree {
    fn reveal(&mut self, mut route: Route) -> Result<usize, Failure> {
        let (file, index) = route.steps.pop().ok_or(Failure::Invalid)?;
        if file != route.file {
            return Err(Failure::Invalid);
        }
        if self.folders.len() + route.additions.len() > MAX_FOLDERS
            || self.bytes + route.bytes > MAX_MEMORY
        {
            return Err(Failure::Limit);
        }
        self.bytes += route.bytes;
        for (path, dir) in route.additions {
            self.folders.insert(
                path,
                Folder {
                    dir,
                    expanded: BTreeMap::new(),
                },
            );
        }
        for (path, slot) in route.steps {
            let parent = path.parent().ok_or(Failure::Invalid)?;
            self.folders
                .get_mut(parent)
                .ok_or(Failure::Invalid)?
                .expanded
                .insert(slot, path);
        }
        self.reindex();
        let parent = file.parent().ok_or(Failure::Invalid)?;
        let mut first = 0;
        for run in &self.runs {
            if run.parent == parent && (run.first..run.first + run.end - first).contains(&index) {
                return Ok(first + index - run.first);
            }
            first = run.end;
        }
        Err(Failure::Invalid)
    }
}

impl DesktopView {
    pub(super) fn can_reveal_snapshot(&self, target: &WorktreeTarget, commit: &str) -> bool {
        !self.snapshot.enabled
            && !self.history_details.holding
            && self.active_worktree() == Some(target)
            && self.workspace.selected_commits.len() == 1
            && self.workspace.selected_commit.as_deref() == Some(commit)
            && self
                .history_details
                .frame
                .primary()
                .is_some_and(|c| c.oid == commit)
    }

    pub(in crate::ui) fn reveal_snapshot_file(
        &mut self,
        target: &WorktreeTarget,
        commit: &str,
        path: &Path,
        cx: &mut Context<Self>,
    ) {
        if !self.can_reveal_snapshot(target, commit) {
            return;
        }
        self.snapshot.cancel_reveal();
        let mut route = match Route::new(path, commit) {
            Ok(route) => route,
            Err(e) => return self.reveal_failed(e, cx),
        };
        if self.snapshot.target.as_ref() == Some(target)
            && let Some(frame) = self
                .snapshot
                .frames
                .iter()
                .find(|frame| frame.oid == commit)
        {
            match route.cached(&frame.tree) {
                Ok(true) => return self.finish_reveal(target, commit, route, cx),
                Ok(false) => {}
                Err(e) => return self.reveal_failed(e, cx),
            }
        }
        let token = Arc::new(());
        let ticket = Arc::downgrade(&token);
        let delay = ticket.clone();
        self.snapshot.reveal = Some(Pending {
            target: target.clone(),
            commit: commit.into(),
            token,
            slow: false,
        });
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            if delay.strong_count() != 0 {
                let _ = weak.update(cx, |view, cx| {
                    if let Some(p) = &mut view.snapshot.reveal
                        && delay.ptr_eq(&Arc::downgrade(&p.token))
                    {
                        p.slow = true;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        let root = target.root.clone();
        cx.spawn(async move |weak, cx| {
            let live = ticket.clone();
            let result = cx
                .background_executor()
                .spawn(async move { route.complete(&root, || live.strong_count() != 0) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let Some(p) = view.snapshot.reveal.take() else {
                    return;
                };
                if !view.can_reveal_snapshot(&p.target, &p.commit) {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(route) => view.finish_reveal(&p.target, &p.commit, route, cx),
                    Err(error) => view.reveal_failed(error, cx),
                }
            });
        })
        .detach();
    }

    fn finish_reveal(
        &mut self,
        target: &WorktreeTarget,
        commit: &str,
        route: Route,
        cx: &mut Context<Self>,
    ) {
        let path = route.file.clone();
        let state = &mut self.snapshot;
        if state.target.as_ref() != Some(target) {
            *state = Snapshot::default();
            state.target = Some(target.clone());
        }
        if !state.restore(commit) {
            state.frames.push_front(Frame {
                oid: commit.into(),
                tree: Tree::default(),
                scroll: UniformListScrollHandle::new(),
                scrollbar: ListScrollbar::default(),
                selected: None,
            });
            state.frames.truncate(MAX_FRAMES);
        }
        let Some(frame) = state.frames.front_mut() else {
            return;
        };
        let row = match frame.tree.reveal(route) {
            Ok(row) => row,
            Err(error) => return self.reveal_failed(error, cx),
        };
        frame.selected = Some(path);
        frame.scroll.scroll_to_item(row, ScrollStrategy::Center);
        state.requested = commit.into();
        state.enabled = true;
        state.error = None;
        cx.notify();
    }

    fn reveal_failed(&mut self, failure: Failure, cx: &mut Context<Self>) {
        self.notice = Some(
            match failure {
                Failure::Limit => tr!(LOG_SNAPSHOT_LIMIT),
                Failure::Timeout => tr!(LOG_SNAPSHOT_TIMEOUT),
                _ => tr!(LOG_SNAPSHOT_LOCATE_FAILED),
            }
            .into(),
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ambiguous_or_excessively_deep_targets() {
        for invalid in ["", "../main.rs", "/main.rs", "./file.rs"] {
            assert!(Route::new(Path::new(invalid), "current").is_err());
        }
        assert!(
            Route::new(
                &Path::new(&"dir/".repeat(MAX_DEPTH + 1)).join("file"),
                "current"
            )
            .is_err()
        );
    }

    #[test]
    fn cold_and_cached_paths_reveal_the_same_file_and_preserve_siblings() {
        use std::process::Command;
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("demo");
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/git/fixtures/sync.bundle");
        let out = Command::new("git")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.path().join("gitconfig"))
            .args([
                "-c",
                "protocol.file.allow=always",
                "clone",
                "-q",
                "-b",
                "local",
            ])
            .arg(bundle)
            .arg(&root)
            .output()
            .unwrap();
        assert!(out.status.success());
        let commit = "2723c89e3dff59c2ac85d1de129abd5cbbc15f21";
        let file = Path::new("src/main.rs");
        let route = || Route::new(file, commit).unwrap();
        assert!(matches!(
            route().complete(&root, || false),
            Err(Failure::Cancelled)
        ));
        let mut tree = Tree::default();
        let chosen = tree
            .reveal(route().complete(&root, || true).unwrap())
            .unwrap();
        let (run, folder, index) = tree.row(chosen).unwrap();
        assert_eq!(run.parent.join(folder.dir.entry(index).unwrap().name), file);
        let bytes = tree.bytes;
        let mut other = Route::new(Path::new("README.md"), commit).unwrap();
        assert!(other.cached(&tree).unwrap());
        let readme = tree.reveal(other).unwrap();
        let (run, folder, index) = tree.row(readme).unwrap();
        assert_eq!(
            run.parent.join(folder.dir.entry(index).unwrap().name),
            Path::new("README.md")
        );
        assert!(tree.row(chosen).is_some());
        tree.folders
            .get_mut(Path::new(""))
            .unwrap()
            .expanded
            .clear();
        tree.reindex();
        let mut cached = route();
        assert!(cached.cached(&tree).unwrap());
        assert!(cached.additions.is_empty());
        assert_eq!(tree.reveal(cached).unwrap(), chosen);
        assert_eq!(tree.bytes, bytes);
        let mut missing = Route::new(Path::new("src/not-a-file"), commit).unwrap();
        assert_eq!(missing.cached(&tree), Err(Failure::Unavailable));
    }
}
