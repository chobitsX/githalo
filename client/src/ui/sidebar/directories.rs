//! Compose virtual rows from the registry's precomputed directory index.
//! Folder rows never participate in repository actions or change worktree identity.
use super::tree::TreeLine;
use super::*;
use githalo::workspace::{DirectoryScope, Workspace};
use std::sync::Arc;

const MAX_SEGMENTS: usize = 3;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FolderRow {
    pub scope: DirectoryScope,
    pub group: Option<GroupId>,
    pub key: Arc<str>,
    pub name: Arc<str>,
    pub line: TreeLine,
    pub segments: u8,
    pub direct: usize,
    pub expanded: bool,
    pub filtering: bool,
    pub active: bool,
    pub count: usize,
    pub sync: usize,
    pub dirty: usize,
}

#[derive(Clone, Copy)]
enum Visit {
    Repo(WorktreeId),
    Folder(usize),
}

#[derive(Default)]
struct Bucket {
    items: Vec<Visit>,
    present: bool,
    direct: usize,
    count: usize,
    sync: usize,
    dirty: usize,
    active: bool,
    inspected: bool,
}

pub(super) enum Item {
    Folder(FolderRow),
    Branch(WorktreeId, FolderRow),
    Repo(WorktreeId, Option<TreeLine>),
}

pub(super) fn scope_for(group: Option<GroupId>, parent: Option<WorktreeId>) -> DirectoryScope {
    parent.map_or(DirectoryScope::Group(group), DirectoryScope::Parent)
}

pub(super) fn depth(
    ws: &Workspace,
    group: Option<GroupId>,
    parent: Option<WorktreeId>,
    id: WorktreeId,
) -> usize {
    let scope = scope_for(group, parent);
    let Some(view) = ws
        .directory_view(scope)
        .filter(|_| ws.directory_mode_in(group, scope))
    else {
        return 0;
    };
    view.folder(id).map_or(0, |i| 1 + view.nodes[i].depth)
}

pub(super) fn folder_key(
    ws: &Workspace,
    group: Option<GroupId>,
    scope: DirectoryScope,
    id: WorktreeId,
) -> Option<Arc<str>> {
    let view = ws
        .directory_view(scope)
        .filter(|_| ws.directory_mode_in(group, scope))?;
    Some(view.nodes[view.folder(id)?].key.clone())
}

/// Each registration contributes once to its immediate bucket. A single
/// reverse pass rolls the counts up, regardless of the depth of a path.
pub(super) fn outline(
    ws: &Workspace,
    group: Option<GroupId>,
    parent: Option<WorktreeId>,
    ids: impl IntoIterator<Item = WorktreeId>,
    filtering: bool,
    inspect: Option<WorktreeId>,
    matches: impl Fn(WorktreeId) -> bool,
) -> Vec<Item> {
    let scope = scope_for(group, parent);
    let ids = ids.into_iter();
    let Some(view) = ws
        .directory_view(scope)
        .filter(|v| ws.directory_ready_in(group, scope) && !v.nodes.is_empty())
    else {
        return ids.map(|id| Item::Repo(id, None)).collect();
    };
    let mut rows = Vec::with_capacity(ids.size_hint().0 + view.nodes.len());
    let mut buckets: Vec<_> = (0..view.nodes.len()).map(|_| Bucket::default()).collect();
    let mut roots = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        let branch = view.branch(id);
        if let Some(i) = branch {
            buckets[i].present = true;
        }
        let item = branch.map_or(Visit::Repo(id), Visit::Folder);
        let Some(folder) = view.folder(id) else {
            roots.push(item);
            continue;
        };
        let b = &mut buckets[folder];
        b.items.push(item);
        let children = parent
            .is_none()
            .then(|| ws.nested.get(&id))
            .flatten()
            .into_iter()
            .flat_map(|n| n.children.iter().copied());
        for target in std::iter::once(id).chain(children) {
            if filtering && !matches(target) || (parent.is_none() && !seen.insert(target)) {
                continue;
            }
            let Some(repo) = ws.repo(target) else {
                continue;
            };
            b.direct += usize::from(target == id);
            b.count += 1;
            b.sync += usize::from(repo_is_live_diverged(repo));
            b.dirty += usize::from(repo_is_dirty(repo));
            b.active |= ws.selected == Some(target);
            b.inspected |= inspect == Some(target);
        }
    }
    for (i, node) in view.nodes.iter().enumerate().rev() {
        if let Some(p) = node.parent {
            let (parents, children) = buckets.split_at_mut(i);
            let a = &mut parents[p];
            let b = &children[0];
            a.count += b.count;
            a.sync += b.sync;
            a.dirty += b.dirty;
            a.active |= b.active;
            a.inspected |= b.inspected;
        }
    }
    // Place a repository with children in its original peer order. Plain
    // directories and search-only ancestors follow, in directory order.
    for (i, node) in view.nodes.iter().enumerate() {
        if !buckets[i].present && buckets[i].count > 0 {
            let items = if let Some(p) = node.parent {
                &mut buckets[p].items
            } else {
                &mut roots
            };
            items.push(Visit::Folder(i));
        }
    }
    let mut pending = Vec::with_capacity(roots.len());
    push_children(&mut pending, &roots, parent.map(|_| TreeLine::ROOT));
    while let Some((item, line)) = pending.pop() {
        let mut i = match item {
            Visit::Repo(id) => {
                rows.push(Item::Repo(id, Some(line)));
                continue;
            }
            Visit::Folder(i) => i,
        };
        let first = i;
        while i - first + 1 < MAX_SEGMENTS
            && view.nodes[i].join_next
            && (filtering || buckets[i].inspected || ws.directory_open(scope, i, buckets[i].active))
        {
            i += 1;
        }
        let node = &view.nodes[i];
        let b = &buckets[i];
        if b.count == 0 {
            if b.present
                && let Some(id) = node.repo
            {
                rows.push(Item::Repo(id, Some(line)));
            }
            continue;
        }
        let expanded = filtering || b.inspected || ws.directory_open(scope, i, b.active);
        let row = FolderRow {
            scope,
            group,
            key: node.key.clone(),
            name: node.name.clone(),
            line,
            segments: (i - first + 1) as u8,
            expanded,
            filtering,
            active: b.active,
            count: b.count,
            direct: b.direct,
            sync: b.sync,
            dirty: b.dirty,
        };
        if let Some(id) = node.repo {
            rows.push(Item::Branch(id, row));
        } else {
            rows.push(Item::Folder(row));
        }
        if expanded {
            push_children(&mut pending, &b.items, Some(line));
        }
    }
    rows
}

