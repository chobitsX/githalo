//! A selection is local to one worktree, one side of the index and one tree.
//! Number only selectable files. Directories, conflicts and hidden children
//! never enter a range, even when it runs across multiple directories.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct CommitRows {
    pub(super) rows: Vec<CommitTreeRow>,
    staged: VisibleFiles,
    unstaged: VisibleFiles,
}

#[derive(Default)]
struct VisibleFiles {
    rows: Vec<usize>,
    positions: HashMap<PathBuf, usize>,
}

impl CommitRows {
    pub(super) fn new(rows: Vec<CommitTreeRow>, staging: bool) -> Self {
        let mut tree = Self {
            rows,
            ..Self::default()
        };
        if staging {
            for (index, row) in tree.rows.iter().enumerate() {
                let CommitTreeRow::File { entry, .. } = row else {
                    continue;
                };
                if matches!(entry.display_kind, ChangeKind::Conflicted(_)) {
                    continue;
                }
                let files = match entry.preferred_side {
                    DiffSide::Staged => &mut tree.staged,
                    DiffSide::Unstaged => &mut tree.unstaged,
                };
                files.positions.insert(entry.path.clone(), files.rows.len());
                files.rows.push(index);
            }
        }
        tree
    }

    fn files(&self, side: DiffSide) -> &VisibleFiles {
        match side {
            DiffSide::Staged => &self.staged,
            DiffSide::Unstaged => &self.unstaged,
        }
    }

    fn path(&self, side: DiffSide, position: usize) -> &Path {
        let row = self.files(side).rows[position];
        let CommitTreeRow::File { entry, .. } = &self.rows[row] else {
            unreachable!("only files receive an ordinal")
        };
        &entry.path
    }

    pub(super) fn position(&self, side: DiffSide, path: &Path) -> Option<usize> {
        self.files(side).positions.get(path).copied()
    }
}

// Non-overlapping, non-adjacent half-open intervals. A full selection (or a
// Shift range) is one entry. Toggling one item only splits or joins its runs.
// Share runs only while remapping a tree or preparing a write, never per row.
#[derive(Clone, Default, Debug)]
struct Ranges {
    runs: Arc<BTreeMap<usize, usize>>,
    count: usize,
}

impl Ranges {
    fn contains(&self, i: usize) -> bool {
        self.runs
            .range(..=i)
            .next_back()
            .is_some_and(|(_, end)| i < *end)
    }

    fn insert(&mut self, mut from: usize, mut end: usize) {
        if from >= end {
            return;
        }
        let runs = Arc::make_mut(&mut self.runs);
        while let Some((&a, &b)) = runs.range(..=end).next_back() {
            if b < from {
                break;
            }
            runs.remove(&a);
            self.count -= b - a;
            from = from.min(a);
            end = end.max(b);
        }
        runs.insert(from, end);
        self.count += end - from;
    }

    fn remove(&mut self, i: usize) {
        let runs = Arc::make_mut(&mut self.runs);
        let Some((&a, &b)) = runs.range(..=i).next_back() else {
            return;
        };
        if b <= i {
            return;
        }
        runs.remove(&a);
        if a < i {
            runs.insert(a, i);
        }
        if i + 1 < b {
            runs.insert(i + 1, b);
        }
        self.count -= 1;
    }

    fn nearest(&self, i: usize) -> Option<usize> {
        let prev = self
            .runs
            .range(..=i)
            .next_back()
            .map(|(_, end)| i.min(end - 1));
        let next = self.runs.range(i..).next().map(|(start, _)| *start);
        prev.into_iter().chain(next).min_by_key(|n| n.abs_diff(i))
    }
}

#[derive(Clone, Debug)]
pub(super) struct FileSelection {
    pub(super) side: DiffSide,
    anchor: Option<usize>,
    focus: Option<usize>,
    selected: Ranges,
}

impl FileSelection {
    fn empty(side: DiffSide) -> Self {
        Self {
            side,
            anchor: None,
            focus: None,
            selected: Ranges::default(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.selected.count
    }

    pub(super) fn includes(&self, side: DiffSide, position: usize) -> bool {
        self.side == side && self.selected.contains(position)
    }

    pub(super) fn preview<'a>(&self, tree: &'a CommitRows) -> Option<&'a Path> {
        self.focus.map(|i| tree.path(self.side, i))
    }

