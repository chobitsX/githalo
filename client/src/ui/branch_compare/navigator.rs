//! One set of file-list interactions for the branch, revision and fullscreen views.
use super::render::{compare_dir_row, compare_tree_file_row, with_vertical_scrollbar};
use super::*;
use crate::ui::FullscreenDiffSource;
use githalo::workspace::RepoOpAction;
use gpui::{
    FocusHandle, KeyDownEvent, Pixels, Role, ScrollStrategy, anchored, deferred, point,
    uniform_list,
};

pub(in crate::ui) struct FileNavigator {
    pub(in crate::ui) selected: Option<usize>,
    cursor: Option<usize>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
    pub(super) focus: FocusHandle,
    menu: bool,
    pub(super) tree_changed: bool,
}

#[derive(Clone, Copy)]
enum Action {
    Pick(usize),
    Toggle(usize),
    All(bool),
    Group(bool),
    Locate,
    Menu(bool),
    Key(Key),
}
#[derive(Clone, Copy)]
enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Home,
    End,
}

fn needs_read(same: bool, failed: bool, working_tree: bool, loading: bool) -> bool {
    !same || failed || (working_tree && !loading)
}

impl FileNavigator {
    pub(in crate::ui) fn new(cx: &mut Context<DesktopView>) -> Self {
        Self {
            selected: None,
            cursor: None,
            scroll: UniformListScrollHandle::new(),
            scrollbar: ListScrollbar::default(),
            focus: cx.focus_handle(),
            menu: false,
            tree_changed: false,
        }
    }