fn push_children(stack: &mut Vec<(Visit, TreeLine)>, children: &[Visit], parent: Option<TreeLine>) {
    stack.extend(
        children
            .iter()
            .rev()
            .enumerate()
            .map(|(i, &child)| (child, parent.map_or(TreeLine::ROOT, |p| p.child(i != 0)))),
    );
}

impl FolderRow {
    fn parts<'a>(&self, ws: &'a Workspace) -> &'a [githalo::registry::DirectoryNode] {
        if self.segments > 1
            && let Some(view) = ws.directory_view(self.scope)
            && let Some(last) = view.index(&self.key)
        {
            return &view.nodes[last + 1 - usize::from(self.segments)..=last];
        }
        &[]
    }

    fn summary(&self) -> String {
        let counts = tr_format!(
            SidebarDirectorySummary,
            count = self.count,
            sync = self.sync,
            dirty = self.dirty
        );
        tr_format!(SidebarDirectoryDetail, direct = self.direct, value = counts)
    }
}

pub(super) type HiddenRows =
    std::collections::BTreeMap<(DirectoryScope, Arc<str>), Vec<SidebarRow>>;

impl SidebarBoardCache {
    /// A pure disclosure keeps row order, membership and summaries intact.
    /// Reuse the contiguous slots until a data/selection/filter change forces
    /// a normal board rebuild. Never duplicate rows in this cache.
    fn splice_directory(
        &mut self,
        ws: &Workspace,
        ix: usize,
        folder: &FolderRow,
        previous: u64,
    ) -> Option<(usize, usize)> {
        let key = self.key.as_mut()?;
        if key.board_version != previous
            || ws.board_version != previous.wrapping_add(1)
            || key.inspection.is_some()
            || self.pending_drop.is_some()
            || self.landing.is_some()
            || key.selected != ws.selected
            || key.filter_mode != RepoFilterMode::All
            || !key.query.trim().is_empty()
        {
            return None;
        }
        let scope = folder.scope;
        let group = folder.group;
        let view = ws.directory_view(scope)?;
        let index = view.index(&folder.key)?;
        // Parent preferences are shared across groups. A second projection
        // needs the normal rebuild so its copy changes at the same time.
        if view.nodes[index].join_next
            || view.shared
            || (matches!(scope, DirectoryScope::Group(_))
                && view.nodes[index]
                    .repo
                    .is_some_and(|id| ws.nested.contains_key(&id)))
        {
            return None;
        }
        let header = match self.rows.get_mut(ix)? {
            SidebarRow::FolderHeader(f) => f,
            SidebarRow::Repo {
                id,
                group,
                nested_parent,
                ..
            } => self.branches.get_mut(&(*group, *nested_parent, *id))?,
            _ => return None,
        };
        if header != folder || ws.directory_open(scope, index, folder.active) == folder.expanded {
            return None;
        }
        let token = (scope, folder.key.clone());
        let start = ix + 1;
        header.expanded = !folder.expanded;
        let delta = if folder.expanded {
            let end = view.nodes[index].end;
            let within = |row: &SidebarRow| match row {
                SidebarRow::FolderHeader(child) if child.group == group => {
                    if child.scope == scope {
                        view.index(&child.key).is_some_and(|i| i > index && i < end)
                    } else if let (DirectoryScope::Group(_), DirectoryScope::Parent(p)) =
                        (scope, child.scope)
                    {
                        view.contains(index, p)
                    } else {
                        false
                    }
                }
                SidebarRow::Repo {
                    id,
                    group: g,
                    nested_parent,
                    ..
                } if *g == group => match scope {
                    DirectoryScope::Parent(p) => {
                        *nested_parent == Some(p) && view.contains(index, *id)
                    }
                    DirectoryScope::Group(_) => view.contains(index, nested_parent.unwrap_or(*id)),
                },
                SidebarRow::NestedControls {
                    parent_id,
                    group: g,
                    ..
                }
                | SidebarRow::ScanningNested {
                    parent_id,
                    group: g,
                }
                | SidebarRow::DiscoveredNested {
                    parent_id,
                    group: g,
                    ..
                } => {
                    *g == group
                        && matches!(scope, DirectoryScope::Group(_))
                        && view.contains(index, *parent_id)
                }
                _ => false,
            };
            let count = self.rows[start..].partition_point(within);
            if count == 0 {
                return None;
            }
            self.hidden_rows
                .insert(token, self.rows.drain(start..start + count).collect());
            (count, 0)
        } else {
            let rows = self.hidden_rows.remove(&token)?;
            let count = rows.len();
            self.rows.splice(start..start, rows);
            (0, count)
        };
        key.board_version = ws.board_version;
        Some(delta)
    }
}