    pub(super) fn paths(&self, tree: &CommitRows) -> Vec<PathBuf> {
        let mut paths = Vec::with_capacity(self.len());
        for (&start, &end) in self.selected.runs.iter() {
            paths.extend((start..end).map(|i| tree.path(self.side, i).to_path_buf()));
        }
        paths
    }

    fn click(&mut self, i: usize, shift: bool, toggle: bool) {
        if !toggle {
            self.selected = Ranges::default();
        }
        if shift {
            let anchor = *self.anchor.get_or_insert(i);
            self.selected.insert(anchor.min(i), anchor.max(i) + 1);
        } else {
            if self.selected.contains(i) {
                self.selected.remove(i);
            } else {
                self.selected.insert(i, i + 1);
            }
            self.anchor = self.selected.nearest(i);
        }
        self.focus = self.selected.nearest(i);
    }

    // Called together with tree building, off-thread for large trees. Old
    // numeric positions cannot authorize actions after a refresh or reorder.
    pub(super) fn remap(&self, old: &CommitRows, new: &CommitRows) -> Self {
        let mut next = Self::empty(self.side);
        let visible = new.files(self.side);
        let locate = |i| new.position(self.side, old.path(self.side, i));
        if self.len() == 1 {
            if let Some(i) = self.focus.and_then(locate) {
                next.click(i, false, false);
            }
            return next;
        }
        if self.len() == 0 {
            return next;
        }
        let mut start = None;
        for pos in 0..visible.rows.len() {
            let keep = old
                .position(self.side, new.path(self.side, pos))
                .is_some_and(|i| self.selected.contains(i));
            if keep {
                start.get_or_insert(pos);
            } else if let Some(a) = start.take() {
                next.selected.insert(a, pos);
            }
        }
        if let Some(a) = start {
            next.selected.insert(a, visible.rows.len());
        }
        next.focus = self
            .focus
            .and_then(locate)
            .or_else(|| next.selected.nearest(self.focus.unwrap_or(0)));
        next.anchor = self.anchor.and_then(locate).or(next.focus);
        next
    }
}

#[derive(Clone, Default)]
pub(in crate::ui) struct SelectionTicket(Rc<()>);

impl CommitTreeCache {
    pub(super) fn invalidate_selection(&mut self) {
        self.ticket = SelectionTicket::default();
        self.preparing = None;
    }

    pub(super) fn accepts(&self, ticket: &SelectionTicket) -> bool {
        Rc::ptr_eq(&self.ticket.0, &ticket.0) && self.build.is_none() && self.preparing.is_none()
    }

    // The initial active diff is already highlighted. Honour it as an anchor
    // even before the first modifier click, or after a cache hit.
    fn seed(&mut self, active: Option<&(DiffSide, PathBuf)>) {
        if self.selection.is_some() {
            return;
        }
        if let (Some(tree), Some((side, path))) = (&self.rows, active)
            && let Some(pos) = tree.position(*side, path)
        {
            let mut s = FileSelection::empty(*side);
            s.click(pos, false, false);
            self.selection = Some(s);
        }
    }

    pub(super) fn select_file(
        &mut self,
        row: usize,
        shift: bool,
        toggle: bool,
        active: Option<&(DiffSide, PathBuf)>,
    ) {
        self.seed(active);
        let Some(tree) = self.rows.as_ref() else {
            return;
        };
        let Some(CommitTreeRow::File { entry, .. }) = tree.rows.get(row) else {
            return;
        };
        let side = entry.preferred_side;
        let pos = tree.position(side, &entry.path);
        self.invalidate_selection();
        let Some(pos) = pos else {
            self.selection = None;
            return;
        };
        if self.selection.as_ref().is_none_or(|s| s.side != side) {
            self.selection = Some(FileSelection::empty(side));
        }
        self.selection.as_mut().unwrap().click(pos, shift, toggle);
    }

    pub(super) fn select_all(&mut self, active: Option<&(DiffSide, PathBuf)>) {
        self.seed(active);
        let Some(tree) = self.rows.as_ref() else {
            return;
        };
        let side = self
            .selection
            .as_ref()
            .map(|s| s.side)
            .or_else(|| active.map(|p| p.0))
            .unwrap_or(if tree.unstaged.rows.is_empty() {
                DiffSide::Staged
            } else {
                DiffSide::Unstaged
            });
        let size = tree.files(side).rows.len();
        if size == 0 {
            return;
        }
        let s = self
            .selection
            .get_or_insert_with(|| FileSelection::empty(side));
        s.selected = Ranges::default();
        s.selected.insert(0, size);
        s.focus.get_or_insert(0);
        s.anchor = s.focus;
        self.invalidate_selection();
    }

