//! Compose virtual rows from the registry's precomputed directory index.
//! Folder rows never participate in repository actions or change worktree identity.
use super::*;
use githalo::workspace::{DirectoryScope, Workspace};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FolderRow {
    pub scope: DirectoryScope,
    pub group: Option<GroupId>,
    pub key: Arc<str>,
    pub name: Arc<str>,
    pub depth: u8,
    pub expanded: bool,
    pub filtering: bool,
    pub active: bool,
    pub count: usize,
    pub sync: usize,
    pub dirty: usize,
}

#[derive(Default)]
struct Bucket {
    items: Vec<WorktreeId>,
    count: usize,
    sync: usize,
    dirty: usize,
    active: bool,
    inspected: bool,
}

pub(super) enum Item {
    Folder(FolderRow),
    Repo(WorktreeId),
}

pub(super) fn scope_for(group: Option<GroupId>, parent: Option<WorktreeId>) -> DirectoryScope {
    parent.map_or(DirectoryScope::Group(group), DirectoryScope::Parent)
}

pub(super) fn depth(
    ws: &Workspace,
    group: Option<GroupId>,
    parent: Option<WorktreeId>,
    id: WorktreeId,
) -> u8 {
    let scope = scope_for(group, parent);
    let Some(view) = ws
        .directory_view(scope)
        .filter(|_| ws.directory_mode_in(group, scope))
    else {
        return 0;
    };
    view.folder(id)
        .map_or(0, |i| 1 + u8::from(view.nodes[i].parent.is_some()))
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

/// Every repository contributes to at most two headings. Preserve the manual
/// order of peers and the active change-priority order inside each bucket.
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
        .filter(|v| ws.directory_mode_in(group, scope) && !v.nodes.is_empty())
    else {
        return ids.map(Item::Repo).collect();
    };
    let mut rows = Vec::with_capacity(ids.size_hint().0 + view.nodes.len());
    let mut buckets: Vec<_> = (0..view.nodes.len()).map(|_| Bucket::default()).collect();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        let Some(folder) = view.folder(id) else {
            rows.push(Item::Repo(id));
            continue;
        };
        buckets[folder].items.push(id);
        let children = parent
            .is_none()
            .then(|| ws.nested.get(&id))
            .flatten()
            .into_iter()
            .flat_map(|n| n.children.iter().copied());
        for target in std::iter::once(id).chain(children) {
            if filtering && !matches(target) {
                continue;
            }
            let Some(repo) = ws.repo(target) else {
                continue;
            };
            for idx in [Some(folder), view.nodes[folder].parent]
                .into_iter()
                .flatten()
            {
                if parent.is_none() && !seen.insert((idx, target)) {
                    continue;
                }
                let b = &mut buckets[idx];
                b.count += 1;
                b.sync += usize::from(repo_is_live_diverged(repo));
                b.dirty += usize::from(repo_is_dirty(repo));
                b.active |= ws.selected == Some(target);
                b.inspected |= inspect == Some(target);
            }
        }
    }
    let mut top_open = true;
    for (index, (node, bucket)) in view.nodes.iter().zip(buckets).enumerate() {
        if node.parent.is_some() && !top_open {
            continue;
        }
        let expanded =
            filtering || bucket.inspected || ws.directory_open(scope, index, bucket.active);
        if node.parent.is_none() {
            top_open = expanded;
        }
        if bucket.count == 0 {
            continue;
        }
        rows.push(Item::Folder(FolderRow {
            scope,
            group,
            key: node.key.clone(),
            name: node.name.clone(),
            depth: u8::from(node.parent.is_some()),
            expanded,
            filtering,
            active: bucket.active,
            count: bucket.count,
            sync: bucket.sync,
            dirty: bucket.dirty,
        }));
        if expanded {
            rows.extend(bucket.items.into_iter().map(Item::Repo));
        }
    }
    rows
}