    pub(super) fn for_fullscreen(
        index: usize,
        tree: &mut CompareFileTree,
        opened: &mut Vec<usize>,
        cx: &mut Context<DesktopView>,
    ) -> Self {
        let mut nav = Self::new(cx);
        nav.selected = Some(index);
        if let Some(row) = tree.reveal_with(index, |id| opened.push(id)) {
            nav.scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        nav
    }

    pub(super) fn resume(
        &mut self,
        tree: &mut CompareFileTree,
        index: usize,
        changed: bool,
        opened: &[usize],
    ) {
        self.menu = false;
        if !changed && self.selected == Some(index) {
            for &id in opened.iter().rev() {
                tree.toggle_dir(id);
            }
            return;
        }
        self.cursor = None;
        let target = if self.selected == Some(index) {
            self.selected_row(tree)
        } else {
            tree.reveal(index)
        };
        if let Some(row) = target {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(in crate::ui) fn retry(&self, cx: &mut Context<DesktopView>) -> impl IntoElement + use<> {
        let owner = self.focus.clone();
        let file = self.selected;
        text_button("retry-comparison-preview", tr!(COMMON_RETRY), false).on_click(cx.listener(
            move |view, _, w, cx| {
                if let Some(index) = file
                    && view
                        .active_files()
                        .is_some_and(|p| p.nav.selected == Some(index) && !p.busy)
                {
                    view.file_action(&owner, Action::Pick(index), w, cx);
                }
            },
        ))
    }

    fn selected_row(&self, tree: &CompareFileTree) -> Option<usize> {
        let index = self.selected?;
        tree.row_for_file(index)
            .or_else(|| tree.folder_row(tree.hidden_in(index)?))
    }

    fn key(&mut self, tree: &CompareFileTree, key: Key) -> Option<Action> {
        let current = self.cursor.or_else(|| self.selected_row(tree));
        let row = current.unwrap_or_default();
        let next = match key {
            Key::Up => row.saturating_sub(1),
            Key::Down => current.map_or(0, |i| i + 1),
            Key::Home => 0,
            Key::End => tree.len().checked_sub(1)?,
            Key::Left | Key::Right | Key::Enter => match tree.row(row)? {
                CompareFileRow::Directory { id, expanded, .. }
                    if matches!(
                        (key, expanded),
                        (Key::Enter, _) | (Key::Left, true) | (Key::Right, false)
                    ) =>
                {
                    return Some(Action::Toggle(id));
                }
                CompareFileRow::Directory { .. } if matches!(key, Key::Right) => row + 1,
                CompareFileRow::File { source_index, .. } if matches!(key, Key::Enter) => {
                    return Some(Action::Pick(source_index));
                }
                _ if matches!(key, Key::Left) => tree.parent_of(row)?,
                _ => return None,
            },
        };
        let entry = tree.row(next)?;
        self.cursor = Some(next);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        if let CompareFileRow::File { source_index, .. } = entry {
            Some(Action::Pick(source_index))
        } else {
            None
        }
    }

    // A picked source index is the only action that can request a different preview.
    fn apply(&mut self, tree: &mut CompareFileTree, action: Action) -> Option<usize> {
        self.menu = false;
        let action = if let Action::Key(key) = action {
            self.key(tree, key)?
        } else {
            action
        };
        self.tree_changed |= matches!(
            action,
            Action::Toggle(_) | Action::All(_) | Action::Group(_)
        );
        match action {
            Action::Pick(index) => {
                self.cursor = None;
                return Some(index);
            }
            Action::Menu(open) => {
                self.menu = open;
                return None;
            }
            Action::Toggle(id) => {
                self.cursor = tree.folder_row(id);
                tree.toggle_dir(id);
                return None;
            }
            Action::Group(grouped) => tree.set_grouped(grouped, self.selected),
            Action::All(expand) => tree.set_all_expanded(expand),
            Action::Locate => {
                if let Some(index) = self.selected {
                    tree.reveal(index);
                }
            }
            Action::Key(_) => unreachable!(),
        }
        self.cursor = None;
        self.scrollbar = ListScrollbar::default();
        if let Some(row) = self.selected_row(tree) {
            self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
        None
    }
}

pub(in crate::ui) struct FilePanel<'a> {
    pub(in crate::ui) nav: &'a FileNavigator,
    pub(in crate::ui) tree: &'a CompareFileTree,
    pub(in crate::ui) files: &'a [ChangedFile],
    pub(in crate::ui) busy: bool,
    pub(in crate::ui) branch: bool,
}

impl DesktopView {
    fn active_files(&self) -> Option<FilePanel<'_>> {
        match &self.overlay {
            Some(Overlay::Dialog(Dialog::BranchCompare(c))) => {
                let f = c.files.as_ref()?;
                Some(FilePanel {
                    nav: &f.navigator,
                    tree: &f.tree,
                    files: &f.list,
                    busy: c.listing.is_some(),
                    branch: true,
                })
            }
            Some(Overlay::Dialog(Dialog::CompareRevisions(d))) => {
                let data = self.workspace.repo_ops.compare.as_ref()?;
                Some(FilePanel {
                    nav: &d.navigator,
                    tree: &data.tree,
                    files: &data.files,
                    busy: false,
                    branch: false,
                })
            }
            _ => {
                let side = self.comparison_sidebar.as_ref()?;
                (self.fullscreen_diff == Some(FullscreenDiffSource::CustomTab(side.tab_id)))
                    .then_some(FilePanel {
                        nav: &side.navigator,
                        tree: &side.tree,
                        files: &side.files,
                        busy: self.overlay.is_some(),
                        branch: false,
                    })
            }
        }
    }

    pub(in crate::ui) fn dismiss_compare_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let nav = match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::BranchCompare(c))) => {
                c.files.as_mut().map(|f| &mut f.navigator)
            }
            Some(Overlay::Dialog(Dialog::CompareRevisions(d))) => Some(&mut d.navigator),
            None => self.comparison_sidebar.as_mut().map(|s| &mut s.navigator),
            _ => None,
        };
        if let Some(nav) = nav
            && std::mem::take(&mut nav.menu)
        {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn select_revision_file(
        &mut self,
        index: usize,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::CompareRevisions(d))) = &mut self.overlay else {
            return;
        };
        let state = &self.workspace.repo_ops;
        let Some(data) = state.compare.as_ref() else {
            return;
        };
        let Some(file) = data.files.get(index).cloned() else {
            return;
        };
        let same = d.navigator.selected.replace(index) == Some(index);
        // Working-tree reads can change without any change to HEAD.
        if !force
            && !needs_read(
                same,
                data.diff_failed,
                data.to_working_tree,
                state.compare_diff_loading,
            )
        {
            return;
        }
        let action = if data.to_working_tree {
            RepoOpAction::LoadCompareWorkingTreeDiff {
                target: data.target.clone(),
                from_oid: data.from_oid.clone(),
                file,
            }
        } else {
            RepoOpAction::LoadCompareDiff {
                target: data.target.clone(),
                from_oid: data.from_oid.clone(),
                to_oid: data.to_oid.clone(),
                file,
            }
        };
        self.dispatch_repo_op(action, cx);
    }

    fn file_action(
        &mut self,
        owner: &FocusHandle,
        action: Action,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Rows are virtualized. Never replay a click against a replacement list.
        let Some(panel) = self.active_files() else {
            return;
        };
        if panel.busy || &panel.nav.focus != owner {
            return;
        }
        let focus = !matches!(action, Action::Menu(false));
        let ignore = self.diff_ignore_whitespace;
        cx.notify();
        match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::BranchCompare(_))) => {
                let Some(c) = self.comparison_mut() else {
                    return;
                };
                let Some(f) = &mut c.files else { return };
                if let Action::Group(grouped) = action {
                    c.files_grouped = grouped;
                }
                if let Some(index) = f.navigator.apply(&mut f.tree, action) {
                    c.select_file(index, ignore, false, cx);
                }
            }
            Some(Overlay::Dialog(Dialog::CompareRevisions(d))) => {
                let Some(data) = self.workspace.repo_ops.compare.as_mut() else {
                    return;
                };
                if data.target != d.target
                    || data.from_oid != d.from_oid
                    || data.to_oid != d.to_oid
                    || data.to_working_tree != d.to_working_tree
                {
                    return;
                }
                if let Some(index) = d.navigator.apply(&mut data.tree, action) {
                    self.select_revision_file(index, false, cx);
                }
            }
            None => {
                let Some(side) = &mut self.comparison_sidebar else {
                    return;
                };
                if let Some(index) = side.navigator.apply(&mut side.tree, action)
                    && side.navigator.selected != Some(index)
                    && let Some(file) = side.files.get(index).cloned()
                {
                    side.navigator.selected = Some(index);
                    self.select_fullscreen_comparison_file(file, w, cx);
                }
            }
            _ => return,
        }
        if focus {
            owner.focus(w, cx);
        }
    }
}