    pub(super) fn clear_files(&mut self, keep_focus: bool) {
        if let Some(s) = &mut self.selection {
            let current = s.focus;
            *s = FileSelection::empty(s.side);
            if keep_focus && let Some(i) = current {
                s.click(i, false, false);
            }
            self.invalidate_selection();
        }
    }

    pub(super) fn step(
        &mut self,
        down: bool,
        extend: bool,
        active: Option<&(DiffSide, PathBuf)>,
    ) -> Option<usize> {
        self.seed(active);
        let s = self.selection.as_mut()?;
        let tree = self.rows.as_ref()?;
        let files = &tree.files(s.side).rows;
        if files.is_empty() {
            return None;
        }
        let next = match s.focus {
            Some(i) if down => (i + 1).min(files.len() - 1),
            Some(i) => i.saturating_sub(1),
            None if down => 0,
            None => files.len() - 1,
        };
        s.click(next, extend, false);
        let row = files[next];
        self.invalidate_selection();
        Some(row)
    }
}

impl DesktopView {
    fn current_files(&self, cache: &CommitTreeCache) -> bool {
        let daily = &self.workspace.daily;
        self.workspace.panel == githalo::workspace::Panel::Commit
            && self.uses_staging_view()
            && cache.staging_view
            && cache.group_by_dir == self.commit_group_by_dir
            && cache.collapsed_version == self.daily_ui.collapsed_version
            && cache.inclusion_version == self.daily_ui.inclusion_version
            && cache.build.is_none()
            && !daily.awaiting_validation()
            && cache.displayed.as_ref().is_some_and(|snap| {
                self.active_worktree() == Some(&snap.worktree)
                    && same_arc(daily.changes.as_ref(), Some(snap))
            })
    }

    pub(super) fn selection_current(&self, ticket: &SelectionTicket) -> bool {
        let cache = self.daily_ui.tree_cache.borrow();
        self.current_files(&cache) && cache.accepts(ticket)
    }

    pub(super) fn selection_expired(&mut self, cx: &mut Context<Self>) {
        self.tooltip_scope.invalidate();
        self.notice = Some(tr!(COMMIT_SELECTION_EXPIRED).into());
        cx.notify();
    }

    pub(super) fn batch_selected(&self) -> bool {
        self.uses_staging_view()
            && self
                .daily_ui
                .tree_cache
                .borrow()
                .selection
                .as_ref()
                .is_some_and(|s| s.len() > 1)
    }

    pub(super) fn preview_only(&self) -> bool {
        if !self.uses_staging_view() {
            return false;
        }
        let cache = self.daily_ui.tree_cache.borrow();
        cache.build.is_some()
            || cache.preparing.is_some()
            || cache.selection.as_ref().is_some_and(|s| {
                s.len() != 1
                    || !self
                        .workspace
                        .daily
                        .selection
                        .as_ref()
                        .is_some_and(|(side, path)| {
                            *side == s.side
                                && cache.rows.as_ref().and_then(|tree| s.preview(tree))
                                    == Some(path)
                        })
            })
    }

