//! Sidebar order is a display preference. Keep the registry's canonical group indices
//! and the worktree IDs intact, including while the sidebar is filtered.
use super::{
    DesktopView, GroupId, GroupView, RepoRow, WorktreeId, repo_has_blocking_issue,
    repo_is_actionable, repo_is_dirty, theme,
};
use githalo::i18n::NestedOrderHolds;
use githalo::workspace::{ComparisonIssue, Update};
use gpui::{Context, ListState, StyleRefinement, Window, prelude::*, rgb};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Edge {
    Before,
    After,
}

impl Edge {
    // Only the hovered row does a bounds lookup. The preview and mouse-up use
    // the same measured midpoint, including after a scroll or scale change.
    pub(super) fn for_row(
        list: &ListState,
        ix: usize,
        window: &Window,
        midpoint: Option<gpui::Pixels>,
    ) -> Self {
        let midpoint = midpoint.or_else(|| list.bounds_for_item(ix).map(|b| b.center().y));
        if midpoint.is_some_and(|y| window.mouse_position().y >= y) {
            Self::After
        } else {
            Self::Before
        }
    }

    pub(super) fn highlight(self, style: StyleRefinement) -> StyleRefinement {
        let style = style
            .bg(rgb(theme().brand_bg))
            .border_color(rgb(theme().brand))
            .border_0();
        match self {
            Self::Before => style.border_t_2(),
            Self::After => style.border_b_2(),
        }
    }
}

fn ranks(order: &[i64]) -> HashMap<i64, usize> {
    order
        .iter()
        .enumerate()
        .map(|(index, &id)| (id, index))
        .collect()
}

pub(super) fn ordered_groups<'a>(
    groups: &'a [GroupView],
    order: &[i64],
) -> Vec<(usize, &'a GroupView)> {
    let mut rows: Vec<_> = groups.iter().enumerate().collect();
    if !order.is_empty() {
        let rank = ranks(order);
        rows.sort_by_key(|(_, group)| {
            (
                group.id.is_none(),
                group
                    .id
                    .and_then(|id| rank.get(&id.get()).copied())
                    .unwrap_or(usize::MAX),
            )
        });
    }
    rows
}

pub(super) fn apply_group_repo_order(members: &mut [WorktreeId], custom_order: Option<&[i64]>) {
    if let Some(order) = custom_order.filter(|ids| !ids.is_empty() && members.len() > 1) {
        let rank = ranks(order);
        members.sort_by_key(|id| rank.get(&id.get()).copied().unwrap_or(usize::MAX));
    }
}