impl FilePanel<'_> {
    fn header(&self, width: Pixels, cx: &mut Context<DesktopView>) -> Div {
        let t = theme();
        let grouped = self.tree.is_grouped();
        let has_dirs = self.tree.has_directories();
        let compact = width < px(208.);
        let title = width >= px(232.) || !has_dirs;
        let caption = if width >= px(274.) && self.files.len() < 10000 {
            tr!(COMMON_CHANGED_FILES)
        } else {
            tr!(NAV_FILES)
        };
        let folder_icon =
            width >= px(232.) || !title && (width >= px(178.) || self.files.len() < 1000);
        let prefix = if self.branch {
            "branch-files"
        } else {
            "comparison-files"
        };
        let can_expand = self.tree.can_expand_all() && !self.busy;
        let can_collapse = self.tree.can_collapse_all() && !self.busy;
        let hidden = self
            .nav
            .selected
            .and_then(|s| self.tree.hidden_in(s))
            .is_some();
        let menu = self.nav.menu && compact && grouped && !self.busy;
        let button = |i: usize,
                      icon: Icon,
                      label: &'static str,
                      enabled: bool,
                      accent: bool,
                      action: Action,
                      cx: &mut Context<DesktopView>| {
            let owner = self.nav.focus.clone();
            div()
                .id((prefix, i))
                .role(Role::Button)
                .aria_label(label)
                .size(px(if compact { 20. } else { 22. }))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .when(!enabled, |b| b.opacity(0.34))
                .when(accent, |b| b.bg(rgb(t.active)))
                .tooltip(tooltip(label.to_owned()))
                .when(enabled, |b| {
                    b.tab_index(0)
                        .cursor_pointer()
                        .focus_visible(|s| s.border_1().border_color(rgb(t.brand)))
                        .hover(move |s| s.bg(rgb(if accent { t.active_border } else { t.hover })))
                        .active(|s| s.bg(rgb(t.active_border)))
                        .on_click(
                            cx.listener(move |v, _, w, cx| v.file_action(&owner, action, w, cx)),
                        )
                })
                .child(icon_sized(
                    icon,
                    if accent { t.brand_text } else { t.muted },
                    14.,
                ))
        };
        let mut bar = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(32.))
            .px(px(if compact { 4. } else { 7. }))
            .gap(px(if compact { 1. } else { 3. }))
            .bg(rgb(t.sidebar_bg))
            .border_b_1()
            .border_color(rgb(t.border))
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .when(folder_icon, |b| {
                b.child(icon_sized(Icon::Folder, t.muted, 14.))
            })
            .when(title, |b| b.child(elide(caption).min_w_0()))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(if compact { 11. } else { 12. }))
                    .text_color(rgb(t.muted))
                    .child(self.files.len().to_string()),
            )
            .child(div().flex_1().min_w_0())
            .child(button(
                0,
                Icon::Target,
                tr!(COMPARE_LOCATE_FILE),
                !self.busy && self.nav.selected.is_some(),
                hidden,
                Action::Locate,
                cx,
            ));
        if has_dirs && grouped {
            if compact {
                let trigger = button(
                    1,
                    Icon::More,
                    tr!(COMPARE_FOLDER_ACTIONS),
                    !self.busy,
                    menu,
                    Action::Menu(!menu),
                    cx,
                )
                .aria_expanded(menu);
                let mut anchor = div().relative().child(trigger);
                if menu {
                    let owner = self.nav.focus.clone();
                    let mut popup = div()
                        .id("compare-directories")
                        .role(Role::Menu)
                        .occlude()
                        .w(px(202.))
                        .p(px(4.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(t.border_strong))
                        .bg(rgb(t.popup))
                        .shadow_md()
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down_out(cx.listener(move |v, _, w, cx| {
                            v.file_action(&owner, Action::Menu(false), w, cx)
                        }));
                    for (expand, label, icon, enabled) in [
                        (true, tr!(COMMIT_EXPAND_ALL), Icon::ExpandAll, can_expand),
                        (
                            false,
                            tr!(COMMIT_COLLAPSE_ALL_DIRECTORIES),
                            Icon::CollapseAll,
                            can_collapse,
                        ),
                    ] {
                        let owner = self.nav.focus.clone();
                        popup = popup.child(
                            div()
                                .id(("directory-action", usize::from(expand)))
                                .role(Role::MenuItem)
                                .aria_label(label)
                                .h(px(28.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(6.))
                                .rounded(px(4.))
                                .text_size(px(12.))
                                .when(!enabled, |b| b.opacity(0.4))
                                .when(enabled, |b| {
                                    b.cursor_pointer()
                                        .tab_index(0)
                                        .hover(|s| s.bg(rgb(t.hover)))
                                        .active(|s| s.bg(rgb(t.active)))
                                        .on_click(cx.listener(move |v, _, w, cx| {
                                            v.file_action(&owner, Action::All(expand), w, cx)
                                        }))
                                })
                                .child(icon_sized(icon, t.muted, 14.))
                                .child(label),
                        );
                    }
                    anchor = anchor.child(
                        deferred(
                            anchored()
                                .offset(point(px(-100.), px(3.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(popup),
                        )
                        .with_priority(5),
                    );
                }
                bar = bar.child(anchor);
            } else {
                bar = bar
                    .child(button(
                        1,
                        Icon::ExpandAll,
                        tr!(COMMIT_EXPAND_ALL),
                        can_expand,
                        false,
                        Action::All(true),
                        cx,
                    ))
                    .child(button(
                        2,
                        Icon::CollapseAll,
                        tr!(COMMIT_COLLAPSE_ALL_DIRECTORIES),
                        can_collapse,
                        false,
                        Action::All(false),
                        cx,
                    ));
            }
        }
        if has_dirs {
            bar = bar.child(
                diff_toggle_group()
                    .child(
                        button(
                            3,
                            Icon::FolderHierarchy,
                            tr!(SIDEBAR_VIEW_FOLDERS),
                            !self.busy,
                            grouped,
                            Action::Group(true),
                            cx,
                        )
                        .aria_selected(grouped),
                    )
                    .child(
                        button(
                            4,
                            Icon::FlatList,
                            tr!(SIDEBAR_VIEW_FLAT),
                            !self.busy,
                            !grouped,
                            Action::Group(false),
                            cx,
                        )
                        .aria_selected(!grouped),
                    ),
            );
        }
        bar
    }
    pub(in crate::ui) fn render(
        &self,
        width: Pixels,
        empty_message: &'static str,
        cx: &mut Context<DesktopView>,
    ) -> Div {
        let mut panel = super::render::panel().child(self.header(width, cx));
        if self.files.is_empty() {
            return panel.child(empty(empty_message));
        }
        let grouped = self.tree.is_grouped();
        let owner = self.nav.focus.clone();
        let weak = cx.weak_entity();
        let key = if self.branch {
            "branch-compare-files"
        } else {
            "compare-files"
        };
        let list = uniform_list(key, self.tree.len(), move |range, w, cx| {
            let Some(view) = weak.upgrade() else {
                return Vec::new();
            };
            let Some(p) = view
                .read(cx)
                .active_files()
                .filter(|p| p.nav.focus == owner)
            else {
                return Vec::new();
            };
            let height = if p.branch { 28. } else { 26. };
            let selected = p.nav.selected;
            let hidden = selected.and_then(|s| p.tree.hidden_in(s));
            let focused = owner.is_focused(w);
            range
                .filter_map(|i| {
                    let (row, action) = match p.tree.row(i)? {
                        CompareFileRow::Directory {
                            id,
                            path,
                            label,
                            depth,
                            expanded,
                            file_count,
                        } => (
                            compare_dir_row(
                                ("compare-dir", id),
                                path,
                                label,
                                depth,
                                expanded,
                                file_count,
                                height,
                                !p.branch,
                                width,
                                hidden == Some(id),
                            )
                            .when(focused && p.nav.cursor == Some(i), |b| {
                                b.bg(rgb(theme().hover))
                            }),
                            Action::Toggle(id),
                        ),
                        CompareFileRow::File {
                            source_index,
                            depth,
                        } => (
                            compare_tree_file_row(
                                ("compare-file", source_index),
                                p.files.get(source_index)?,
                                depth,
                                grouped,
                                p.tree.has_directories(),
                                selected == Some(source_index),
                                height,
                                !p.branch,
                                width,
                            ),
                            Action::Pick(source_index),
                        ),
                    };
                    let owner = owner.clone();
                    let active = matches!(action, Action::Pick(index) if selected == Some(index));
                    Some(
                        row.when(!p.busy, |b| {
                            b.cursor_pointer()
                                .when(!active, |b| b.hover(|s| s.bg(rgb(theme().hover))))
                                .active(|s| s.bg(rgb(theme().active_border)))
                                .on_click(w.listener_for(&view, move |v, _, w, cx| {
                                    v.file_action(&owner, action, w, cx)
                                }))
                        })
                        .into_any_element(),
                    )
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.nav.scroll)
        .flex_1()
        .min_h_0()
        .min_w_0()
        .h_full()
        .when(!self.branch, |l| l.pl(px(4.)).py(px(4.)));
        let owner = self.nav.focus.clone();
        panel = panel.child(
            with_vertical_scrollbar(list, &self.nav.scroll, &self.nav.scrollbar, (key, 6usize))
                .id((key, 7usize))
                .role(if grouped { Role::Tree } else { Role::List })
                .aria_label(tr!(COMMON_CHANGED_FILES))
                .track_focus(&self.nav.focus)
                .tab_index(0)
                .on_key_down(cx.listener(move |v, e: &KeyDownEvent, w, cx| {
                    if e.keystroke.modifiers.modified() {
                        return;
                    }
                    let k = match e.keystroke.key.as_str() {
                        "up" => Key::Up,
                        "down" => Key::Down,
                        "left" => Key::Left,
                        "right" => Key::Right,
                        "home" => Key::Home,
                        "end" => Key::End,
                        "enter" | "space" => Key::Enter,
                        _ => return,
                    };
                    v.file_action(&owner, Action::Key(k), w, cx);
                    cx.stop_propagation();
                })),
        );
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeat_selection_preserves_loaded_revisions_but_rechecks_disk_and_retries_failures() {
        assert!(!needs_read(true, false, false, false));
        assert!(!needs_read(true, false, true, true));
        assert!(needs_read(true, false, true, false));
        assert!(needs_read(true, true, false, false));
        assert!(needs_read(false, false, false, true));
    }
}
