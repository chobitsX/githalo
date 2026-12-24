//! User-initiated discovery and the flat sidebar view of existing associations.
use super::{
    Event, NestedAdoptMode, NestedChildrenView, RepoRow, Workspace, discover_unique_roots,
};
use crate::nested::{ScanMode, ScanProgress, ScanUpdate, scan_for_import};
use crate::tr;
use crate::worktree::{WorktreeId, WorktreeTarget};
use async_channel::Receiver;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Children = BTreeMap<WorktreeId, NestedChildrenView>;
type RowKey = (WorktreeId, WorktreeId);

#[derive(Default)]
pub(super) struct NestedIndex {
    // Preserve ownership for detach and removal previews. The database is
    // never rewritten just because a registration has become a descendant.
    pub(super) registered: Option<Children>,
    pub(super) source: BTreeMap<RowKey, WorktreeId>,
    labels: BTreeMap<RowKey, String>,
}

impl NestedIndex {
    pub(super) fn build(
        children: &mut Children,
        nested: &BTreeSet<WorktreeId>,
        grouped: &BTreeSet<WorktreeId>,
        repos: &[RepoRow],
    ) -> Self {
        let mut index = Self::default();
        let visible = |id: &WorktreeId| !nested.contains(id) || grouped.contains(id);
        if children.keys().any(|id| !visible(id)) {
            let original = std::mem::take(children);
            let mut queue = VecDeque::new();
            let mut visited = BTreeSet::new();
            for (&root, entry) in original.iter().filter(|(id, _)| visible(id)) {
                children.insert(root, entry.clone());
                queue.push_back((root, root));
            }
            // Each hidden parent is expanded once, even in a shared or
            // cyclic catalog. Direct associations take precedence.
            let mut added = BTreeSet::new();
            while let Some((root, parent)) = queue.pop_front() {
                if !visited.insert(parent) {
                    continue;
                }
                for &child in &original[&parent].children {
                    if !visible(&child) && original.contains_key(&child) {
                        queue.push_back((root, child));
                    }
                    if parent != root
                        && child != root
                        && original[&root].children.binary_search(&child).is_err()
                        && added.insert((root, child))
                    {
                        children.get_mut(&root).unwrap().children.push(child);
                        index.source.insert((root, child), parent);
                    }
                }
            }
            index.registered = Some(original);
        }
        let repo = |id| {
            repos
                .binary_search_by_key(&id, |r| r.target.id)
                .ok()
                .map(|i| &repos[i])
        };
        for (&parent, entry) in children.iter() {
            let Some(owner) = repo(parent) else { continue };
            let mut names = BTreeMap::new();
            for &id in &entry.children {
                if let Some(row) = repo(id) {
                    *names.entry(&row.name_lower).or_insert(0usize) += 1;
                }
            }
            // Prefer a short, recognizable parent/name suffix. Only fall
            // back to longer paths when that suffix itself is ambiguous.
            let mut suffixes = BTreeMap::new();
            for &id in &entry.children {
                let Some(row) = repo(id) else { continue };
                if names[&row.name_lower] <= 1 {
                    continue;
                }
                let path = relative_label(&owner.target.root, &row.target.root);
                let short = path
                    .rmatch_indices('/')
                    .nth(1)
                    .map_or(path.as_str(), |(i, _)| &path[i + 1..])
                    .to_owned();
                let key = short.to_lowercase();
                if let Some((first, full)) = suffixes.get(&key) {
                    index.labels.insert((parent, *first), String::clone(full));
                    index.labels.insert((parent, id), path);
                } else {
                    suffixes.insert(key, (id, path));
                    index.labels.insert((parent, id), short);
                }
            }
        }
        index
    }
}

fn relative_label(parent: &Path, child: &Path) -> String {
    child
        .strip_prefix(parent)
        .unwrap_or(child)
        .to_string_lossy()
        .replace('\\', "/")
}

impl Workspace {
    pub fn nested_label(&self, parent: WorktreeId, child: WorktreeId) -> Option<&str> {
        self.nested_index
            .labels
            .get(&(parent, child))
            .map(String::as_str)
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
                    NestedAdoptMode::UnderParent => None,
                    NestedAdoptMode::NewGroup(name) => Some(name.as_str()),
                };
                let result = db
                    .import_nested(&parent, &scope, &paths, group)
                    .and_then(|()| db.board())
                    .map_err(|e| e.to_string());
                Ok(Event::NestedImported { count, result })
            });
        });
    }
}