    pub(in crate::ui) fn dismiss_batch_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.batch_selected() {
            return false;
        }
        self.change_files(FileKey::Escape, cx);
        true
    }

    pub(super) fn sync_file_preview(&mut self, cx: &mut Context<Self>) {
        let cache = self.daily_ui.tree_cache.borrow();
        if !self.current_files(&cache) {
            return;
        }
        let Some(selection) = &cache.selection else {
            return;
        };
        let Some(path) = cache.rows.as_ref().and_then(|r| selection.preview(r)) else {
            return;
        };
        let side = selection.side;
        if self
            .workspace
            .daily
            .selection
            .as_ref()
            .is_some_and(|(s, p)| *s == side && p == path)
        {
            return;
        }
        let path = path.to_path_buf();
        let snapshot = cache.displayed.as_ref().unwrap().clone();
        drop(cache);
        self.dispatch_daily(
            DailyAction::OpenChange {
                snapshot,
                side,
                path,
            },
            cx,
        );
    }

    fn change_files(&mut self, key: FileKey, cx: &mut Context<Self>) {
        if self.overlay.is_some() || !self.current_files(&self.daily_ui.tree_cache.borrow()) {
            return;
        }
        self.tooltip_scope.invalidate();
        let cache = self.daily_ui.tree_cache.get_mut();
        let active = self.workspace.daily.selection.as_ref();
        match key {
            FileKey::All => cache.select_all(active),
            FileKey::Escape => cache.clear_files(true),
            FileKey::Step { down, extend } => {
                if let Some(index) = cache.step(down, extend, active) {
                    self.daily_ui
                        .files_scroll
                        .scroll_to_item(index, ScrollStrategy::Nearest);
                }
            }
        }
        self.sync_file_preview(cx);
        cx.notify();
    }

    pub(super) fn file_list_actions(
        &self,
        tree: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        use crate::ui::{
            ChangeExtendNext, ChangeExtendPrev, ChangeNext, ChangePrev, ClearChangeSelection,
            SelectAllChanges,
        };
        tree.key_context("CommitFiles")
            .track_focus(&self.commit_files_focus)
            .on_action(
                cx.listener(|v, _: &SelectAllChanges, _, cx| v.change_files(FileKey::All, cx)),
            )
            .on_action(cx.listener(|v, _: &ClearChangeSelection, _, cx| {
                if v.daily_ui
                    .tree_cache
                    .borrow()
                    .selection
                    .as_ref()
                    .is_some_and(|s| s.len() > 1)
                {
                    v.change_files(FileKey::Escape, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|v, _: &ChangeNext, _, cx| {
                v.change_files(
                    FileKey::Step {
                        down: true,
                        extend: false,
                    },
                    cx,
                )
            }))
            .on_action(cx.listener(|v, _: &ChangePrev, _, cx| {
                v.change_files(
                    FileKey::Step {
                        down: false,
                        extend: false,
                    },
                    cx,
                )
            }))
            .on_action(cx.listener(|v, _: &ChangeExtendNext, _, cx| {
                v.change_files(
                    FileKey::Step {
                        down: true,
                        extend: true,
                    },
                    cx,
                )
            }))
            .on_action(cx.listener(|v, _: &ChangeExtendPrev, _, cx| {
                v.change_files(
                    FileKey::Step {
                        down: false,
                        extend: true,
                    },
                    cx,
                )
            }))
    }

    pub(super) fn select_change(
        &mut self,
        snapshot: &Arc<ChangesSnapshot>,
        row: usize,
        side: DiffSide,
        path: &Path,
        mods: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let cache = self.daily_ui.tree_cache.borrow();
        if !self.current_files(&cache)
            || !same_arc(cache.displayed.as_ref(), Some(snapshot))
            || !matches!(cache.rows.as_ref().and_then(|r|r.rows.get(row)),Some(CommitTreeRow::File{entry,..}) if entry.path==path && entry.preferred_side==side)
        {
            return;
        }
        drop(cache);
        self.tooltip_scope.invalidate();
        let cache = self.daily_ui.tree_cache.get_mut();
        cache.select_file(
            row,
            mods.shift,
            mods.secondary(),
            self.workspace.daily.selection.as_ref(),
        );
        if cache.selection.is_none() {
            // Conflicts can be previewed and resolved but never enter a batch.
            self.dispatch_daily(
                DailyAction::OpenChange {
                    snapshot: snapshot.clone(),
                    side,
                    path: path.to_path_buf(),
                },
                cx,
            );
        } else {
            self.sync_file_preview(cx);
        }
        self.show_working_patch(true, cx);
        cx.notify();
    }

    pub(super) fn selection_toolbar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.uses_staging_view() {
            return None;
        }
        let cache = self.daily_ui.tree_cache.borrow();
        let selection = cache.selection.as_ref()?;
        let count = selection.len();
        if count < 2 {
            return None;
        }
        let stage = selection.side == DiffSide::Unstaged;
        let label = if stage {
            tr_format!(CommitUnstagedPicks, count)
        } else {
            tr_format!(CommitStagedPicks, count)
        };
        let title = if stage {
            tr_format!(CommitStagePicked, count)
        } else {
            tr_format!(CommitUnstagePicked, count)
        };
        let ticket = cache.ticket.clone();
        let enabled = self.current_files(&cache)
            && self.daily_can_write()
            && !self.workspace.daily.changes_loading
            && cache.preparing.is_none();
        let action = command_button("commit-apply-selection", title, true, enabled)
            .text_size(rems(0.75))
            .h(rems(1.5))
            .px(px(7.))
            .tooltip(tooltip(selection_label(stage, count)))
            .when(enabled, |b| {
                b.on_click(cx.listener(move |v, _, _, cx| v.dispatch_selection(&ticket, cx)))
            });
        let clear = icon_button(
            "commit-clear-selection",
            Icon::Close,
            tr!(DIALOG_CLEAR_SELECTION),
        )
        .size(px(22.))
        .on_click(cx.listener(|v, _, w, cx| {
            v.tooltip_scope.invalidate();
            v.daily_ui.tree_cache.get_mut().clear_files(false);
            v.commit_files_focus.focus(w, cx);
            cx.notify();
        }));
        Some(
            div()
                .h(px(32.))
                .flex_shrink_0()
                .px(px(6.))
                .gap(px(5.))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(rgb(theme().border))
                .child(
                    elide(label)
                        .text_size(rems(0.75))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme().brand_text))
                        .flex_1(),
                )
                .child(action)
                .child(clear),
        )
    }

    /// Never let a render-time path list authorize a later action. This
    /// ticket expires even when two clicks share one frame and Git snapshot.
    pub(super) fn dispatch_selection(&mut self, ticket: &SelectionTicket, cx: &mut Context<Self>) {
        if !self.selection_current(ticket)
            || !self.daily_can_write()
            || self.workspace.daily.changes_loading
        {
            self.selection_expired(cx);
            return;
        }
        let cache = self.daily_ui.tree_cache.get_mut();
        let (Some(selection), Some(tree), Some(snapshot)) = (
            cache.selection.clone(),
            cache.rows.clone(),
            cache.displayed.clone(),
        ) else {
            return;
        };
        if selection.len() < 2 {
            return;
        }
        let stage = selection.side == DiffSide::Unstaged;
        let ticket = ticket.clone();
        let order = tree.clone();
        let selected = selection.clone();
        let task = cx
            .background_executor()
            .spawn(async move { selected.paths(&order) });
        cache.preparing = Some(cx.spawn(async move |view, cx| {
            let paths = task.await;
            let _ = view.update(cx, |v, cx| {
                let cache = v.daily_ui.tree_cache.get_mut();
                if !Rc::ptr_eq(&ticket.0, &cache.ticket.0) {
                    return;
                }
                cache.preparing = None;
                cx.notify();
                if !v.selection_current(&ticket)
                    || !v.daily_can_write()
                    || v.workspace.daily.changes_loading
                {
                    v.selection_expired(cx);
                    return;
                }
                let includes = |path: &Path| {
                    tree.position(selection.side, path)
                        .is_some_and(|i| selection.selected.contains(i))
                };
                if v.file_viewer_ui
                    .dirty_editor_paths(cx)
                    .iter()
                    .any(|p| includes(p))
                {
                    v.notice = Some(tr!(WORKING_EDIT_REQUIRED).into());
                    return;
                }
                let key = draft_key(&snapshot.worktree);
                if let Some(overrides) = v.daily_ui.inclusion_overrides.get_mut(&key) {
                    let len = overrides.len();
                    overrides.retain(|p, _| !includes(p));
                    if overrides.len() != len {
                        v.daily_ui.inclusion_version = v.daily_ui.inclusion_version.wrapping_add(1);
                    }
                }
                v.retain_active_tab();
                v.dispatch_daily(
                    if stage {
                        DailyAction::BatchStage { snapshot, paths }
                    } else {
                        DailyAction::BatchUnstage { snapshot, paths }
                    },
                    cx,
                );
            });
        }));
        cx.notify();
    }
}