// Resolve against the full list, not the filtered or partially expanded rows.
// An ID missing from the destination is valid for a cross-group move.
fn place(ids: &mut Vec<i64>, dragged: i64, target: Option<(i64, Edge)>) -> bool {
    let position = match target {
        Some((id, edge)) => {
            if id == dragged {
                return false;
            }
            let Some(i) = ids.iter().position(|&v| v == id) else {
                return false;
            };
            i + usize::from(edge == Edge::After)
        }
        None => 0,
    };
    let old = ids.iter().position(|&v| v == dragged);
    let position = position - usize::from(old.is_some_and(|i| i < position));
    if let Some(old) = old {
        if old == position {
            return false;
        }
        ids.remove(old);
    }
    ids.insert(position, dragged);
    true
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Priority {
    Changed,
    Historical,
    Blocked,
    Normal,
}

fn priority(repo: &RepoRow, enabled: bool) -> Priority {
    if !enabled {
        Priority::Normal
    } else if repo_is_dirty(repo) || super::repo_is_live_diverged(repo) {
        Priority::Changed
    } else if repo_is_actionable(repo) {
        Priority::Historical
    } else if repo_has_blocking_issue(repo) {
        Priority::Blocked
    } else {
        Priority::Normal
    }
}

/// Returns the count eligible for automatic expansion. Reuse the rank table
/// instead of scanning the list of pinned IDs once for every child.
pub(super) fn sort_nested_children(
    children: &mut [&RepoRow],
    order: Option<&[i64]>,
    manual: Option<(&NestedOrderHolds, i64)>,
    enabled: bool,
) -> usize {
    let rank = ranks(order.unwrap_or_default());
    children.sort_by_cached_key(|&repo| {
        let id = repo.target.id;
        // Counts belong on the badges, never in the sort key. Rank and name
        // stay stable throughout a run of edits, staging and sync activity.
        let held = manual.is_some_and(|(holds, parent)| {
            holds
                .get(&id.get())
                .and_then(|parents| parents.get(&parent))
                == Some(&repo.target.path_revision)
        });
        (
            priority(repo, enabled && !held),
            rank.get(&id.get()).copied().unwrap_or(usize::MAX),
            repo.name_lower.as_str(),
            id,
        )
    });
    children
        .iter()
        .filter(|r| (enabled && repo_is_actionable(r)) || rank.contains_key(&r.target.id.get()))
        .count()
}

/// Local and upstream reads complete independently. Only a settled, live
/// result can end a manual hold. A worktree without an upstream has no
/// incoming/outgoing commits to wait for.
fn confirmed_clean(repo: &RepoRow) -> bool {
    if repo.loading
        || repo.fetching
        || repo.stale
        || repo.historical
        || repo.summary_pending()
        || repo.summary_failed
        || super::repo_is_diverged(repo)
        || repo.is_dirty_loading()
        || repo.is_dirty_unscanned()
        || !repo
            .local_changes
            .is_some_and(|c| c.files == 0 && !c.has_conflicts)
    {
        return false;
    }
    match repo.comparison_issue() {
        Some(ComparisonIssue::NoUpstream | ComparisonIssue::Detached | ComparisonIssue::Unborn) => {
            true
        }
        None => repo.counts.is_some_and(|c| c.ahead == 0 && c.behind == 0),
        _ => false,
    }
}

fn clear_parent(holds: &mut NestedOrderHolds, parent: i64) {
    holds.retain(|_, parents| {
        parents.remove(&parent);
        !parents.is_empty()
    });
}

/// Preserve the moved prefix, including any active siblings the user dragged
/// past. The tail remains implicit, even in a filtered or collapsed list.
fn move_child(
    sorted: &[&RepoRow],
    order: &[i64],
    parent: i64,
    holds: Option<&mut NestedOrderHolds>,
    dragged: WorktreeId,
    target: Option<(WorktreeId, Edge)>,
) -> Option<Vec<i64>> {
    let mut ids: Vec<_> = sorted.iter().map(|r| r.target.id.get()).collect();
    if !ids.contains(&dragged.get()) || target.is_some_and(|(id, _)| id == dragged) {
        return None;
    }
    let changed = place(
        &mut ids,
        dragged.get(),
        target.map(|(id, edge)| (id.get(), edge)),
    );
    if !changed && target.is_some() {
        return None;
    }
    let mut keep: HashSet<_> = order.iter().copied().collect();
    keep.insert(dragged.get());
    if let Some(holds) = holds {
        for repo in sorted {
            if priority(repo, true) != Priority::Normal {
                let id = repo.target.id.get();
                keep.insert(id);
                holds
                    .entry(id)
                    .or_default()
                    .insert(parent, repo.target.path_revision);
            }
        }
    }
    if let Some(last) = ids.iter().rposition(|id| keep.contains(id)) {
        ids.truncate(last + 1);
    }
    Some(ids)
}

impl DesktopView {
    // Ignore unrelated background events. A quiet refresh can finish without
    // changing any visible counts, so board_version alone is insufficient.
    pub(in crate::ui) fn apply_sidebar_update(
        &mut self,
        update: Update,
        order_changed: &mut bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(change) = update.project_file_mutation(self.workspace.active_target()) {
            self.file_viewer_ui.apply_file_mutation(change, cx);
        }
        let target = if self.nested_order_holds.is_empty() {
            None
        } else {
            self.workspace
                .status_update_target(&update)
                .filter(|id| self.nested_order_holds.contains_key(&id.get()))
        };
        let cursor = self.workspace.file_search.cursor();
        let was_ready = self.workspace.file_search.ready();
        self.workspace
            .guard_batch_editor(&update, || self.file_viewer_ui.has_dirty_editors(cx));
        let visible = self.workspace.apply_to_view(update);
        if self.workspace.file_search.ready()
            && (!was_ready || cursor != self.workspace.file_search.cursor())
        {
            self.file_search_published(cursor);
        }
        if let Some(id) = target
            && !self.workspace.writing(id)
            && !(self.workspace.selected == Some(id) && self.workspace.daily.changes_loading)
            && self.workspace.repo(id).is_some_and(confirmed_clean)
        {
            self.nested_order_holds.remove(&id.get());
            *order_changed = true;
            self.repo_order_version = self.repo_order_version.wrapping_add(1);
            return true;
        }
        visible
    }

    pub(in crate::ui) fn prune_nested_order_holds(&mut self) -> bool {
        let mut changed = false;
        self.nested_order_holds.retain(|&child, parents| {
            let count = parents.len();
            parents.retain(|&parent, revision| {
                let (Some(id), Some(parent)) = (WorktreeId::new(child), WorktreeId::new(parent))
                else {
                    return false;
                };
                self.workspace
                    .repo(id)
                    .is_some_and(|r| r.target.path_revision == *revision)
                    && self
                        .workspace
                        .nested
                        .get(&parent)
                        .is_some_and(|n| n.children.binary_search(&id).is_ok())
            });
            changed |= count != parents.len();
            !parents.is_empty()
        });
        changed
    }

    pub(super) fn clear_nested_order_holds(&mut self, parent: WorktreeId) {
        clear_parent(&mut self.nested_order_holds, parent.get());
    }

    pub(in crate::ui) fn sidebar_order_changed(&mut self, cx: &mut Context<Self>) {
        self.repo_order_version = self.repo_order_version.wrapping_add(1);
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn reorder_sidebar_group(
        &mut self,
        from: GroupId,
        to: GroupId,
        edge: Edge,
        cx: &mut Context<Self>,
    ) {
        let mut ids: Vec<_> = ordered_groups(&self.workspace.groups, &self.sidebar_group_order)
            .into_iter()
            .filter_map(|(_, g)| g.id.map(GroupId::get))
            .collect();
        if ids.contains(&from.get()) && place(&mut ids, from.get(), Some((to.get(), edge))) {
            self.sidebar_group_order = ids;
            self.sidebar_order_changed(cx);
        }
    }

    pub(in crate::ui) fn reorder_group_repo(
        &mut self,
        group: Option<GroupId>,
        dragged_id: WorktreeId,
        target: Option<(WorktreeId, Edge)>,
        cx: &mut Context<Self>,
    ) {
        let key = super::group_order_key(group);
        let Some(destination) = self.workspace.groups.iter().find(|g| g.id == group) else {
            return;
        };
        let mut members = destination.members.clone();
        apply_group_repo_order(
            &mut members,
            self.group_repo_order.get(&key).map(Vec::as_slice),
        );
        let mut ids: Vec<_> = members.into_iter().map(WorktreeId::get).collect();
        if place(
            &mut ids,
            dragged_id.get(),
            target.map(|(id, edge)| (id.get(), edge)),
        ) {
            self.group_repo_order.insert(key, ids);
            self.sidebar_order_changed(cx);
        }
    }

    pub(in crate::ui) fn reorder_nested_repo(
        &mut self,
        parent: WorktreeId,
        dragged: WorktreeId,
        target: Option<(WorktreeId, Edge)>,
        cx: &mut Context<Self>,
    ) {
        let Some(nested) = self.workspace.nested.get(&parent) else {
            return;
        };
        let mut sorted: Vec<_> = nested
            .children
            .iter()
            .filter_map(|&id| self.workspace.repo(id))
            .collect();
        let order = self.nested_repo_order.get(&parent.get()).map(Vec::as_slice);
        let enabled = self.prioritize_changed_children;
        sort_nested_children(
            &mut sorted,
            order,
            Some((&self.nested_order_holds, parent.get())),
            enabled,
        );
        if let Some(next) = move_child(
            &sorted,
            order.unwrap_or_default(),
            parent.get(),
            enabled.then_some(&mut self.nested_order_holds),
            dragged,
            target,
        ) {
            self.nested_repo_order.insert(parent.get(), next);
            self.sidebar_order_changed(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fake_repo;
    use super::*;
    use githalo::git::LocalChangesCount;
    use githalo::registry::Registry;
    use githalo::worktree::SyncCounts;

    #[test]
    fn both_edges_work_in_both_directions_and_across_groups() {
        for n in 2..=9 {
            for from in 0..=n {
                for to in 1..=n {
                    for edge in [Edge::Before, Edge::After] {
                        let mut ids: Vec<_> = (1..=n).collect();
                        let original = ids.clone();
                        let changed = place(&mut ids, from, Some((to, edge)));
                        assert_eq!(changed, original != ids);
                        if from == to {
                            assert!(!changed);
                            continue;
                        }
                        let pair = if edge == Edge::Before {
                            [from, to]
                        } else {
                            [to, from]
                        };
                        assert!(ids.windows(2).any(|w| w == pair));
                        ids.retain(|&id| id != from);
                        assert!(
                            ids.into_iter()
                                .eq(original.into_iter().filter(|&id| id != from))
                        );
                    }
                }
            }
        }
        let mut ids = vec![3, 4, 7];
        assert!(!place(&mut ids, 4, Some((99, Edge::Before))));
        assert!(place(&mut ids, 7, None));
        assert_eq!(ids, [7, 3, 4]);
    }

    #[test]
    fn sidebar_group_order_survives_rename_and_skips_removed_ids() {
        let mut db = Registry::open(std::path::Path::new(":memory:")).unwrap();
        let a = db.create_group("A").unwrap();
        let b = db.create_group("B").unwrap();
        let c = db.create_group("C").unwrap();
        let mut order = vec![a.get(), b.get(), c.get()];
        assert!(place(&mut order, a.get(), Some((c.get(), Edge::After))));
        db.rename_group(c, "Edited").unwrap();
        db.delete_group(b).unwrap();
        let d = db.create_group("D").unwrap();
        let mut groups: Vec<_> = db
            .board()
            .unwrap()
            .groups
            .into_iter()
            .map(|g| GroupView {
                id: Some(g.id),
                name: g.name,
                expanded: g.expanded,
                members: g.members,
            })
            .collect();
        groups.push(GroupView {
            id: None,
            name: String::new(),
            expanded: false,
            members: vec![],
        });
        let rows = ordered_groups(&groups, &order);
        assert_eq!(
            rows.iter().map(|(_, g)| g.id).collect::<Vec<_>>(),
            [Some(c), Some(a), Some(d), None]
        );
        assert_eq!(rows[0].0, 1);
        assert_eq!(rows[0].1.name, "Edited");
        assert_eq!(ordered_groups(&groups, &[])[0].1.id, Some(a));
    }

    #[test]
    fn disabling_priority_restores_manual_order_and_keeps_status_visible() {
        let clean = fake_repo(1, "alpha", "main", None, None);
        let mut dirty = fake_repo(2, "zulu", "main", None, None);
        dirty.local_changes = Some(LocalChangesCount {
            files: 2,
            has_conflicts: false,
        });
        let ahead = fake_repo(
            3,
            "beta",
            "main",
            Some(SyncCounts {
                ahead: 1,
                behind: 0,
            }),
            None,
        );
        let failed = fake_repo(4, "delta", "main", None, Some("offline"));
        let mut rows = vec![&dirty, &ahead, &failed, &clean];
        let ids = |rows: &[&RepoRow]| rows.iter().map(|r| r.target.id.get()).collect::<Vec<_>>();
        assert_eq!(sort_nested_children(&mut rows, None, None, false), 0);
        assert_eq!(ids(&rows), [1, 3, 4, 2]);
        let order = [1, 3, 2];
        assert_eq!(sort_nested_children(&mut rows, Some(&order), None, true), 3);
        assert_eq!(ids(&rows), [3, 2, 4, 1]);
        let after = Some((clean.target.id, Edge::After));
        let mut held = NestedOrderHolds::new();
        let manual = move_child(&rows, &order, 9, Some(&mut held), dirty.target.id, after).unwrap();
        sort_nested_children(&mut rows, Some(&manual), Some((&held, 9)), true);
        assert_eq!(ids(&rows), [3, 4, 1, 2]);
        sort_nested_children(&mut rows, Some(&order), None, false);
        assert_eq!(ids(&rows), [1, 3, 2, 4]);
        let next = move_child(&rows, &order, 9, None, dirty.target.id, after).unwrap();
        assert_eq!(next, [1, 2, 3]);
        sort_nested_children(&mut rows, Some(&next), Some((&held, 9)), false);
        assert_eq!(ids(&rows), [1, 2, 3, 4]);
        assert!(repo_is_dirty(rows[1]));
    }

    fn order_of(
        rows: &[&RepoRow],
        order: &[i64],
        holds: &NestedOrderHolds,
        enabled: bool,
    ) -> Vec<i64> {
        let mut rows = rows.to_vec();
        sort_nested_children(&mut rows, Some(order), Some((holds, 9)), enabled);
        rows.iter().map(|r| r.target.id.get()).collect()
    }

    #[test]
    fn no_count_driven_reordering_even_before_the_first_drag() {
        let mut a = fake_repo(1, "billing", "main", None, None);
        let mut b = fake_repo(2, "catalog", "main", None, None);
        let api = fake_repo(3, "api", "main", None, None);
        let held = NestedOrderHolds::new();
        assert_eq!(order_of(&[&a, &b, &api], &[], &held, true), [3, 1, 2]);
        a.local_changes = Some(LocalChangesCount {
            files: 1,
            has_conflicts: false,
        });
        assert_eq!(order_of(&[&a, &b, &api], &[], &held, true), [1, 3, 2]);
        b.counts = Some(SyncCounts {
            ahead: 9,
            behind: 99,
        });
        assert_eq!(order_of(&[&a, &b, &api], &[], &held, true), [1, 2, 3]);
        a.local_changes = Some(LocalChangesCount {
            files: 999,
            has_conflicts: true,
        });
        b.counts = Some(SyncCounts {
            ahead: 0,
            behind: 1,
        });
        assert_eq!(order_of(&[&a, &b, &api], &[], &held, true), [1, 2, 3]);
        assert_eq!(order_of(&[&a, &b, &api], &[], &held, false), [3, 1, 2]);
    }

    #[test]
    fn manual_order_survives_edits_commit_and_sync_until_the_next_clean_cycle() {
        let mut billing = fake_repo(1, "billing", "main", None, None);
        let mut catalog = fake_repo(2, "catalog", "main", None, None);
        let api = fake_repo(3, "api", "main", None, None);
        for row in [&mut billing, &mut catalog] {
            row.local_changes = Some(LocalChangesCount {
                files: 1,
                has_conflicts: false,
            });
            row.counts = Some(SyncCounts {
                ahead: 0,
                behind: 0,
            });
        }
        let mut held = NestedOrderHolds::new();
        let mut rows = vec![&api, &billing, &catalog];
        sort_nested_children(&mut rows, None, None, true);
        let manual = move_child(
            &rows,
            &[],
            9,
            Some(&mut held),
            api.target.id,
            Some((billing.target.id, Edge::Before)),
        )
        .unwrap();
        assert_eq!(manual, [3, 1, 2]);
        sort_nested_children(&mut rows, Some(&manual), Some((&held, 9)), true);
        let manual = move_child(
            &rows,
            &manual,
            9,
            Some(&mut held),
            billing.target.id,
            Some((catalog.target.id, Edge::After)),
        )
        .unwrap();
        assert_eq!(manual, [3, 2, 1]);
        for (files, ahead, behind) in [(1, 0, 0), (32, 0, 0), (0, 1, 0), (0, 2, 3), (4, 0, 1)] {
            billing.local_changes = Some(LocalChangesCount {
                files,
                has_conflicts: false,
            });
            billing.counts = Some(SyncCounts { ahead, behind });
            assert!(!confirmed_clean(&billing));
            assert_eq!(
                order_of(&[&api, &billing, &catalog], &manual, &held, true),
                manual
            );
        }
        billing.local_changes = Some(LocalChangesCount::default());
        billing.counts = Some(SyncCounts {
            ahead: 0,
            behind: 0,
        });
        assert!(confirmed_clean(&billing));
        held.remove(&billing.target.id.get());
        assert_eq!(
            order_of(&[&api, &billing, &catalog], &manual, &held, true),
            manual
        );
        billing.local_changes = Some(LocalChangesCount {
            files: 1,
            has_conflicts: false,
        });
        assert_eq!(
            order_of(&[&api, &billing, &catalog], &manual, &held, true),
            [1, 3, 2]
        );
        assert_eq!(
            order_of(&[&api, &billing, &catalog], &manual, &held, false),
            manual
        );
    }

    #[test]
    fn incomplete_or_failed_refresh_never_rearms_manual_positions() {
        let mut row = fake_repo(1, "app", "main", None, None);
        assert!(!confirmed_clean(&row));
        row.local_changes = Some(LocalChangesCount::default());
        assert!(!confirmed_clean(&row));
        row.counts = Some(SyncCounts {
            ahead: 0,
            behind: 0,
        });
        for variant in 0..6 {
            let mut pending = row.clone();
            match variant {
                0 => pending.loading = true,
                1 => pending.local_changes = None,
                2 => pending.historical = true,
                3 => pending.stale = true,
                4 => pending.fetching = true,
                _ => pending.issue = Some("offline".into()),
            }
            assert!(!confirmed_clean(&pending));
        }
        let mut no_upstream = RepoRow::test_with_status(
            row.target.clone(),
            githalo::worktree::SyncStatus::Branch {
                branch_ref: "refs/heads/main".into(),
                head_oid: "a".repeat(40),
                upstream: githalo::worktree::UpstreamStatus::NotConfigured,
            },
        );
        no_upstream.local_changes = Some(LocalChangesCount::default());
        assert!(confirmed_clean(&no_upstream));
    }

    #[test]
    fn holds_are_scoped_to_parent_and_worktree_revision() {
        let mut held = NestedOrderHolds::new();
        let mut pending = fake_repo(
            1,
            "a",
            "main",
            Some(SyncCounts {
                ahead: 2,
                behind: 0,
            }),
            None,
        );
        let clean = fake_repo(2, "b", "main", None, None);
        let order = move_child(
            &[&pending, &clean],
            &[],
            9,
            Some(&mut held),
            clean.target.id,
            None,
        )
        .unwrap();
        assert_eq!(order, [2, 1]);
        assert_eq!(order_of(&[&clean, &pending], &order, &held, true), order);
        let mut rows = [&clean, &pending];
        sort_nested_children(&mut rows, Some(&order), Some((&held, 8)), true);
        assert_eq!(rows[0].target.id, pending.target.id);
        pending.target.path_revision += 1;
        assert_eq!(order_of(&[&clean, &pending], &order, &held, true), [1, 2]);
        clear_parent(&mut held, 9);
        assert!(held.is_empty());
    }

    #[test]
    fn nested_drop_preserves_hidden_siblings_and_prunes_stale_ranks() {
        let children: Vec<_> = (1..=512)
            .map(|i| fake_repo(i, &format!("repo-{i:03}"), "main", None, None))
            .collect();
        let mut rows: Vec<_> = children.iter().collect();
        let mut held = NestedOrderHolds::new();
        let saved = [99, 999, 77];
        sort_nested_children(&mut rows, Some(&saved), None, true);
        let source = rows[1].target.id;
        let last = rows.last().unwrap().target.id;
        let Some(next) = move_child(
            &rows,
            &saved,
            9,
            Some(&mut held),
            source,
            Some((last, Edge::After)),
        ) else {
            panic!()
        };
        assert_eq!(next.len(), 512);
        assert_eq!(next[0], 99);
        assert!(!next.contains(&999));
        assert_eq!(
            sort_nested_children(&mut rows, Some(&next), None, true),
            512
        );
        assert_eq!(rows[511].target.id, source);
        let Some(next) = move_child(
            &rows,
            &next,
            9,
            Some(&mut held),
            source,
            Some((rows[2].target.id, Edge::Before)),
        ) else {
            panic!()
        };
        assert_eq!(&next[..4], &[99, 1, 77, 2]);
        assert_eq!(
            move_child(
                &rows,
                &next,
                9,
                Some(&mut held),
                source,
                Some((source, Edge::Before))
            ),
            None
        );
    }
}
