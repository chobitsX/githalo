//! Backpressure for catalog fan-out. Keep one small ticket per registration,
//! constructing the job and cloning its snapshot only when a worker is free.
use super::*;

#[derive(Default)]
struct Window {
    order: BTreeMap<u64, WorktreeId>,
    waiting: BTreeMap<WorktreeId, (u64, u64)>,
    running: BTreeSet<(WorktreeId, u64)>,
}

impl Window {
    fn enqueue(&mut self, id: WorktreeId, revision: u64, serial: u64) {
        if let Some((_, queued)) = self.waiting.get_mut(&id) {
            *queued = revision;
            return;
        }
        self.order.insert(serial, id);
        self.waiting.insert(id, (serial, revision));
    }

    fn next(&mut self, selected: Option<WorktreeId>, limit: usize) -> Option<(WorktreeId, u64)> {
        let active = selected.filter(|id| self.waiting.contains_key(id));
        // Reserve one position for the selected tab. Never let rapid switching
        // exceed the window, even when every new selection is in the backlog.
        if self.running.len() >= limit + usize::from(active.is_some()) {
            return None;
        }
        let id = active.or_else(|| self.order.first_key_value().map(|(_, id)| *id))?;
        let (serial, revision) = self.waiting.remove(&id)?;
        self.order.remove(&serial);
        Some((id, revision))
    }

    fn retain(&mut self, repos: &[RepoRow]) {
        self.waiting.retain(|id, (serial, _)| {
            if repos.binary_search_by_key(id, |r| r.target.id).is_ok() {
                return true;
            }
            self.order.remove(serial);
            false
        });
    }
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Status,
    Recover,
    Dirty,
    Counts,
    Scan,
}

#[derive(Default)]
pub(in crate::workspace) struct Schedule {
    status: Window,
    recover: Window,
    dirty: Window,
    counts: Window,
    scan: Window,
}

impl Schedule {
    fn queue(&mut self, kind: Kind) -> &mut Window {
        match kind {
            Kind::Status => &mut self.status,
            Kind::Recover => &mut self.recover,
            Kind::Dirty => &mut self.dirty,
            Kind::Counts => &mut self.counts,
            Kind::Scan => &mut self.scan,
        }
    }

    pub(in crate::workspace) fn retain(&mut self, repos: &[RepoRow]) {
        self.status.retain(repos);
        self.recover.retain(repos);
        self.dirty.retain(repos);
        self.counts.retain(repos);
        self.scan.retain(repos);
    }

    pub(in crate::workspace) fn completed(&mut self, event: &Event) {
        match event {
            Event::Status {
                snapshot: SyncSnapshot {
                    worktree: target, ..
                },
                ..
            }
            | Event::StatusUnchanged { target } => {
                let key = (target.id, target.path_revision);
                self.status.running.remove(&key);
                self.recover.running.remove(&key);
            }
            Event::NestedScan {
                target,
                manual: false,
                ..
            } => {
                self.scan.running.remove(&(target.id, target.path_revision));
            }
            Event::DirtyCount { target, .. } => {
                self.dirty
                    .running
                    .remove(&(target.id, target.path_revision));
            }
            Event::BranchCounts {
                target, request, ..
            } => {
                self.counts.running.remove(&(target.id, *request));
            }
            _ => {}
        }
    }
}
impl Workspace {
    pub(in crate::workspace) fn enqueue_scan(&mut self, target: &WorktreeTarget) {
        self.enqueue_row(Kind::Scan, target.id, target.path_revision);
    }

    pub(super) fn enqueue_row(&mut self, kind: Kind, id: WorktreeId, revision: u64) {
        let serial = self.next_id();
        self.row_reads.queue(kind).enqueue(id, revision, serial);
        self.pump_window(kind);
    }

    pub(in crate::workspace) fn pump_row_reads(&mut self) {
        for kind in [
            Kind::Status,
            Kind::Recover,
            Kind::Dirty,
            Kind::Counts,
            Kind::Scan,
        ] {
            self.pump_window(kind);
        }
    }

    fn pump_window(&mut self, kind: Kind) {
        let limit = match kind {
            Kind::Status => 4,
            // Let the selected root and its log open before filling the
            // remaining background slot. A stalled root still leaves room
            // for a healthy sibling.
            Kind::Recover
                if !self.row_reads.recover.waiting.is_empty() && self.active_repo_unavailable() =>
            {
                2
            }
            Kind::Recover => runtime::RECOVERY_CONCURRENCY,
            Kind::Scan => 1,
            // Recovering a sibling also requests a working-tree scan. Leave
            // one scan slot to the extra root read until the burst drains.
            Kind::Dirty if self.row_reads.recover.running.len() > 1 => 1,
            Kind::Dirty | Kind::Counts => 2,
        };
        while let Some((id, revision)) = self.row_reads.queue(kind).next(self.selected, limit) {
            let Some(row) = self.repo(id) else { continue };
            if matches!(kind, Kind::Counts) {
                if row.summary_request != revision || row.summary_owner.is_none() {
                    continue;
                }
            } else if row.target.path_revision != revision {
                continue;
            }
            self.row_reads.queue(kind).running.insert((id, revision));
            match kind {
                Kind::Status | Kind::Recover => self.run_status(id, matches!(kind, Kind::Recover)),
                Kind::Dirty => self.run_dirty(id),
                Kind::Counts => self.run_branch_counts(id),
                Kind::Scan => self.run_nested_scan(self.repo(id).unwrap().target.clone(), false),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: i64) -> WorktreeId {
        WorktreeId::new(n).unwrap()
    }

    #[test]
    fn burst_keeps_one_ticket_per_root_and_reserves_the_selected_position() {
        let mut w = Window::default();
        for i in 1..=1000 {
            w.enqueue(id(i), 1, i as u64);
            w.enqueue(id(i), 2, i as u64 + 1000);
        }
        assert_eq!((w.waiting.len(), w.order.len()), (1000, 1000));
        let first = w.next(None, 1).unwrap();
        assert_eq!(first, (id(1), 2));
        w.running.insert(first);
        assert!(w.next(None, 1).is_none());
        let active = w.next(Some(id(999)), 1).unwrap();
        assert_eq!(active, (id(999), 2));
        w.running.insert(active);
        assert!(w.next(Some(id(500)), 1).is_none());
        w.running.clear();
        assert_eq!(w.next(None, 1), Some((id(2), 2)));
        w.retain(&[]);
        assert!(w.order.is_empty() && w.waiting.is_empty());
    }
}