impl DesktopView {
    fn toggle_directory(
        &mut self,
        ix: usize,
        folder: &FolderRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if folder.filtering {
            return;
        }
        self.dismiss_group_inspection(cx);
        let version = self.workspace.board_version;
        self.workspace.dispatch(Action::SetDirectoryExpanded(
            folder.scope,
            folder.key.to_string(),
            !folder.expanded,
        ));
        if let Some((remove, add)) =
            self.sidebar_board_cache
                .splice_directory(&self.workspace, ix, folder, version)
        {
            self.sidebar_list_state.splice(ix + 1..ix + 1 + remove, add);
        }
        cx.notify();
        if !folder.expanded {
            self.refresh_directory_viewport(window, cx);
        }
    }

    pub(super) fn toggle_nested_view(
        &mut self,
        id: WorktreeId,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .workspace
            .directory_ready_in(group, DirectoryScope::Parent(id))
        {
            if self.workspace.toggle_nested_outline(id) {
                self.refresh_directory_viewport(window, cx);
            }
            cx.notify();
        } else {
            self.dispatch(Action::ToggleNested(id), cx);
        }
    }

    fn refresh_directory_viewport(&self, window: &mut Window, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        window.on_next_frame(move |_, cx| {
            let _ = weak.update(cx, |view, _| {
                let ids = view.visible_sidebar_repositories();
                view.workspace.check_visible_directories(&ids);
            });
        });
    }