impl DesktopView {
    pub(super) fn directory_header(
        &self,
        folder: &FolderRow,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let FolderRow {
            scope,
            group,
            depth,
            expanded,
            filtering,
            active,
            count,
            sync,
            dirty,
            ..
        } = *folder;
        let nested = matches!(scope, DirectoryScope::Parent(_));
        let metrics = self.repo_tree_metrics(window);
        let offset = match scope {
            DirectoryScope::Parent(parent) => {
                metrics.nested_guide_x
                    + SIDEBAR_NESTED_GUIDE_GAP
                    + f32::from(
                        super::directories::depth(&self.workspace, group, None, parent).min(1),
                    ) * SIDEBAR_FOLDER_INDENT
            }
            _ => SIDEBAR_FOLDER_INDENT,
        };
        let token = match scope {
            DirectoryScope::Group(g) => format!("g{}", group_order_key(g)),
            DirectoryScope::Parent(id) => format!("g{}-p{}", group_order_key(group), id.get()),
        };
        let key = folder.key.clone();
        let title = folder.name.to_string();
        let summary = tr_format!(SidebarDirectorySummary, count, sync, dirty);
        let t = theme();
        let badge = |label: String, fg: u32, bg: u32| {
            div()
                .flex_shrink_0()
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .text_size(px(10.5))
                .text_color(rgb(fg))
                .bg(rgb(bg))
                .child(label)
        };
        div()
            .id((
                gpui::ElementId::from(gpui::SharedString::from(token)),
                key.to_string(),
            ))
            .role(Role::Button)
            .aria_label(format!("{title} · {summary}"))
            .aria_expanded(expanded)
            .tooltip(tooltip(format!("{title}\n{summary}")))
            .w_full()
            .min_w_0()
            .h(rems(1.625))
            .pl(px(offset
                + f32::from(depth)
                    * if nested { 10. } else { SIDEBAR_FOLDER_INDENT }))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded(px(5.))
            .when(active && !expanded, |r| r.bg(rgb(t.brand_bg)))
            .when(!filtering, |row| {
                row.tab_index(0)
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(t.hover)))
                    .focus_visible(|s| s.bg(rgb(t.hover)))
                    .on_click(window.listener_for(entity, move |view, _, _, cx| {
                        view.dismiss_group_inspection(cx);
                        view.dispatch(
                            Action::SetDirectoryExpanded(scope, key.to_string(), !expanded),
                            cx,
                        );
                    }))
            })
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                t.subtle,
            ))
            .child(icon(Icon::Folder, if active { t.brand } else { t.muted }))
            .child(
                elide(title)
                    .text_ellipsis_middle()
                    .text_size(rems(0.75))
                    .text_color(rgb(t.text)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(t.subtle))
                    .child(count.to_string()),
            )
            .when(active && !expanded, |row| {
                row.child(
                    div()
                        .id("active-folder-mark")
                        .tooltip(tooltip(tr!(FOLDER_CURRENT).into()))
                        .child(icon(Icon::Check, t.brand)),
                )
            })
            .child(div().flex_1().min_w_0())
            .when(sync > 0, |row| {
                row.child(badge(
                    tr_format!(SidebarDirectorySync, count = sync),
                    t.brand_text,
                    t.brand_bg,
                ))
            })
            .when(dirty > 0, |row| {
                row.child(badge(
                    tr_format!(SidebarDirectoryDirty, count = dirty),
                    t.warning,
                    t.warn_bg,
                ))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::{git::LocalChangesCount, registry::Registry, worktree::SyncCounts};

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
        ws.dispatch(Action::SetDirectoryExpanded(scope, "app".into(), false));
        for repo in &mut ws.repos {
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
        assert!(matches!(&search[1],Item::Folder(f) if f.depth==1&&f.expanded));
        assert!(matches!(&search[2],Item::Repo(id) if *id==ids[1]));
        assert!(matches!(&rows(false,Some(ids[2]))[0],Item::Folder(f) if f.expanded));
        assert!(matches!(&rows(false,None)[0],Item::Folder(f) if !f.expanded));
        assert_eq!(ws.nested[&parent].children, ids);
    }
}
