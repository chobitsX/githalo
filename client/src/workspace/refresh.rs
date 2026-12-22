//! Cheap hints for read-only refreshes. Worktree status and mutation checks
//! never depend on the hints. Unknown layouts fall back to Git.
use super::*;
use std::fs;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RefStamp {
    files: BTreeMap<PathBuf, (SystemTime, u64)>,
    head: Vec<u8>,
}

impl RefStamp {
    // Only plain checkouts with bounded loose refs. For linked checkouts,
    // reftables, WSL, an active operation or incomplete reads use Git.
    pub fn read(root: &Path) -> Option<Self> {
        if cfg!(windows) && crate::wsl::is_wsl_path(root) {
            return None;
        }
        let started = Instant::now();
        Self::read_local(root, || started.elapsed())
    }

    // Keep the layout checks independent of filesystem speed in tests.
    fn read_local(root: &Path, elapsed: impl Fn() -> Duration) -> Option<Self> {
        let git = root.join(".git");
        if !fs::symlink_metadata(&git).ok()?.is_dir() {
            return None;
        }
        for name in [
            "commondir",
            "worktrees",
            "reftable",
            "MERGE_HEAD",
            "REVERT_HEAD",
            "CHERRY_PICK_HEAD",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
            "BISECT_START",
        ] {
            if git.join(name).try_exists().ok()? {
                return None;
            }
        }
        let head = git.join("HEAD");
        if fs::symlink_metadata(&head).ok()?.len() > 4096 {
            return None;
        }
        let mut files = BTreeMap::new();
        let mut pending = Vec::new();
        for name in [
            "HEAD",
            "config",
            "config.worktree",
            "packed-refs",
            "shallow",
            "logs/refs/stash",
            "githalo-shelf",
            "info/grafts",
        ] {
            let path = git.join(name);
            if path.try_exists().ok()? {
                let meta = fs::symlink_metadata(&path).ok()?;
                if meta.is_symlink() {
                    return None;
                }
                files.insert(path, (meta.modified().ok()?, meta.len()));
            }
        }
        pending.push(git.join("refs"));
        let mut count = 0;
        while let Some(dir) = pending.pop() {
            if !fs::symlink_metadata(&dir).ok()?.is_dir() {
                return None;
            }
            for entry in fs::read_dir(dir).ok()? {
                count += 1;
                if count > 512 || elapsed() > Duration::from_millis(12) {
                    return None;
                }
                let entry = entry.ok()?;
                let meta = entry.metadata().ok()?;
                if meta.is_dir() {
                    pending.push(entry.path());
                } else if meta.is_file() {
                    files.insert(entry.path(), (meta.modified().ok()?, meta.len()));
                } else {
                    return None;
                }
            }
        }
        Some(Self {
            files,
            head: fs::read(head).ok()?,
        })
    }
}

#[derive(Default)]
pub(super) struct RefreshState {
    previous: Option<RefStamp>,
    checked: Option<Instant>,
    request: u64,
    running: bool,
    repeat: bool,
}

impl Workspace {
    pub(super) fn probe_refresh(&mut self, initial: bool) {
        let Some(target) = self.current_target() else {
            return;
        };
        if self.refresh.running {
            self.refresh.repeat = true;
            return;
        }
        let id = self.next_id();
        self.refresh.request = id;
        self.refresh.running = true;
        self.runtime
            .status
            .run(move || Event::RefProbe(id, initial, RefStamp::read(&target.root)));
    }

    pub(super) fn finish_refresh_probe(&mut self, id: u64, initial: bool, stamp: Option<RefStamp>) {
        if self.refresh.request != id {
            return;
        }
        self.refresh.running = false;
        let fresh = stamp.is_some()
            && stamp == self.refresh.previous
            && self
                .refresh
                .checked
                .is_some_and(|t| t.elapsed() < Duration::from_secs(30));
        if !fresh {
            self.refresh.checked = Some(Instant::now());
            self.refresh.previous = stamp;
        }
        if !initial {
            // A non-current branch can move without changing HEAD's status.
            if !fresh
                && let Some(id) = self.selected
                && self
                    .repo(id)
                    .is_some_and(|r| !r.loading && !r.summary_pending())
            {
                self.load_branch_counts(id);
            }
            if !fresh || self.commits.is_empty() {
                self.load_history();
            }
            if !fresh || self.daily.branches.is_none() {
                self.load_branches();
            }
            if !fresh || self.repo_ops.error.is_some() || self.cherry_pick.error.is_some() {
                self.load_cherry_pick_state();
                self.load_repo_op_states();
            }
            if !fresh || self.panel == Panel::Stash || self.stashes.snapshot.is_none() {
                self.load_stashes();
                self.load_shelves();
            }
            if !fresh || self.panel == Panel::Worktrees || self.repo_ops.worktrees.is_none() {
                self.load_worktrees(self.panel == Panel::Worktrees);
            }
            if self.active_linked.is_some() {
                self.load_active_linked_status();
            }
        }
        if std::mem::take(&mut self.refresh.repeat) {
            self.probe_refresh(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_checkout() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let git = temp.path().join(".git");
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        temp
    }

    #[test]
    fn ref_probe_falls_back_for_special_layouts_and_in_progress_operations() {
        let temp = plain_checkout();
        let git = temp.path().join(".git");
        let probe = || RefStamp::read_local(temp.path(), || Duration::ZERO);

        let first = probe().expect("plain checkout should have a stamp");
        fs::write(git.join("refs/heads/main"), "a".repeat(40)).unwrap();
        let updated = probe().expect("a loose ref should still allow a stamp");
        assert_ne!(updated, first);

        fs::write(git.join("MERGE_HEAD"), "b".repeat(40)).unwrap();
        assert!(probe().is_none());
        fs::remove_file(git.join("MERGE_HEAD")).unwrap();
        assert_eq!(probe(), Some(updated));
        fs::create_dir(git.join("reftable")).unwrap();
        assert!(probe().is_none());
    }

    #[test]
    fn ref_probe_respects_the_scan_time_limit() {
        let temp = plain_checkout();
        let probe = |ms| RefStamp::read_local(temp.path(), || Duration::from_millis(ms));
        assert!(probe(12).is_some());
        assert!(probe(13).is_none());
    }
}