enum FileKey {
    All,
    Escape,
    Step { down: bool, extend: bool },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(names: &[&str]) -> Arc<CommitRows> {
        let rows = names
            .iter()
            .map(|name| CommitTreeRow::File {
                depth: 0,
                show_parent_hint: false,
                entry: MergedChange::from_single(
                    DiffSide::Unstaged,
                    FileChange {
                        path: PathBuf::from(name),
                        previous_path: None,
                        kind: ChangeKind::Modified,
                    },
                ),
            })
            .collect();
        Arc::new(CommitRows::new(rows, true))
    }

    #[test]
    fn a_second_click_in_the_same_frame_expires_both_button_and_menu() {
        let rows = files(&["a", "b", "c"]);
        let mut cache = CommitTreeCache {
            rows: Some(rows.clone()),
            ..Default::default()
        };
        cache.select_all(None);
        let button = cache.ticket.clone();
        let menu = button.clone();
        assert!(cache.accepts(&button));
        cache.select_file(1, false, true, None);
        assert!(!cache.accepts(&button));
        assert!(!cache.accepts(&menu));
        let current = cache.selection.as_ref().unwrap();
        assert_eq!(
            current.paths(&rows),
            [PathBuf::from("a"), PathBuf::from("c")]
        );
        assert_eq!(current.preview(&rows), Some(Path::new("a")));
        cache.select_file(1, false, true, None);
        assert!(!cache.accepts(&menu)); // even if the count is the same again
    }

