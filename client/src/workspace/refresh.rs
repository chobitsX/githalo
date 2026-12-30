//! Cheap hints for read-only refreshes. Worktree status and mutation checks
//! never depend on the hints. Unknown layouts fall back to Git.
use super::runtime::ReadKey;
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
    pub(super) recovering: BTreeMap<WorktreeId, WorktreeTarget>,
    previous: Option<RefStamp>,
    checked: Option<Instant>,
    pub(super) request: u64,
    read: runtime::LatestRead,
    running: bool,
    repeat: bool,
    waiting_for_root: bool,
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
        let current = self.refresh.read.start();
        self.runtime.active.replace_read(
            ReadKey::RefProbe,
            current,
            move |_| Event::RefProbe(id, initial, None),
            move || Event::RefProbe(id, initial, RefStamp::read(&target.root)),
        );
    }

    pub(super) fn finish_refresh_probe(&mut self, id: u64, initial: bool, stamp: Option<RefStamp>) {
        if self.refresh.request != id {
            return;
        }
        self.refresh.read.cancel();
        // A lost fingerprint can mean the whole directory is being replaced.
        // The simultaneous status read checks the root. Keep the last view
        // until it answers instead of failing each panel independently.
        if !initial
            && stamp.is_none()
            && self.active_linked.is_none()
            && self
                .selected
                .and_then(|id| self.repo(id))
                .is_some_and(|r| r.loading)
        {
            self.refresh.waiting_for_root = true;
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
            // Dialog and write errors share the diagnostic fields. Only a
            // failed state read needs another probe when refs have not moved.
            if !fresh || self.cherry_pick.state_failed {
                self.load_cherry_pick_state();
            }
            if !fresh || self.repo_ops.state_failed {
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

    pub(super) fn resume_refresh_probe(&mut self, id: WorktreeId) {
        if self.selected == Some(id) && std::mem::take(&mut self.refresh.waiting_for_root) {
            self.finish_refresh_probe(self.refresh.request, false, None);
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

    #[test]
    fn an_old_probe_cannot_wake_or_refresh_the_next_tab() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("registry.sqlite3"));
        ws.refresh.request = 7;
        ws.refresh.running = true;
        let live = ws.refresh.read.start();
        ws.refresh = RefreshState::default();
        assert!(!live());
        assert!(!ws.apply_to_view(Update(Event::RefProbe(7, false, None))));
        assert!(!ws.history_loading && !ws.daily.branches_loading);
        ws.refresh.request = 8;
        ws.refresh.running = true;
        assert!(!ws.apply_to_view(Update(Event::RefProbe(8, true, None))));
        assert!(!ws.refresh.running);
    }

    #[test]
    fn unchanged_refs_retry_only_failed_state_reads_not_dialog_errors() {
        let tmp = plain_checkout();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("registry.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: tmp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        let stamp = RefStamp::read_local(tmp.path(), || Duration::ZERO).unwrap();
        ws.refresh.request = 7;
        ws.refresh.previous = Some(stamp.clone());
        ws.refresh.checked = Some(Instant::now());
        ws.cherry_pick.error = Some("preview".into());
        ws.repo_ops.error = Some("preview".into());
        ws.finish_refresh_probe(7, false, Some(stamp.clone()));
        assert!(!ws.repo_ops.loading && !ws.cherry_pick.loading);
        ws.clear_daily_message();
        ws.repo_ops.state_failed = true;
        ws.finish_refresh_probe(7, false, Some(stamp.clone()));
        assert!(ws.repo_ops.loading && !ws.cherry_pick.loading);
        ws.repo_ops.loading = false;
        ws.repo_ops.state_failed = false;
        ws.cherry_pick.state_failed = true;
        ws.finish_refresh_probe(7, false, Some(stamp));
        assert!(!ws.repo_ops.loading && ws.cherry_pick.loading);
    }

    #[test]
    fn missing_fingerprint_waits_for_the_matching_status_before_reloading_panels() {
        use crate::worktree::SyncStatus;
        let tmp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("registry.sqlite3"));
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: tmp.path().to_owned(),
            path_revision: 1,
        };
        ws.repos.push(RepoRow::new(target.clone()));
        ws.selected = Some(target.id);
        ws.start_status(target.id);
        ws.probe_refresh(false);
        let request = ws.refresh.request;
        ws.finish_refresh_probe(request, false, None);
        ws.resume_refresh_probe(WorktreeId::new(2).unwrap());
        assert!(ws.refresh.waiting_for_root && !ws.history_loading);
        assert!(!ws.daily.branches_loading);
        ws.apply_status_unchanged(target.clone());
        assert!(!ws.refresh.running && ws.history_loading && ws.daily.branches_loading);

        ws.start_status(target.id);
        ws.probe_refresh(false);
        let request = ws.refresh.request;
        ws.finish_refresh_probe(request, false, None);
        ws.apply_status(
            SyncSnapshot {
                worktree: target,
                status: SyncStatus::WorktreeUnavailable {
                    reason: "gone".into(),
                },
            },
            None,
            None,
            0,
            false,
            None,
        );
        ws.finish_refresh_probe(request, false, None);
        assert!(ws.active_repo_unavailable() && ws.history_failed);
        assert!(!ws.refresh.running && !ws.history_loading && !ws.daily.branches_loading);
    }

    #[test]
    fn an_incomplete_head_does_not_resume_panels_or_end_recovery() {
        use crate::worktree::SyncStatus;
        let tmp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("registry.sqlite3"));
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: tmp.path().to_owned(),
            path_revision: 1,
        };
        ws.repos.push(RepoRow::new(target.clone()));
        ws.selected = Some(target.id);
        let status = |ws: &mut Workspace, status| {
            ws.apply_status(
                SyncSnapshot {
                    worktree: target.clone(),
                    status,
                },
                None,
                None,
                0,
                false,
                None,
            );
        };
        status(
            &mut ws,
            SyncStatus::WorktreeUnavailable {
                reason: "removed".into(),
            },
        );
        assert_eq!(ws.recovery_phase(), Some(RecoveryPhase::Missing));
        for _ in 0..2 {
            ws.recheck_recovery();
            status(
                &mut ws,
                SyncStatus::ReadFailed {
                    reason: "incomplete".into(),
                },
            );
            assert_eq!(ws.recovery_phase(), Some(RecoveryPhase::AwaitingHead));
            assert!(ws.active_repo_unavailable() && ws.history_failed);
            assert!(!ws.ensure_initial_branch_read() && !ws.history_loading);
            assert!(!ws.repo(target.id).unwrap().summary_pending());
            assert!(ws.daily.error.is_none());
        }
        ws.recheck_recovery();
        status(
            &mut ws,
            SyncStatus::DetachedHead {
                head_oid: "a".repeat(40),
            },
        );
        assert_eq!(ws.recovery_phase(), None);
        assert!(ws.history_loading && ws.daily.branches_loading);
        assert!(!ws.history_failed && ws.daily.error.is_none());
    }
}