    pub(super) fn directory_header(
        &self,
        ix: usize,
        folder: &FolderRow,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let parts = folder.parts(&self.workspace);
        let parent = if folder.line.needs_parent() {
            self.workspace.directory_view(folder.scope).and_then(|v| {
                let head = v
                    .index(&folder.key)?
                    .checked_sub(usize::from(folder.segments) - 1)?;
                Some(v.nodes[v.nodes[head].parent?].name.clone())
            })
        } else {
            None
        };
        let title = if parts.is_empty() {
            folder.name.to_string()
        } else {
            parts
                .iter()
                .map(|n| n.name.as_ref())
                .collect::<Vec<_>>()
                .join(" / ")
        };
        let ink = if folder.active {
            theme().brand_text
        } else {
            theme().text
        };
        let label = if parts.is_empty() {
            elide(title.clone())
                .text_ellipsis_middle()
                .text_size(rems(0.77))
                .text_color(rgb(ink))
        } else {
            let mut path = div()
                .flex()
                .min_w_0()
                .items_center()
                .overflow_hidden()
                .gap(px(3.))
                .text_size(rems(0.77));
            for (pos, part) in parts.iter().enumerate() {
                if pos > 0 {
                    path = path.child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme().subtle))
                            .child("/"),
                    );
                }
                let last = pos + 1 == parts.len();
                let piece = elide(part.name.as_ref().to_owned())
                    .text_ellipsis_middle()
                    .text_color(rgb(if last { ink } else { theme().muted }));
                if last || folder.filtering {
                    path = path.child(piece);
                    continue;
                }
                let scope = folder.scope;
                let key = part.key.clone();
                let action = tr_format!(SidebarFoldAt, folder = part.name.as_ref());
                path = path.child(
                    piece
                        .id(("fold-part", pos))
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(action.clone())
                        .tooltip(tooltip(action))
                        .cursor_pointer()
                        .hover(|s| s.underline().text_color(rgb(theme().brand_text)))
                        .focus_visible(|s| s.underline().text_color(rgb(theme().brand_text)))
                        .on_click(window.listener_for(entity, move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.dismiss_group_inspection(cx);
                            view.workspace.dispatch(Action::SetDirectoryExpanded(
                                scope,
                                key.to_string(),
                                false,
                            ));
                            cx.notify();
                        })),
                );
            }
            path
        };
        let label = if let Some(parent) = parent {
            div()
                .flex()
                .min_w_0()
                .gap(px(3.))
                .text_size(rems(0.77))
                .child(
                    elide(format!("{parent} /"))
                        .max_w(gpui::relative(0.38))
                        .text_color(rgb(theme().subtle)),
                )
                .child(label)
        } else {
            label
        };
        let summary = folder.summary();
        let t = theme();
        let compact = stacked_repo_rows(
            self.sidebar_width_for(window.viewport_size().width),
            window.rem_size(),
        );
        let mut row = div()
            .id(gpui::SharedString::from(format!(
                "directory-{:?}-{:?}-{}",
                folder.group, folder.scope, folder.key
            )))
            .role(Role::TreeItem)
            .aria_level(folder.line.depth() + 1)
            .aria_label(format!("{title} · {summary}"))
            .aria_expanded(folder.expanded)
            .tooltip(tooltip(format!("{title}\n{summary}")))
            .w_full()
            .min_w_0()
            .h(rems(1.625))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(5.))
            .when(folder.active && !folder.expanded, |r| r.bg(rgb(t.brand_bg)))
            .child(div().flex_shrink_0().w(px(18.)).child(icon(
                if folder.expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                t.subtle,
            )))
            .child(icon(
                Icon::Folder,
                if folder.active { t.brand } else { t.muted },
            ))
            .child(label)
            .when(!folder.expanded || folder.filtering, |r| {
                r.child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.7))
                        .text_color(rgb(t.subtle))
                        .child(folder.count.to_string()),
                )
            });
        if !folder.expanded {
            if folder.active {
                row = row.child(self.active_directory_mark(entity, window));
            }
            let badge = |label: String, fg: u32, bg: u32| {
                div()
                    .flex_shrink_0()
                    .px(px(4.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .text_size(rems(0.65))
                    .text_color(rgb(fg))
                    .bg(rgb(bg))
                    .child(label)
            };
            row = row.child(div().flex_1().min_w_0());
            if folder.sync > 0 {
                row = row.child(badge(
                    if compact {
                        format!("⇅{}", folder.sync)
                    } else {
                        tr_format!(SidebarDirectorySync, count = folder.sync)
                    },
                    t.brand_text,
                    t.brand_bg,
                ));
            }
            if folder.dirty > 0 {
                row = row.child(badge(
                    if compact {
                        format!("Δ{}", folder.dirty)
                    } else {
                        tr_format!(SidebarDirectoryDirty, count = folder.dirty)
                    },
                    t.warning,
                    t.warn_bg,
                ));
            }
        }
        row.when(!folder.filtering, |r| {
            let folder = folder.clone();
            r.tab_index(0)
                .cursor_pointer()
                .hover(|s| s.bg(rgb(t.hover)))
                .focus_visible(|s| s.bg(rgb(t.hover)))
                .on_click(window.listener_for(entity, move |view, _, w, cx| {
                    view.toggle_directory(ix, &folder, w, cx)
                }))
        })
        .into_any_element()
    }

    pub(super) fn active_directory_mark(
        &self,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> impl IntoElement {
        div()
            .id("active-directory")
            .role(Role::Button)
            .aria_label(tr!(SIDEBAR_LOCATE_CURRENT))
            .tooltip(tooltip(tr!(SIDEBAR_LOCATE_CURRENT).into()))
            .size(px(18.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .tab_index(0)
            .rounded(px(4.))
            .hover(|s| s.bg(rgb(theme().brand_border)))
            .child(
                div()
                    .size(px(8.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(theme().brand_text))
                    .bg(rgb(theme().brand)),
            )
            .on_click(window.listener_for(entity, move |view, _, w, cx| {
                cx.stop_propagation();
                view.reveal_sidebar_path(None, w, cx);
            }))
    }

    /// Keep disclosure outside the row's select and drag targets.
    pub(super) fn tree_row(
        &self,
        ix: usize,
        line: TreeLine,
        content: AnyElement,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let rows = &self.sidebar_board_cache.rows;
        let width = self.sidebar_width_for(window.viewport_size().width);
        let narrow = stacked_repo_rows(width, window.rem_size());
        let (folder, branch, selected) = match &rows[ix] {
            SidebarRow::Repo {
                id,
                group,
                nested_parent,
                selected,
                ..
            } => (
                false,
                self.sidebar_board_cache
                    .branches
                    .get(&(*group, *nested_parent, *id)),
                *selected,
            ),
            _ => (true, None, false),
        };
        let t = theme();
        let active = selected
            || branch.is_some_and(|f| f.active)
            || matches!(&rows[ix],SidebarRow::FolderHeader(f) if f.active);
        let native_arrow = branch.is_none()
            && matches!(&rows[ix],SidebarRow::Repo{nested_total,..} if *nested_total>0);
        let mut row = line.wrap(
            width,
            window,
            active,
            !folder && branch.is_none() && !native_arrow,
        );
        if !folder && !native_arrow {
            let mut slot = div().w(px(21.)).flex_shrink_0();
            if let Some(b) = branch {
                let summary = b.summary();
                let btn = div()
                    .id(("directory-toggle", ix))
                    .role(Role::Button)
                    .aria_label(format!("{} · {summary}", b.name))
                    .aria_expanded(b.expanded)
                    .tooltip(tooltip(summary))
                    .size(px(20.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if b.expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        if b.active { t.brand_text } else { t.muted },
                    ))
                    .when(!b.filtering, |s| {
                        let f = b.clone();
                        s.cursor_pointer()
                            .tab_index(0)
                            .hover(|r| r.bg(rgb(t.hover)))
                            .focus_visible(|s| s.bg(rgb(t.hover)))
                            .on_click(window.listener_for(entity, move |view, _, w, cx| {
                                view.toggle_directory(ix, &f, w, cx)
                            }))
                    });
                slot = slot.child(btn);
            }
            row = row.child(slot);
        }
        row = row.child(div().min_w_0().flex_1().child(content));
        if let Some(b) = branch.filter(|b| !b.expanded) {
            if b.active {
                row = row.child(self.active_directory_mark(entity, window));
            }
            let f = b.clone();
            let count = if narrow {
                b.count.to_string()
            } else {
                tr_format!(SidebarSubNestedTotal, nested_total = b.count)
            };
            let (fg, bg) = if b.dirty > 0 {
                (t.warning, t.warn_bg)
            } else if b.sync > 0 {
                (t.brand_text, t.brand_bg)
            } else {
                (t.muted, t.card)
            };
            row = row.child(
                div()
                    .id(("directory-subtree", ix))
                    .role(Role::Button)
                    .aria_label(b.summary())
                    .cursor_pointer()
                    .tooltip(tooltip(b.summary()))
                    .flex_shrink_0()
                    .px(px(4.))
                    .py(px(1.))
                    .mr(px(4.))
                    .rounded(px(4.))
                    .bg(rgb(bg))
                    .text_color(rgb(fg))
                    .text_size(rems(0.68))
                    .child(count)
                    .on_click(window.listener_for(entity, move |view, _, w, cx| {
                        view.toggle_directory(ix, &f, w, cx)
                    })),
            );
        }
        row.into_any_element()
    }
}

#[derive(Clone, PartialEq)]
enum PathTarget {
    Group,
    Repo(WorktreeId),
    Folder(DirectoryScope, Arc<str>),
}

impl DesktopView {
    /// Invoked by an explicit navigation action only. No disk discovery and
    /// no path lookups in the status bar's frame loop.
    fn path_context(&self, id: WorktreeId) -> Option<(Option<GroupId>, WorktreeId)> {
        self.workspace
            .groups
            .iter()
            .filter_map(|g| {
                let member = if g.members.contains(&id) {
                    self.workspace.projected_parent(g.id, id).unwrap_or(id)
                } else {
                    *g.members.iter().find(|p| {
                        self.workspace
                            .nested
                            .get(p)
                            .is_some_and(|n| n.children.contains(&id))
                    })?
                };
                Some((g.id, member, g.expanded))
            })
            .max_by_key(|(g, _, expanded)| (Some(*g) == self.preferred_group, *expanded))
            .map(|(g, p, _)| (g, p))
    }

    pub(in crate::ui) fn repository_path_items(
        &self,
        id: WorktreeId,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use super::super::overlay::{menu_item, menu_rule};
        let mut items = vec![menu_item(
            "reveal-current",
            tr!(SIDEBAR_LOCATE_CURRENT),
            None,
            cx,
            move |view, _, w, cx| {
                view.close_overlay(w, cx);
                if view.workspace.selected == Some(id) {
                    view.reveal_sidebar_path(None, w, cx);
                }
            },
        )];
        let Some((group, root)) = self.path_context(id) else {
            return items;
        };
        let mut chain = Vec::new();
        if let Some(g) = self.workspace.groups.iter().find(|g| g.id == group) {
            chain.push((PathTarget::Group, g.name.to_string()));
        }
        for (scope, repo) in [
            (DirectoryScope::Group(group), root),
            (DirectoryScope::Parent(root), id),
        ] {
            if matches!(scope, DirectoryScope::Parent(_)) && id == root {
                break;
            }
            if self.workspace.directory_ready_in(group, scope)
                && let Some(v) = self.workspace.directory_view(scope)
            {
                let start = chain.len();
                for i in v.ancestors(repo) {
                    let n = &v.nodes[i];
                    let step = n
                        .repo
                        .map(PathTarget::Repo)
                        .unwrap_or_else(|| PathTarget::Folder(scope, n.key.clone()));
                    chain.push((step, n.name.to_string()));
                }
                chain[start..].reverse();
            }
            if let Some(r) = self.workspace.repo(repo) {
                chain.push((PathTarget::Repo(repo), r.name.to_string()));
            }
        }
        items.push(menu_rule());
        for (level, (step, name)) in chain.into_iter().enumerate() {
            let title = if level == 0 {
                name
            } else {
                format!("{}   {name}", tr_format!(SidebarTreeDepth, depth = level))
            };
            items.push(menu_item(
                ("ancestor", level),
                title,
                None,
                cx,
                move |view, _, w, cx| {
                    view.close_overlay(w, cx);
                    if view.workspace.selected == Some(id) {
                        view.reveal_sidebar_path(Some(step.clone()), w, cx);
                    }
                },
            ));
        }
        items
    }

    fn reveal_sidebar_path(
        &mut self,
        target: Option<PathTarget>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.workspace.selected else {
            return;
        };
        let Some((g, root)) = self.path_context(id) else {
            return;
        };
        if !self.board_visible() {
            self.toggle_library(cx);
        }
        self.dismiss_group_inspection(cx);
        self.repo_filter_mode = RepoFilterMode::All;
        self.repo_filter.update(cx, |field, cx| field.clear(w, cx));
        self.preferred_group = Some(g);
        if self
            .workspace
            .groups
            .iter()
            .any(|group| group.id == g && !group.expanded)
        {
            self.workspace.dispatch(Action::ToggleGroup(g));
        }
        self.workspace
            .reveal_directory_path(DirectoryScope::Group(g), root);
        if id != root {
            self.workspace
                .reveal_directory_path(DirectoryScope::Parent(root), id);
            if self
                .workspace
                .nested
                .get(&root)
                .is_some_and(|n| !n.expanded)
            {
                self.toggle_nested_view(root, g, w, cx);
            }
        }
        self.sync_sidebar_board_cache(cx);
        let target = target.unwrap_or(PathTarget::Repo(id));
        let row = self
            .sidebar_board_cache
            .rows
            .iter()
            .position(|row| match (row, &target) {
                (SidebarRow::GroupHeader { group_id, .. }, PathTarget::Group) => *group_id == g,
                (SidebarRow::Repo { group, id, .. }, PathTarget::Repo(r)) => *group == g && id == r,
                (SidebarRow::FolderHeader(f), PathTarget::Folder(scope, key)) => {
                    f.group == g
                        && *scope == f.scope
                        && (key == &f.key || f.parts(&self.workspace).iter().any(|p| &p.key == key))
                }
                _ => false,
            });
        if let Some(ix) = row {
            let list = &self.sidebar_list_state;
            if target == PathTarget::Repo(id) {
                // A newly expanded row has no size yet. Keep the existing
                // leading context whenever the item is close to the anchor.
                let top = list.logical_scroll_top();
                if list.bounds_for_item(ix).is_some() {
                    list.scroll_to_reveal_item(ix);
                } else {
                    let height = f32::from(list.viewport_bounds().size.height);
                    let max_row = 72. * self.ui_scale as f32 / 100.;
                    let lead = ((height / max_row) as usize).saturating_sub(2);
                    if ix < top.item_ix || ix - top.item_ix > lead {
                        list.scroll_to(gpui::ListOffset {
                            item_ix: ix.saturating_sub(lead.min(4)),
                            offset_in_item: px(0.),
                        });
                    }
                }
            } else {
                list.scroll_to(gpui::ListOffset {
                    item_ix: ix,
                    offset_in_item: px(0.),
                });
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::{git::LocalChangesCount, registry::Registry, worktree::SyncCounts};

    #[test]
    fn mixed_owners_and_leafs_share_one_row_and_filter_to_the_complete_chain() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let db = root.join("mixed.db");
        let mut registry = Registry::open(&db).unwrap();
        let parent = registry.register(&root.join("app"), None).unwrap();
        let paths = [
            "platform",
            "platform/api",
            "platform/api/modules/payments/asia/vendor",
            "platform/web",
            "platform/web/vendor",
            "tools/cli",
        ]
        .map(|p| root.join("app").join(p));
        let ids = registry.attach_nested_repos(parent, &paths).unwrap();
        let (mut ws, rx) = Workspace::new(db);
        while !ws.ready {
            ws.apply(rx.recv_blocking().unwrap());
        }
        let scope = DirectoryScope::Parent(parent);
        assert!(ws.directory_view(scope).unwrap().nodes.is_empty());
        ws.dispatch(Action::SetDirectoryMode(scope, true));
        ws.dispatch(Action::SetDirectoryMode(scope, false));
        while ws.directory_view(scope).unwrap().nodes.is_empty() {
            ws.apply(rx.recv_blocking().unwrap());
        }
        assert!(!ws.directory_mode(scope));
        ws.dispatch(Action::SetDirectoryMode(scope, true));
        ws.selected = Some(ids[2]);
        let rows = |ws: &Workspace| {
            outline(
                ws,
                None,
                Some(parent),
                ids.iter().copied(),
                false,
                None,
                |_| true,
            )
        };
        let order = rows(&ws);
        assert!(
            matches!(&order[0],Item::Branch(id,b) if *id==ids[0]&&b.direct==2&&b.count==4&&b.active)
        );
        assert!(matches!(&order[1],Item::Branch(id,b) if *id==ids[1]&&b.count==1&&b.active));
        let shown = order
            .iter()
            .filter_map(|i| match i {
                Item::Repo(id, _) | Item::Branch(id, _) => Some(*id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(shown, ids);
        for key in ["platform/api/modules/payments", "platform"] {
            ws.dispatch(Action::SetDirectoryExpanded(scope, key.into(), false));
        }
        let folded = rows(&ws);
        assert!(matches!(&folded[0],Item::Branch(_,b) if !b.expanded&&b.active&&b.count==4));
        assert_eq!(folded.len(), 3);
        let filtered = outline(&ws, None, Some(parent), [ids[2]], true, None, |id| {
            id == ids[2]
        });
        assert_eq!(filtered.len(), 5);
        assert!(
            matches!(&filtered[0],Item::Branch(id,b) if *id==ids[0] && b.count==1 && b.expanded)
        );
        assert!(matches!(&filtered[1],Item::Branch(id,b) if *id==ids[1] && b.expanded));
        assert!(
            matches!(&filtered[2],Item::Folder(b) if b.segments==2 && b.expanded)
                && matches!(&filtered[3],Item::Folder(b) if &*b.name=="asia" && b.line.depth()==4 && b.expanded)
        );
        assert_eq!(rows(&ws).len(), 3);
        ws.dispatch(Action::SetDirectoryExpanded(scope, "platform".into(), true));
        assert!(matches!(&rows(&ws)[2],Item::Folder(b)
            if !b.expanded && b.active && b.segments==2 && &*b.key=="platform/api/modules/payments"));
        // Folding an earlier segment and opening it again preserves the
        // independent state of the last segment.
        ws.dispatch(Action::SetDirectoryExpanded(
            scope,
            "platform/api/modules".into(),
            false,
        ));
        assert!(matches!(&rows(&ws)[2],Item::Folder(b)
            if b.segments==1 && &*b.name=="modules" && !b.expanded));
        ws.dispatch(Action::SetDirectoryExpanded(
            scope,
            "platform/api/modules".into(),
            true,
        ));
        assert!(matches!(&rows(&ws)[2],Item::Folder(b) if b.segments==2 && !b.expanded));
        ws.reveal_directory_path(scope, ids[2]);
        assert_eq!(rows(&ws).len(), order.len());
        assert_eq!(ws.directory_view(scope).unwrap().collapsed.len(), 1);
    }

    #[test]
    fn direct_repo_and_subfolders_share_a_column_even_when_their_branch_is_filtered() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let db = root.join("siblings.db");
        let mut registry = Registry::open(&db).unwrap();
        let parent = registry.register(&root.join("app"), None).unwrap();
        let paths = [
            "modules/payments/regions/region-api",
            "modules/payments/regions/asia/checkout/client",
            "modules/payments/regions/asia/checkout/lib",
            "modules/payments/regions/europe/client",
        ]
        .map(|p| root.join("app").join(p));
        let ids = registry.attach_nested_repos(parent, &paths).unwrap();
        let (mut ws, rx) = Workspace::new(db);
        while !ws.ready {
            ws.apply(rx.recv_blocking().unwrap());
        }
        let scope = DirectoryScope::Parent(parent);
        ws.dispatch(Action::SetDirectoryMode(scope, true));
        while !ws.directory_ready_in(None, scope) {
            ws.apply(rx.recv_blocking().unwrap());
        }
        for filtering in [false, true] {
            let shown = |id| !filtering || id != ids[2];
            let rows = outline(
                &ws,
                None,
                Some(parent),
                ids.iter().copied().filter(|id| shown(*id)),
                filtering,
                None,
                shown,
            );
            let Item::Folder(path) = &rows[0] else {
                panic!()
            };
            assert_eq!(path.segments, 2);
            assert_eq!(
                path.parts(&ws)
                    .iter()
                    .map(|s| s.name.as_ref())
                    .collect::<Vec<_>>(),
                ["modules", "payments"]
            );
            let Item::Folder(regions) = &rows[1] else {
                panic!()
            };
            assert_eq!(
                (&*regions.name, regions.direct, regions.segments),
                ("regions", 1, 1)
            );
            let Item::Repo(id, Some(api)) = rows[2] else {
                panic!()
            };
            assert_eq!(id, ids[0]);
            let Item::Folder(asia) = &rows[3] else {
                panic!()
            };
            let Item::Folder(europe) = &rows[rows.len() - 2] else {
                panic!()
            };
            assert_eq!(api, regions.line.child(true));
            assert_eq!(asia.line, api);
            assert_eq!(europe.line, regions.line.child(false));
            assert_eq!(&*europe.name, "europe");
            assert_eq!(regions.count, if filtering { 3 } else { 4 });
        }
    }

    #[test]
    fn folded_counts_match_filtered_leaves_and_reveals_do_not_persist() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let db = root.join("folders.db");
        let mut registry = Registry::open(&db).unwrap();
        let parent = registry.register(&root.join("workspace"), None).unwrap();
        let paths = [
            "app/front/web",
            "app/back/api",
            "app/back/lib",
            "tools/client",
        ]
        .map(|p| root.join("workspace").join(p));
        let ids = registry.attach_nested_repos(parent, &paths).unwrap();
        let (mut ws, rx) = Workspace::new(db);
        while !ws.ready {
            ws.apply(rx.recv_blocking().unwrap());
        }
        let scope = DirectoryScope::Parent(parent);
        ws.dispatch(Action::SetDirectoryMode(scope, true));
        while !ws.directory_ready_in(None, scope) {
            ws.apply(rx.recv_blocking().unwrap());
        }
        ws.dispatch(Action::SetDirectoryExpanded(scope, "app".into(), false));
        // Loading the async outline can also deliver a missing-path status
        // for these synthetic checkouts. Use deterministic live rows.
        for repo in &mut ws.repos {
            *repo = RepoRow::test_stub(repo.target.clone());
            if repo.target.id == ids[1] {
                repo.counts = Some(SyncCounts::from_left_right(0, 2));
            }
            if repo.target.id == ids[2] {
                repo.local_changes = Some(LocalChangesCount {
                    files: 3,
                    has_conflicts: false,
                });
            }
        }
        let rows = |filtered: bool, inspected| {
            outline(
                &ws,
                None,
                Some(parent),
                ids.iter().copied().filter(|id| !filtered || *id == ids[1]),
                filtered,
                inspected,
                |id| !filtered || id == ids[1],
            )
        };
        let initial = rows(false, None);
        let Item::Folder(app) = &initial[0] else {
            panic!()
        };
        assert_eq!(
            (app.count, app.sync, app.dirty, app.expanded),
            (3, 1, 1, false)
        );
        assert_eq!(initial.len(), 3);
        let search = rows(true, None);
        assert!(
            matches!(&search[0],Item::Folder(f) if f.count==1 && f.expanded && f.sync==1 && f.dirty==0)
        );
        assert!(matches!(&search[1],Item::Folder(f) if f.line.depth()==2&&f.expanded));
        assert!(matches!(&search[2],Item::Repo(id,_) if *id==ids[1]));
        assert!(matches!(&rows(false,Some(ids[2]))[0],Item::Folder(f) if f.expanded));
        assert!(matches!(&rows(false,None)[0],Item::Folder(f) if !f.expanded));
        assert_eq!(ws.nested[&parent].children, ids);
    }
}