    #[test]
    fn first_modifier_uses_implicit_preview_and_keyboard_survives_a_fold() {
        let before = files(&["hidden", "a", "b", "c"]);
        let mut cache = CommitTreeCache {
            rows: Some(before.clone()),
            ..Default::default()
        };
        let initial = (DiffSide::Unstaged, PathBuf::from("a"));
        cache.select_file(3, false, true, Some(&initial));
        let selected = cache.selection.as_ref().unwrap();
        assert_eq!(selected.len(), 2);
        let folded = files(&["c", "a", "b"]);
        let mapped = selected.remap(&before, &folded);
        assert_eq!(mapped.preview(&folded), Some(Path::new("c")));
        assert_eq!(
            mapped.paths(&folded),
            [PathBuf::from("c"), PathBuf::from("a")]
        );
        cache.selection = Some(mapped);
        cache.rows = Some(folded.clone());
        cache.select_all(None);
        assert_eq!(cache.selection.as_ref().unwrap().len(), 3);
        cache.clear_files(true);
        assert_eq!(
            cache.selection.as_ref().unwrap().paths(&folded),
            [PathBuf::from("c")]
        );
        assert_eq!(cache.step(true, true, None), Some(1));
        assert_eq!(cache.selection.as_ref().unwrap().len(), 2);
        cache.clear_files(false);
        assert_eq!(cache.selection.as_ref().unwrap().preview(&folded), None);
        cache.select_all(None);
        assert_eq!(cache.selection.as_ref().unwrap().len(), 3);
    }

    #[test]
    fn refresh_does_not_add_new_files_or_keep_hidden_targets() {
        let before = files(&["a", "b", "c", "d"]);
        let mut selected = FileSelection::empty(DiffSide::Unstaged);
        selected.click(0, false, false);
        selected.click(3, true, false);
        let after = files(&["a", "new", "c"]);
        let kept = selected.remap(&before, &after);
        assert_eq!(kept.paths(&after), [PathBuf::from("a"), PathBuf::from("c")]);
        assert_eq!(kept.preview(&after), Some(Path::new("c")));
        let empty = kept.remap(&after, &files(&[]));
        assert_eq!(empty.len(), 0);
    }

    #[test]
    fn large_contiguous_ranges_and_exclusions_are_compact() {
        let mut s = FileSelection::empty(DiffSide::Staged);
        s.click(99_999, false, false);
        s.click(0, true, false);
        assert_eq!((s.len(), s.selected.runs.len()), (100_000, 1));
        s.click(50_000, false, true);
        assert_eq!((s.len(), s.selected.runs.len()), (99_999, 2));
        s.click(50_000, false, true);
        assert_eq!((s.len(), s.selected.runs.len()), (100_000, 1));
        assert!(!s.includes(DiffSide::Unstaged, 50_000));
    }

    #[test]
    fn disjoint_ranges_match_a_reference_set() {
        let mut ranges = Ranges::default();
        let mut expected = BTreeSet::new();
        for i in 0..500_usize {
            let a = i * 47 % 103;
            let b = a + 1 + i % 8;
            if i % 4 == 0 {
                ranges.insert(a, b);
                expected.extend(a..b);
            } else {
                ranges.remove(a);
                expected.remove(&a);
            }
            assert_eq!(ranges.count, expected.len());
            for n in 0..112 {
                assert_eq!(ranges.contains(n), expected.contains(&n));
            }
        }
    }
}
