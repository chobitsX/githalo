//! Tiny, display-only facts for the repository toolbar. A tab can be visited
//! in any panel. Never restore a write-capable snapshot just to paint a badge.
use super::{Workspace, WorktreeTarget, browse_cache::Recent};
use crate::git::LocalChangesCount;

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct TabIndicators {
    pub changes: Option<LocalChangesCount>,
    pub staged_and_unstaged: Option<(usize, usize)>,
    pub stash: Option<usize>,
    pub shelf: Option<usize>,
    pub worktree_total: Option<usize>,
    pub linked: usize,
    pub prunable: usize,
}

#[derive(Default, Clone, Copy)]
pub(super) struct WorktreeCounts {
    pub total: usize,
    pub linked: usize,
    pub prunable: usize,
}

#[derive(Default, Clone, Copy)]
pub(super) struct LastRead {
    pub worktrees: Option<WorktreeCounts>,
    pub changes: Option<(LocalChangesCount, usize, usize)>,
    pub stash: Option<usize>,
    pub shelf: Option<usize>,
    // Paint hints only. Current operation checks live in CherryPickState and RepoOpsState.
    pub cherry_blocked: bool,
    pub other_blocked: bool,
}

#[derive(Default)]
pub(super) struct IndicatorCache {
    pub recent: Recent<WorktreeTarget, LastRead, 128>,
    key: Option<WorktreeTarget>,
    pub current: LastRead,
}

impl IndicatorCache {
    pub fn activate(&mut self, key: Option<WorktreeTarget>) {
        if self.key == key {
            return;
        }
        // Linked checkouts share the owner's worktree list, but not its file state.
        let same_owner = self
            .key
            .as_ref()
            .zip(key.as_ref())
            .is_some_and(|(a, b)| a.id == b.id && a.path_revision == b.path_revision);
        let worktrees = self.current.worktrees;
        let restored = key
            .as_ref()
            .and_then(|t| self.recent.take(t))
            .map(|(_, v)| v)
            .unwrap_or_default();
        if let Some(old) = self.key.take() {
            self.recent.put(old, self.current);
        }
        self.current = restored;
        if same_owner {
            self.current.worktrees = worktrees;
        }
        self.key = key;
    }
}

impl Workspace {
    /// Only a registered root may use its row's counts. A linked checkout
    /// shares the registration ID but has its own files and branch.
    pub fn tab_indicators(&self) -> TabIndicators {
        let Some(target) = self.active_target() else {
            return TabIndicators::default();
        };
        let owner = self.repo(target.id);
        let last = self.browse.indicators.current;
        let changes = if let Some(snapshot) = self
            .daily
            .changes
            .as_ref()
            .filter(|s| s.worktree == *target)
        {
            Some((
                self.daily.changes_summary,
                Some((snapshot.staged.len(), snapshot.unstaged.len())),
            ))
        } else if self.daily.changes_loading {
            let known = owner
                .filter(|r| r.target == *target)
                .and_then(|r| r.local_changes)
                .or_else(|| last.changes.map(|(c, _, _)| c));
            known.map(|c| {
                let split = last
                    .changes
                    .filter(|(prev, _, _)| *prev == c)
                    .map(|(_, s, u)| (s, u));
                (c, split)
            })
        } else {
            None
        };
        TabIndicators {
            changes: changes.map(|v| v.0),
            staged_and_unstaged: changes.and_then(|v| v.1),
            stash: last.stash,
            shelf: last.shelf,
            worktree_total: last.worktrees.map(|w| w.total),
            linked: last.worktrees.map_or_else(
                || owner.map_or(0, |r| r.linked_worktree_count),
                |w| w.linked,
            ),
            prunable: last.worktrees.map_or(0, |w| w.prunable),
        }
    }

    /// This controls the tone of the pending state only. It is deliberately
    /// separate from all Git action availability and dispatch checks.
    pub fn operation_was_blocked(&self) -> bool {
        let last = self.browse.indicators.current;
        last.cherry_blocked || last.other_blocked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::WorktreeId;

    #[test]
    fn linked_checkouts_share_only_worktree_counts_and_repairs_start_cold() {
        let mut cache = IndicatorCache::default();
        let mut target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: "owner".into(),
            path_revision: 1,
        };
        cache.activate(Some(target.clone()));
        cache.current.changes = Some((LocalChangesCount::default(), 0, 0));
        cache.current.stash = Some(3);
        cache.current.shelf = Some(4);
        cache.current.cherry_blocked = true;
        cache.current.worktrees = Some(WorktreeCounts {
            total: 2,
            linked: 1,
            prunable: 0,
        });
        let mut linked = target.clone();
        linked.root = "linked".into();
        cache.activate(Some(linked));
        assert!(cache.current.changes.is_none() && cache.current.stash.is_none());
        assert!(cache.current.shelf.is_none() && !cache.current.cherry_blocked);
        assert_eq!(cache.current.worktrees.unwrap().total, 2);
        cache.activate(Some(target.clone()));
        assert_eq!(cache.current.stash, Some(3));
        assert!(cache.current.cherry_blocked);
        target.path_revision += 1;
        cache.activate(Some(target));
        assert!(cache.current.worktrees.is_none() && cache.current.stash.is_none());
        assert!(!cache.current.cherry_blocked);
    }
}
