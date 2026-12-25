//! User-initiated discovery and the flat sidebar view of existing associations.
use super::{DirectoryScope, Event, NestedAdoptMode, Workspace, discover_unique_roots};
use crate::nested::{ScanMode, ScanProgress, ScanUpdate, scan_for_import};
use crate::tr;
use crate::worktree::{WorktreeId, WorktreeTarget};
use async_channel::Receiver;
use std::path::PathBuf;
use std::time::{Duration, Instant};

impl Workspace {
    pub fn nested_label(&self, parent: WorktreeId, child: WorktreeId) -> Option<&str> {
        self.directory_view(DirectoryScope::Parent(parent))?
            .label(child)
    }

    /// Prefer the row the user invoked, including when a repository belongs
    /// to several groups. Toolbar actions have only a selected worktree ID.
    pub fn scan_owner(&self, scope: WorktreeId, parent: Option<WorktreeId>) -> WorktreeId {
        if let Some(id) = parent
            && self
                .nested
                .get(&id)
                .is_some_and(|v| v.children.contains(&scope))
        {
            return id;
        }
        if self.groups.iter().any(|g| g.members.contains(&scope)) {
            return scope;
        }
        self.nested
            .iter()
            .find_map(|(&id, entry)| entry.children.contains(&scope).then_some(id))
            .unwrap_or(scope)
    }

    /// Dropping the receiver cancels queued and in-progress scans. Progress
    /// is lossy. Always reserve one channel slot for the final result.
    pub fn scan_nested_for_review(
        &self,
        scope: &WorktreeTarget,
        parent: &WorktreeTarget,
        mode: ScanMode,
    ) -> Receiver<ScanUpdate> {
        let (tx, rx) = async_channel::bounded(2);
        let root = scope.root.clone();
        let attached = self
            .nested
            .get(&parent.id)
            .into_iter()
            .flat_map(|n| &n.children)
            .filter_map(|id| self.repo(*id).map(|r| r.target.root.clone()))
            .collect();
        self.runtime.scan.execute(move || {
            if tx.is_closed() {
                return;
            }
            let mut last = Instant::now();
            let result = scan_for_import(&root, mode, &attached, |progress: ScanProgress| {
                if last.elapsed() >= Duration::from_millis(100) && tx.is_empty() {
                    let _ = tx.try_send(ScanUpdate::Progress(progress));
                    last = Instant::now();
                }
                !tx.is_closed()
            });
            let _ = tx.send_blocking(ScanUpdate::Finished(result));
        });
        rx
    }

    pub fn adopt_scanned(
        &mut self,
        parent: WorktreeTarget,
        scope: WorktreeTarget,
        paths: Vec<PathBuf>,
        mode: NestedAdoptMode,
    ) {
        if paths.is_empty() {
            return;
        }
        let count = paths.len();
        self.pending_nested_imports += count;
        let store = self.runtime.store_handle();
        self.runtime.scan.execute(move || {
            // Git discovery can silently climb to the enclosing repository
            // when the selected checkout disappeared. Never adopt that fallback.
            if paths.iter().any(|p| {
                !p.starts_with(&scope.root) || p == &scope.root || parent.root.starts_with(p)
            }) || discover_unique_roots(&paths) != paths
            {
                store.run(move |_| {
                    Ok(Event::NestedImported {
                        count,
                        result: Err(tr!(NESTED_RESCAN_CHANGED).into()),
                    })
                });
                return;
            }
            store.run(move |db| {
                let group = match &mode {
                    NestedAdoptMode::UnderParent | NestedAdoptMode::ByDirectory => None,
                    NestedAdoptMode::NewGroup(name) => Some(name.as_str()),
                };
                let result = db
                    .import_nested(
                        &parent,
                        &scope,
                        &paths,
                        group,
                        matches!(mode, NestedAdoptMode::ByDirectory),
                    )
                    .and_then(|()| db.board())
                    .map_err(|e| e.to_string());
                Ok(Event::NestedImported { count, result })
            });
        });
    }
}
