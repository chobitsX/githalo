use githalo::branch_ops::tag_locations::RemoteOnly;
use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use githalo::branch_ops::{BranchSnapshot, LocalBranch, RemoteBranch, RemoteOperation, TagBranch};
use githalo::i18n::BranchClickMode;
use githalo::workspace::{Action, DailyAction, RepoOpAction};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, ClipboardItem, Context, CursorStyle, Div, Entity, FocusHandle, Focusable,
    FontWeight, MouseButton, Pixels, Role, ScrollStrategy, SharedString, Toggled,
    UniformListScrollHandle, Window, div, prelude::*, px, rems, rgb, uniform_list,
};

use super::components::*;
use super::daily::check_indicator;
use super::operations::review_detail;
use super::overlay::{
    Dialog, MenuKind, Overlay, branch_pair_menu_item, dialog_heading, menu_item, menu_rule,
};
use super::{
    Confirm, DeleteSelectedBranch, DesktopView, RenameSelectedBranch, TextField, text_field,
};

const BRANCHES_DEFAULT_WIDTH: f32 = 232.;
const BRANCHES_MIN_WIDTH: f32 = 186.;
const BRANCHES_MAX_WIDTH: f32 = 400.;

#[derive(Default)]
struct TreeRows {
    items: Vec<BranchTreeRow>,
    positions: std::collections::HashMap<String, usize>,
}
impl std::ops::Deref for TreeRows {
    type Target = [BranchTreeRow];
    fn deref(&self) -> &Self::Target {
        &self.items
    }
}
impl TreeRows {
    fn shows_tags(&self, range: &std::ops::Range<usize>) -> bool {
        // Tags are the last section. Its heading can be above the viewport.
        self.positions.get("section:tags").is_some_and(|&i| {
            i < range.end
                && !range.is_empty()
                && matches!(self.items[i], BranchTreeRow::Section { expanded: true, .. })
        })
    }

    fn build(
        snap: &BranchSnapshot,
        opts: &TreeBuildOptions<'_>,
        extra: Option<&RemoteOnly>,
    ) -> Self {
        let items = build_tree(snap, opts, extra);
        let positions = items
            .iter()
            .enumerate()
            .map(|(i, r)| (r.key().to_owned(), i))
            .collect();
        Self { items, positions }
    }
}

#[derive(Default)]
struct BranchesTreeCache {
    has_head: bool,
    snapshot: Option<Arc<BranchSnapshot>>,
    query: String,
    group_by_dir: bool,
    show_tags: bool,
    only_favorites: bool,
    collapsed_version: u64,
    locale: Option<githalo::i18n::Locale>,
    favorites: BTreeSet<String>,
    rows: Arc<TreeRows>,
    extra: Option<std::sync::Weak<RemoteOnly>>,
    pending: Option<Arc<()>>,
}

// Render-only rows for switching back to a recent worktree. Never reuse
// BranchSnapshot (the capability used by branch operations) until revalidated.
struct SavedBranchRows {
    target: WorktreeTarget,
    cache: BranchesTreeCache,
    collapsed: HashSet<String>,
    scroll: UniformListScrollHandle,
}

pub(super) struct BranchesPanelUi {
    recent: std::collections::VecDeque<SavedBranchRows>,
    pub(super) focus: FocusHandle,
    pub(super) search: Entity<TextField>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) collapsed: HashSet<String>,
    pub(super) collapsed_version: u64,
    tree_cache: RefCell<BranchesTreeCache>,
    pub(super) selected_key: Option<String>,
    pub(super) width: Option<Pixels>,
    pub(super) drag: Option<(Pixels, Pixels)>,
    worktree: Option<WorktreeTarget>,
}

// Budget for window chrome, sidebar controls, one group header and two rows.
// Only clamp the rendered height, so growing the window restores the user split.
fn drawer_height(viewport: Pixels, scale: f32, preferred: Pixels) -> Pixels {
    let remaining = viewport - px(336. * scale);
    preferred.min(remaining.max(px(86. * scale)))
}

impl BranchesPanelUi {
    pub(super) fn new(cx: &mut Context<DesktopView>) -> Self {
        let focus = cx.focus_handle();
        let search = cx.new(|cx| TextField::search(msg::BRANCH_MENU_BRANCH_OR_TAG, cx));
        cx.subscribe(&search, |view, _, _: &text_field::Changed, cx| {
            view.branches_ui
                .scroll
                .scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        Self {
            focus,
            search,
            scroll: UniformListScrollHandle::new(),
            collapsed: HashSet::new(),
            collapsed_version: 0,
            tree_cache: RefCell::new(BranchesTreeCache::default()),
            recent: Default::default(),
            selected_key: None,
            width: None,
            drag: None,
            worktree: None,
        }
    }

    pub(super) fn panel_width(&self, available: Pixels) -> Pixels {
        let max = (available * 0.42).clamp(px(BRANCHES_MIN_WIDTH), px(BRANCHES_MAX_WIDTH));
        self.width
            .unwrap_or(px(BRANCHES_DEFAULT_WIDTH))
            .clamp(px(BRANCHES_MIN_WIDTH), max)
    }
}

#[derive(Clone)]
pub(super) enum BranchMenuTarget {
    Head {
        snapshot: Arc<BranchSnapshot>,
        current_label: String,
    },
    Local {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        ref_str: String,
        name: String,
        oid: String,
        upstream: Option<String>,
        ahead: usize,
        behind: usize,
        upstream_gone: bool,
        is_current: bool,
        occupied: bool,
    },
    Remote {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        ref_str: String,
        full_name: String,
        remote: String,
        short_name: String,
        oid: String,
    },
    Tag {
        target: WorktreeTarget,
        ref_str: String,
        name: String,
        oid: String,
    },
    RemoteRoot {
        target: WorktreeTarget,
        remote_name: Option<String>,
    },
}

pub(super) struct CheckoutRemoteForm {
    pub(super) snapshot: Arc<BranchSnapshot>,
    pub(super) remote_ref: OsString,
    pub(super) remote_display: String,
    pub(super) input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DeleteRemoteBranchDialog {
    pub(super) target: WorktreeTarget,
    pub(super) remote: String,
    pub(super) branch: String,
}

pub(super) struct CheckoutAndRebaseDialog {
    pub(super) target: WorktreeTarget,
    pub(super) branch_ref: OsString,
    pub(super) branch_name: String,
    pub(super) onto_ref: OsString,
    pub(super) onto_name: String,
    pub(super) autostash: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum BranchTreeRow {
    Head {
        key: String,
        branch_label: String,
        head_oid: Option<String>,
        is_detached: bool,
    },
    AllBranches {
        key: String,
    },
    Section {
        key: String,
        title: String,
        count: usize,
        expanded: bool,
        is_remote_section: bool,
    },
    Folder {
        key: String,
        label: String,
        depth: usize,
        count: usize,
        expanded: bool,
        remote_name: Option<String>,
    },
    LocalBranch {
        key: String,
        depth: usize,
        label: String,
        full_name: String,
        reference: OsString,
        ref_str: String,
        oid: String,
        upstream: Option<String>,
        ahead: usize,
        behind: usize,
        upstream_gone: bool,
        is_current: bool,
        is_favorite: bool,
        occupied_path: Option<PathBuf>,
    },
    RemoteBranch {
        key: String,
        depth: usize,
        label: String,
        full_name: String,
        remote: String,
        short_name: String,
        reference: OsString,
        ref_str: String,
        oid: String,
        is_favorite: bool,
    },
    RemoteTag {
        key: String,
        name: String,
    },
    Tag {
        key: String,
        depth: usize,
        label: String,
        full_name: String,
        reference: OsString,
        ref_str: String,
        oid: String,
        is_favorite: bool,
    },
}

impl BranchTreeRow {
    fn key(&self) -> &str {
        match self {
            Self::Head { key, .. }
            | Self::AllBranches { key }
            | Self::Section { key, .. }
            | Self::Folder { key, .. }
            | Self::LocalBranch { key, .. }
            | Self::RemoteBranch { key, .. }
            | Self::RemoteTag { key, .. }
            | Self::Tag { key, .. } => key,
        }
    }
}

struct DirNode<T> {
    subdirs: BTreeMap<String, DirNode<T>>,
    leaves: Vec<(String, T)>,
    total_count: usize,
}

impl<T> Default for DirNode<T> {
    fn default() -> Self {
        Self {
            subdirs: BTreeMap::new(),
            leaves: Vec::new(),
            total_count: 0,
        }
    }
}

impl<T> DirNode<T> {
    fn insert(&mut self, segments: &[&str], item: T) {
        self.total_count += 1;
        if segments.len() <= 1 {
            let leaf_name = segments.first().copied().unwrap_or_default().to_owned();
            self.leaves.push((leaf_name, item));
        } else {
            let dir = segments[0].to_owned();
            self.subdirs
                .entry(dir)
                .or_default()
                .insert(&segments[1..], item);
        }
    }

    fn total_count(&self) -> usize {
        self.total_count
    }
}

#[derive(Clone)]
struct LocalEntry {
    full_name: String,
    reference: OsString,
    ref_str: String,
    oid: String,
    upstream: Option<String>,
    ahead: usize,
    behind: usize,
    upstream_gone: bool,
    is_current: bool,
    is_favorite: bool,
    occupied_path: Option<PathBuf>,
}

#[derive(Clone)]
struct RemoteEntryItem {
    full_name: String,
    remote: String,
    short_name: String,
    reference: OsString,
    ref_str: String,
    oid: String,
    is_favorite: bool,
}

#[derive(Clone)]
struct TagEntryItem {
    full_name: String,
    reference: OsString,
    ref_str: String,
    oid: String,
    is_favorite: bool,
}

pub(super) struct TreeBuildOptions<'a> {
    pub(super) query: &'a str,
    pub(super) group_by_dir: bool,
    pub(super) show_tags: bool,
    pub(super) only_favorites: bool,
    pub(super) favorites: &'a BTreeSet<String>,
    pub(super) collapsed: &'a HashSet<String>,
}

pub(super) fn build_branch_tree_rows(
    snapshot: &BranchSnapshot,
    opts: &TreeBuildOptions<'_>,
) -> Vec<BranchTreeRow> {
    build_tree(snapshot, opts, None)
}

fn build_tree(
    snapshot: &BranchSnapshot,
    opts: &TreeBuildOptions<'_>,
    extra: Option<&RemoteOnly>,
) -> Vec<BranchTreeRow> {
    let query = opts.query.trim().to_lowercase();
    let filtering = !query.is_empty();
    let worktree_root = &snapshot.worktree().root;
    let current_ref = snapshot.branch_ref();

    let (head_label, is_detached) = match current_ref {
        Some(reference) => {
            let text = reference.to_string_lossy();
            let short = text.strip_prefix("refs/heads/").unwrap_or(&text).to_owned();
            (short, false)
        }
        None => (
            snapshot
                .head_oid()
                .map(|oid| oid.get(..7).unwrap_or(oid).to_owned())
                .unwrap_or_else(|| tr!(COMMON_NO_COMMITS).to_owned()),
            true,
        ),
    };

    let mut rows = Vec::new();
    let head_matches =
        !filtering || "head".contains(&query) || head_label.to_lowercase().contains(&query);
    if head_matches && !opts.only_favorites {
        rows.push(BranchTreeRow::Head {
            key: "head".to_owned(),
            branch_label: head_label,
            head_oid: snapshot.head_oid().map(ToOwned::to_owned),
            is_detached,
        });
    }
    let all = msg::BRANCH_MENU_ALL_SEARCH;
    let all_matches = !filtering
        || all
            .translations()
            .iter()
            .any(|label| label.contains(&query));
    if all_matches && !opts.only_favorites {
        rows.push(BranchTreeRow::AllBranches {
            key: "all".to_owned(),
        });
    }

    // Local branches
    let locals: Vec<LocalEntry> = snapshot
        .branches()
        .iter()
        .filter_map(|branch: &LocalBranch| {
            let full_name = branch.name.to_string_lossy().into_owned();
            let ref_str = branch.reference.to_string_lossy().into_owned();
            let is_current = current_ref == Some(branch.reference.as_os_str());
            let is_favorite = opts.favorites.contains(&ref_str);
            if opts.only_favorites && !is_favorite && !is_current {
                return None;
            }
            if filtering && !full_name.to_lowercase().contains(&query) {
                return None;
            }
            let occupied_path = branch
                .worktree_path
                .as_ref()
                .filter(|path| *path != worktree_root)
                .cloned();
            let upstream = branch.upstream.as_ref().map(|u| {
                let text = u.to_string_lossy();
                text.strip_prefix("refs/remotes/")
                    .or_else(|| text.strip_prefix("refs/heads/"))
                    .unwrap_or(&text)
                    .to_owned()
            });
            Some(LocalEntry {
                full_name,
                reference: branch.reference.clone(),
                ref_str,
                oid: branch.oid.clone(),
                upstream,
                ahead: branch.ahead,
                behind: branch.behind,
                upstream_gone: branch.upstream_gone,
                is_current,
                is_favorite,
                occupied_path,
            })
        })
        .collect();

    if !locals.is_empty() || !filtering {
        let key = "section:local".to_owned();
        let expanded = filtering || !opts.collapsed.contains(&key);
        rows.push(BranchTreeRow::Section {
            key: key.clone(),
            title: tr!(COMMON_LOCAL).to_owned(),
            count: locals.len(),
            expanded,
            is_remote_section: false,
        });
        if expanded {
            let mut root = DirNode::default();
            for item in locals {
                if opts.group_by_dir {
                    let path = item.full_name.clone();
                    let segments: Vec<&str> = path.splitn(48, '/').collect();
                    root.insert(&segments, item);
                } else {
                    root.leaves.push((item.full_name.clone(), item));
                }
            }
            flatten_local_dir(&root, "dir:local", 1, filtering, opts.collapsed, &mut rows);
        }
    }

    // Remote branches
    let remotes: Vec<RemoteEntryItem> = snapshot
        .remote_branches()
        .iter()
        .filter_map(|branch: &RemoteBranch| {
            let ref_str = branch.reference.to_string_lossy().into_owned();
            let is_favorite = opts.favorites.contains(&ref_str);
            if opts.only_favorites && !is_favorite {
                return None;
            }
            if filtering && !branch.name.to_lowercase().contains(&query) {
                return None;
            }
            Some(RemoteEntryItem {
                full_name: branch.name.clone(),
                remote: branch.remote.clone(),
                short_name: branch.short_name.clone(),
                reference: branch.reference.clone(),
                ref_str,
                oid: branch.oid.clone(),
                is_favorite,
            })
        })
        .collect();

    if !remotes.is_empty() || (!filtering && !snapshot.remote_branches().is_empty()) {
        let key = "section:remote".to_owned();
        let expanded = filtering || !opts.collapsed.contains(&key);
        rows.push(BranchTreeRow::Section {
            key,
            title: tr!(BRANCH_MENU_REMOTE).to_owned(),
            count: remotes.len(),
            expanded,
            is_remote_section: true,
        });
        if expanded {
            let mut by_remote: BTreeMap<String, Vec<RemoteEntryItem>> = BTreeMap::new();
            for item in remotes {
                by_remote.entry(item.remote.clone()).or_default().push(item);
            }
            for (remote_name, items) in by_remote {
                let remote_key = format!("dir:remote:{remote_name}");
                let remote_expanded = filtering || !opts.collapsed.contains(&remote_key);
                rows.push(BranchTreeRow::Folder {
                    key: remote_key.clone(),
                    label: remote_name.clone(),
                    depth: 1,
                    count: items.len(),
                    expanded: remote_expanded,
                    remote_name: Some(remote_name.clone()),
                });
                if remote_expanded {
                    let mut root = DirNode::default();
                    for item in items {
                        if opts.group_by_dir {
                            let path = item.short_name.clone();
                            let segments: Vec<&str> = path.splitn(48, '/').collect();
                            root.insert(&segments, item);
                        } else {
                            root.leaves.push((item.short_name.clone(), item));
                        }
                    }
                    flatten_remote_dir(&root, &remote_key, 2, filtering, opts.collapsed, &mut rows);
                }
            }
        }
    }

    // Tags (when Show Tags is enabled, or when searching and tags match)
    let tags: Vec<TagEntryItem> = if opts.show_tags || filtering {
        snapshot
            .tags()
            .iter()
            .filter_map(|tag: &TagBranch| {
                let ref_str = tag.reference.to_string_lossy().into_owned();
                let is_favorite = opts.favorites.contains(&ref_str);
                if opts.only_favorites && !is_favorite {
                    return None;
                }
                if filtering && !tag.name.to_lowercase().contains(&query) {
                    return None;
                }
                Some(TagEntryItem {
                    full_name: tag.name.clone(),
                    reference: tag.reference.clone(),
                    ref_str,
                    oid: tag.oid.clone(),
                    is_favorite,
                })
            })
            .collect()
    } else {
        Vec::new()
    };

    let remote_names = extra
        .filter(|_| (opts.show_tags || filtering) && !opts.only_favorites)
        .map(|e| e.names.as_slice())
        .unwrap_or_default();
    let remote_tags = remote_names
        .iter()
        .filter(|name| !filtering || name.to_lowercase().contains(&query))
        .collect::<Vec<_>>();
    if (opts.show_tags && (!snapshot.tags().is_empty() || !snapshot.tag_remotes().is_empty()))
        || !tags.is_empty()
        || !remote_tags.is_empty()
    {
        let key = "section:tags".to_owned();
        let expanded = filtering || !opts.collapsed.contains(&key);
        rows.push(BranchTreeRow::Section {
            key,
            title: tr!(BRANCH_MENU_TAGS).to_owned(),
            count: tags.len() + remote_tags.len(),
            expanded,
            is_remote_section: false,
        });
        if expanded {
            let mut root = DirNode::default();
            for item in tags {
                if opts.group_by_dir {
                    let path = item.full_name.clone();
                    let segments: Vec<&str> = path.splitn(48, '/').collect();
                    root.insert(&segments, item);
                } else {
                    root.leaves.push((item.full_name.clone(), item));
                }
            }
            flatten_tag_dir(&root, "dir:tags", 1, filtering, opts.collapsed, &mut rows);
            // Append new names after the local rows so refresh cannot shift local tags.
            rows.extend(
                remote_tags
                    .into_iter()
                    .map(|name| BranchTreeRow::RemoteTag {
                        key: format!("remote-tag:{name}"),
                        name: name.clone(),
                    }),
            );
        }
    }

    rows
}

fn flatten_local_dir(
    node: &DirNode<LocalEntry>,
    prefix: &str,
    depth: usize,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<BranchTreeRow>,
) {
    // Priority order matching Rebased:
    // 1. Current branch & favorite leaves
    // 2. Subdirectories (alphabetical)
    // 3. Regular leaves (alphabetical)
    let mut priority = Vec::new();
    let mut regular = Vec::new();
    for (label, item) in &node.leaves {
        if item.is_current || item.is_favorite {
            priority.push((label, item));
        } else {
            regular.push((label, item));
        }
    }
    priority.sort_by_cached_key(|a| (!a.1.is_current, a.0.to_lowercase()));
    regular.sort_by_cached_key(|a| a.0.to_lowercase());

    for (label, item) in priority {
        out.push(BranchTreeRow::LocalBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            upstream: item.upstream.clone(),
            ahead: item.ahead,
            behind: item.behind,
            upstream_gone: item.upstream_gone,
            is_current: item.is_current,
            is_favorite: item.is_favorite,
            occupied_path: item.occupied_path.clone(),
        });
    }
    for (dir_name, child) in &node.subdirs {
        let key = format!("{prefix}/{dir_name}");
        let expanded = filtering || !collapsed.contains(&key);
        out.push(BranchTreeRow::Folder {
            key: key.clone(),
            label: dir_name.clone(),
            depth,
            count: child.total_count(),
            expanded,
            remote_name: None,
        });
        if expanded {
            flatten_local_dir(child, &key, depth + 1, filtering, collapsed, out);
        }
    }
    for (label, item) in regular {
        out.push(BranchTreeRow::LocalBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            upstream: item.upstream.clone(),
            ahead: item.ahead,
            behind: item.behind,
            upstream_gone: item.upstream_gone,
            is_current: item.is_current,
            is_favorite: item.is_favorite,
            occupied_path: item.occupied_path.clone(),
        });
    }
}

fn flatten_remote_dir(
    node: &DirNode<RemoteEntryItem>,
    prefix: &str,
    depth: usize,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<BranchTreeRow>,
) {
    let mut favorites = Vec::new();
    let mut regular = Vec::new();
    for (label, item) in &node.leaves {
        if item.is_favorite {
            favorites.push((label, item));
        } else {
            regular.push((label, item));
        }
    }
    favorites.sort_by_cached_key(|a| a.0.to_lowercase());
    regular.sort_by_cached_key(|a| a.0.to_lowercase());

    for (label, item) in favorites {
        out.push(BranchTreeRow::RemoteBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            remote: item.remote.clone(),
            short_name: item.short_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
    for (dir_name, child) in &node.subdirs {
        let key = format!("{prefix}/{dir_name}");
        let expanded = filtering || !collapsed.contains(&key);
        out.push(BranchTreeRow::Folder {
            key: key.clone(),
            label: dir_name.clone(),
            depth,
            count: child.total_count(),
            expanded,
            remote_name: None,
        });
        if expanded {
            flatten_remote_dir(child, &key, depth + 1, filtering, collapsed, out);
        }
    }
    for (label, item) in regular {
        out.push(BranchTreeRow::RemoteBranch {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            remote: item.remote.clone(),
            short_name: item.short_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
}

fn flatten_tag_dir(
    node: &DirNode<TagEntryItem>,
    prefix: &str,
    depth: usize,
    filtering: bool,
    collapsed: &HashSet<String>,
    out: &mut Vec<BranchTreeRow>,
) {
    let mut favorites = Vec::new();
    let mut regular = Vec::new();
    for (label, item) in &node.leaves {
        if item.is_favorite {
            favorites.push((label, item));
        } else {
            regular.push((label, item));
        }
    }
    favorites.sort_by_cached_key(|a| a.0.to_lowercase());
    regular.sort_by_cached_key(|a| a.0.to_lowercase());

    for (label, item) in favorites {
        out.push(BranchTreeRow::Tag {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
    for (dir_name, child) in &node.subdirs {
        let key = format!("{prefix}/{dir_name}");
        let expanded = filtering || !collapsed.contains(&key);
        out.push(BranchTreeRow::Folder {
            key: key.clone(),
            label: dir_name.clone(),
            depth,
            count: child.total_count(),
            expanded,
            remote_name: None,
        });
        if expanded {
            flatten_tag_dir(child, &key, depth + 1, filtering, collapsed, out);
        }
    }
    for (label, item) in regular {
        out.push(BranchTreeRow::Tag {
            key: format!("ref:{}", item.ref_str),
            depth,
            label: label.clone(),
            full_name: item.full_name.clone(),
            reference: item.reference.clone(),
            ref_str: item.ref_str.clone(),
            oid: item.oid.clone(),
            is_favorite: item.is_favorite,
        });
    }
}

pub(super) fn short_branch_display(reference: &str) -> &str {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .or_else(|| reference.strip_prefix("refs/tags/"))
        .unwrap_or(reference)
}

impl DesktopView {
    pub(super) fn sync_branches_panel(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let worktree = self.active_worktree().cloned();
        self.sync_tag_locations(cx);
        if self.branches_ui.worktree != worktree {
            self.favorite_branches = self
                .workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .and_then(|r| {
                    self.repo_favorites
                        .get(&(r.target.id.get(), r.target.path_revision))
                })
                .unwrap_or(&self.default_favorites)
                .clone();
            let ui = &mut self.branches_ui;
            let mut cache = ui.tree_cache.take();
            if let Some(old) = cache.snapshot.take()
                && old.tags().len() > 512
            {
                cx.background_executor()
                    .spawn(async move { drop(old) })
                    .detach();
            }
            cache.pending = None;
            if let Some(target) = ui.worktree.take()
                && cache.query.is_empty()
                && !cache.rows.is_empty()
                && cache.rows.len() <= 512
                && ui.collapsed.len() <= 512
                && cache.favorites.len() <= 512
            {
                ui.recent.push_front(SavedBranchRows {
                    target,
                    cache,
                    collapsed: std::mem::take(&mut ui.collapsed),
                    scroll: std::mem::take(&mut ui.scroll),
                });
                ui.recent.truncate(8);
            } else if cache.rows.len() > 512 {
                cx.background_executor()
                    .spawn(async move { drop(cache) })
                    .detach();
            }
            ui.worktree = worktree;
            ui.selected_key = Some("head".to_owned());
            if let Some(i) = ui
                .recent
                .iter()
                .position(|item| Some(&item.target) == ui.worktree.as_ref())
                && let Some(previous) = ui.recent.remove(i)
            {
                ui.collapsed = previous.collapsed;
                ui.scroll = previous.scroll;
                ui.collapsed_version = previous.cache.collapsed_version;
                ui.tree_cache.replace(previous.cache);
            } else {
                ui.collapsed.clear();
                ui.collapsed_version = ui.collapsed_version.wrapping_add(1);
                ui.scroll = UniformListScrollHandle::new();
            }
            if let Some(window) = window {
                self.branches_ui
                    .search
                    .update(cx, |field, cx| field.clear(window, cx));
            }
        }
        // A replacement checkout can have the same path and tab id. Don't
        // project the previous checkout's rows while its new refs load.
        if self.workspace.active_repo_unavailable() {
            let cache = self.branches_ui.tree_cache.get_mut();
            cache.pending = None;
            if cache.snapshot.is_some() || !cache.rows.is_empty() {
                let old = std::mem::take(cache);
                cx.background_executor()
                    .spawn(async move { drop(old) })
                    .detach();
            }
        }
    }

    fn branch_tree_pending(&self) -> bool {
        self.tag_locations.rebuilding_remote_only()
            || self.branches_ui.tree_cache.borrow().pending.is_some()
    }

    fn cached_branch_tree_rows(
        &self,
        snapshot: Option<&Arc<BranchSnapshot>>,
        query: &str,
        cx: &mut Context<Self>,
    ) -> Arc<TreeRows> {
        let locale = Some(githalo::i18n::current_locale());
        let mut cache = self.branches_ui.tree_cache.borrow_mut();
        // A fetched tag may still be in the previous remote-only list. Hold
        // the complete, read-only tree until the new local projection is ready.
        if self.tag_locations.rebuilding_remote_only() {
            return cache.rows.clone();
        }
        let extra = self
            .tag_locations
            .extra
            .as_ref()
            .filter(|e| !e.names.is_empty());
        let same_extra = match (&cache.extra, extra) {
            (None, None) => true,
            (Some(a), Some(b)) => std::ptr::eq(a.as_ptr(), Arc::as_ptr(b)),
            _ => false,
        };
        let same_view = cache.query == query
            && cache.group_by_dir == self.branches_group_by_dir
            && cache.show_tags == self.branches_show_tags
            && cache.only_favorites == self.branches_only_favorites
            && cache.collapsed_version == self.branches_ui.collapsed_version
            && cache.locale == locale
            && cache.favorites == self.favorite_branches;
        let Some(snap) = snapshot else {
            if same_view && self.workspace.daily.branches_loading {
                return cache.rows.clone();
            }
            return Arc::default();
        };
        if same_view
            && same_extra
            && cache
                .snapshot
                .as_ref()
                .is_some_and(|cached| Arc::ptr_eq(cached, snap))
        {
            return Arc::clone(&cache.rows);
        }
        cache.pending = None;
        cache.extra = extra.map(Arc::downgrade);
        cache.has_head = snap.head_oid().is_some();
        if let Some(old) = cache.snapshot.replace(Arc::clone(snap))
            && old.tags().len() > 512
            && !Arc::ptr_eq(snap, &old)
        {
            cx.background_executor()
                .spawn(async move { drop(old) })
                .detach();
        }
        cache.query.clear();
        cache.query.push_str(query);
        cache.group_by_dir = self.branches_group_by_dir;
        cache.show_tags = self.branches_show_tags;
        cache.only_favorites = self.branches_only_favorites;
        cache.collapsed_version = self.branches_ui.collapsed_version;
        cache.locale = locale;
        cache.favorites = self.favorite_branches.clone();
        let total = snap.tags().len()
            + snap.branches().len()
            + snap.remote_branches().len()
            + extra.map_or(0, |e| e.names.len());
        let group_by_dir = cache.group_by_dir;
        let show_tags = cache.show_tags;
        let only_favorites = cache.only_favorites;
        if total <= 512 {
            if cache.rows.len() > 512 {
                let old = std::mem::take(&mut cache.rows);
                cx.background_executor()
                    .spawn(async move { drop(old) })
                    .detach();
            }
            cache.rows = Arc::new(TreeRows::build(
                snap,
                &TreeBuildOptions {
                    query,
                    group_by_dir,
                    show_tags,
                    only_favorites,
                    favorites: &cache.favorites,
                    collapsed: &self.branches_ui.collapsed,
                },
                extra.map(Arc::as_ref),
            ));
        } else {
            let token = Arc::new(());
            let live = Arc::downgrade(&token);
            cache.pending = Some(token);
            let snap = snap.clone();
            let extra = extra.cloned();
            let favorites = cache.favorites.clone();
            let collapsed = self.branches_ui.collapsed.clone();
            let query = query.to_owned();
            // Only the latest query may publish. Avoid building a large directory
            // tree on the UI thread, including while the search box is changing.
            let debounce = (!query.is_empty()).then(|| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(35))
            });
            let job = cx.background_executor().spawn(async move {
                if let Some(delay) = debounce {
                    delay.await;
                }
                if live.strong_count() == 0 {
                    return None;
                }
                let rows = TreeRows::build(
                    &snap,
                    &TreeBuildOptions {
                        query: &query,
                        group_by_dir,
                        show_tags,
                        only_favorites,
                        favorites: &favorites,
                        collapsed: &collapsed,
                    },
                    extra.as_deref(),
                );
                (live.strong_count() != 0).then(|| (live, Arc::new(rows)))
            });
            cx.spawn(async move |weak, cx| {
                if let Some((live, rows)) = job.await {
                    let _ = weak.update(cx, |view, cx| {
                        if live.strong_count() == 0 {
                            return;
                        }
                        let mut cache = view.branches_ui.tree_cache.borrow_mut();
                        cache.pending = None;
                        let old = std::mem::replace(&mut cache.rows, rows);
                        cx.background_executor()
                            .spawn(async move { drop(old) })
                            .detach();
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        cache.rows.clone()
    }

    pub(super) fn active_branch_snapshot(&self) -> Option<Arc<BranchSnapshot>> {
        self.workspace
            .daily
            .branches
            .as_ref()
            .filter(|snapshot| Some(snapshot.worktree()) == self.active_worktree())
            .cloned()
    }

    pub(super) fn toggle_branches_panel(&mut self, cx: &mut Context<Self>) {
        self.swap_branch_position(cx);
    }

    fn toggle_favorite_ref(&mut self, ref_str: &str, cx: &mut Context<Self>) {
        if !self.favorite_branches.remove(ref_str) {
            self.favorite_branches.insert(ref_str.to_owned());
        }
        if let Some(r) = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
        {
            self.repo_favorites.insert(
                (r.target.id.get(), r.target.path_revision),
                self.favorite_branches.clone(),
            );
        }
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn jump_to_commit_oid(&mut self, oid: &str, cx: &mut Context<Self>) {
        if let Some(idx) = self.workspace.commit_position(oid) {
            self.dispatch(Action::SelectCommit(oid.to_owned()), cx);
            self.log_scroll.scroll_to_item(idx, ScrollStrategy::Center);
        } else if self.workspace.branch_filter.is_some() {
            // Clear branch filter so the target commit becomes visible in the full log.
            self.dispatch(Action::SetBranchFilter(None), cx);
            self.notice =
                Some(tr!(BRANCH_MENU_CLEARED_BRANCH_FILTER_LOCATE_TARGET_COMMIT).to_owned());
            cx.notify();
        } else {
            self.notice =
                Some(tr!(BRANCH_MENU_TARGET_COMMIT_OUTSIDE_LOADED_HISTORY_CLICK_LOAD).to_owned());
            cx.notify();
        }
    }

    fn handle_branch_row_click(
        &mut self,
        row: &BranchTreeRow,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.branch_tree_pending() {
            return;
        }
        self.branches_ui.focus.focus(window, cx);
        if !matches!(
            row,
            BranchTreeRow::Section { .. } | BranchTreeRow::Folder { .. }
        ) && self.workspace.panel != githalo::workspace::Panel::Repositories
        {
            self.show_repo_view(githalo::workspace::Panel::Repositories, cx);
        }
        match row {
            BranchTreeRow::RemoteTag { key, name } => {
                self.branches_ui.selected_key = Some(key.clone());
                self.locate_remote_tag(name, cx);
            }
            BranchTreeRow::Section { key, .. } | BranchTreeRow::Folder { key, .. } => {
                self.branches_ui.selected_key = Some(key.clone());
                if !self.branches_ui.collapsed.remove(key) {
                    self.branches_ui.collapsed.insert(key.clone());
                }
                self.branches_ui.collapsed_version =
                    self.branches_ui.collapsed_version.wrapping_add(1);
                cx.notify();
            }
            BranchTreeRow::Head { key, head_oid, .. } => {
                self.branches_ui.selected_key = Some(key.clone());
                match self.branches_click_mode {
                    BranchClickMode::Filter => {
                        if self.workspace.branch_filter.as_deref() != Some("HEAD") {
                            self.dispatch(Action::SetBranchFilter(Some("HEAD".to_owned())), cx);
                        } else if let Some(oid) = head_oid {
                            self.jump_to_commit_oid(oid, cx);
                        }
                    }
                    BranchClickMode::Navigate => {
                        if let Some(oid) = head_oid {
                            self.jump_to_commit_oid(oid, cx);
                        }
                    }
                }
                cx.notify();
            }
            BranchTreeRow::AllBranches { key } => {
                self.branches_ui.selected_key = Some(key.clone());
                if self.workspace.branch_filter.is_some() {
                    self.dispatch(Action::SetBranchFilter(None), cx);
                }
                cx.notify();
            }
            BranchTreeRow::LocalBranch {
                key, ref_str, oid, ..
            }
            | BranchTreeRow::RemoteBranch {
                key, ref_str, oid, ..
            }
            | BranchTreeRow::Tag {
                key, ref_str, oid, ..
            } => {
                self.branches_ui.selected_key = Some(key.clone());
                let is_active_filter =
                    self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());
                if click_count >= 2 {
                    self.jump_to_commit_oid(oid, cx);
                    return;
                }
                match self.branches_click_mode {
                    BranchClickMode::Filter => {
                        if is_active_filter {
                            self.dispatch(Action::SetBranchFilter(None), cx);
                        } else {
                            self.dispatch(Action::SetBranchFilter(Some(ref_str.clone())), cx);
                        }
                    }
                    BranchClickMode::Navigate => {
                        self.jump_to_commit_oid(oid, cx);
                    }
                }
            }
        }
    }

    fn selected_branch_row<'a>(&self, rows: &'a TreeRows) -> Option<&'a BranchTreeRow> {
        let key = self.branches_ui.selected_key.as_deref()?;
        rows.get(*rows.positions.get(key)?)
    }

    /// Resizable Branches & Tags drawer docked at the bottom of the Repositories sidebar.
    pub(super) fn sidebar_branches_drawer(
        &self,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let snapshot = self.active_branch_snapshot();
        let query_text = self.branches_ui.search.read(cx).text().to_owned();
        let rows = self.cached_branch_tree_rows(snapshot.as_ref(), &query_text, cx);
        let snapshot = snapshot.filter(|_| !self.branch_tree_pending());

        let title = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
            .map(|r| tr_format!(NavDisclosure, name = r.name.clone()))
            .unwrap_or_else(|| tr!(BRANCH_MENU_BRANCHES_TAGS).to_owned());
        let header =
            self.branches_header_bar("drawer", &title, snapshot.as_ref(), &rows, false, cx);
        let body = self.branches_tree_body(
            "drawer-branches-list",
            snapshot.as_ref(),
            rows,
            &query_text,
            cx,
        );
        // Reserve the titlebar, filters and at least two repository rows in a short window.
        let current_h = drawer_height(
            viewport_height,
            self.ui_scale as f32 / 100.,
            self.branches_drawer_height,
        );

        div()
            .h(current_h)
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(theme().rail_bg))
            .border_t_1()
            .border_color(rgb(theme().border_strong))
            .child(
                horizontal_splitter("branches-drawer-splitter").on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                        if event.click_count >= 2 {
                            view.branches_drawer_height = px(302.);
                            view.save_preferences();
                            cx.notify();
                        } else {
                            view.branches_drawer_drag = Some((event.position.y, current_h));
                        }
                        cx.stop_propagation();
                    }),
                ),
            )
            .child(header)
            .child(body)
    }

    /// Expanded standalone Branches column on the left of Log (toggled via `⌘B`).
    pub(super) fn branches_panel(&self, panel_width: Pixels, cx: &mut Context<Self>) -> Div {
        let snapshot = self.active_branch_snapshot();
        let query_text = self.branches_ui.search.read(cx).text().to_owned();
        let rows = self.cached_branch_tree_rows(snapshot.as_ref(), &query_text, cx);
        let snapshot = snapshot.filter(|_| !self.branch_tree_pending());

        let header = self.branches_header_bar(
            "col",
            tr!(BRANCH_MENU_BRANCHES),
            snapshot.as_ref(),
            &rows,
            true,
            cx,
        );
        let tree_body = self.branches_tree_body(
            "branches-tree-list",
            snapshot.as_ref(),
            rows,
            &query_text,
            cx,
        );

        div()
            .flex()
            .h_full()
            .flex_shrink_0()
            .child(
                div()
                    .w(panel_width)
                    .h_full()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .min_h_0()
                    .bg(rgb(theme().sidebar_bg))
                    .child(header)
                    .child(tree_body),
            )
            .child(self.branches_sash(panel_width, cx))
    }

    fn branches_sash(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        div()
            .w(px(4.))
            .h_full()
            .flex_shrink_0()
            .border_l_1()
            .border_color(rgb(theme().border))
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|s| s.bg(rgb(theme().brand)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    view.branches_ui.drag = Some((event.position.x, width));
                    cx.stop_propagation();
                }),
            )
    }

    fn branches_header_bar(
        &self,
        scope: &'static str,
        title: &str,
        snapshot: Option<&Arc<BranchSnapshot>>,
        rows: &TreeRows,
        standalone: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let writable = self.daily_can_write();
        let selected = self.selected_branch_row(rows);
        let head_oid = snapshot.and_then(|s| s.head_oid().map(ToOwned::to_owned));

        // Only a fresh snapshot can supply action targets. The saved tree
        // knows whether the buttons were available, even when HEAD was filtered out.
        let checking_head = snapshot.is_none()
            && (self.workspace.daily.branches_loading || self.branch_tree_pending())
            && self.branches_ui.tree_cache.borrow().has_head;
        let create = ButtonAvailability::for_refresh(
            writable && head_oid.is_some(),
            writable && checking_head,
        );
        let create_origin = match selected {
            Some(BranchTreeRow::LocalBranch { oid, full_name, .. })
            | Some(BranchTreeRow::RemoteBranch { oid, full_name, .. })
            | Some(BranchTreeRow::Tag { oid, full_name, .. }) => {
                Some((oid.clone(), full_name.clone()))
            }
            _ => None,
        };

        let compare_target = match selected {
            Some(BranchTreeRow::LocalBranch {
                oid,
                full_name,
                is_current: false,
                ..
            })
            | Some(BranchTreeRow::RemoteBranch { oid, full_name, .. })
            | Some(BranchTreeRow::Tag { oid, full_name, .. }) => {
                Some((oid.clone(), full_name.clone()))
            }
            _ => None,
        };

        let compare = ButtonAvailability::for_refresh(
            compare_target.is_some() && head_oid.is_some(),
            compare_target.is_some() && checking_head,
        );
        let compare_target = compare_target.filter(|_| compare.enabled());

        let fav_target = match selected {
            Some(BranchTreeRow::LocalBranch {
                ref_str,
                is_favorite,
                ..
            })
            | Some(BranchTreeRow::RemoteBranch {
                ref_str,
                is_favorite,
                ..
            })
            | Some(BranchTreeRow::Tag {
                ref_str,
                is_favorite,
                ..
            }) => Some((ref_str.clone(), *is_favorite)),
            _ => None,
        };
        let selected_is_fav = fav_target.as_ref().is_some_and(|(_, fav)| *fav);

        let hdr_btn = |name: &'static str,
                       kind: Icon,
                       tip: &str,
                       availability: ButtonAvailability,
                       active: bool,
                       tint: Option<u32>| {
            let enabled = availability.enabled();
            let color = if availability == ButtonAvailability::Disabled {
                theme().disabled_icon
            } else if let Some(c) = tint {
                c
            } else if active {
                theme().brand_text
            } else {
                theme().muted
            };
            div()
                .id(SharedString::from(format!("{scope}-{name}")))
                .role(Role::Button)
                .aria_label(tip.to_owned())
                .map(|b| {
                    if availability == ButtonAvailability::Checking {
                        availability.describe(b)
                    } else {
                        b.tooltip(tooltip(tip.to_owned()))
                    }
                })
                .size(px(22.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .when(active && enabled, |b| b.bg(rgb(theme().brand_bg)))
                .text_color(rgb(color))
                .map(|b| Control::new(b, enabled, Tone::choice(active)))
                .when(tint.is_some(), |b| b.child(icon(kind, color)))
                .when(tint.is_none(), |b| b.child(control_icon(kind)))
        };

        div()
            .h(rems(if standalone { 2.125 } else { 1.6875 }))
            .px(px(8.))
            .gap(px(2.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .when(standalone, |h| {
                h.border_b_1().border_color(rgb(theme().border))
            })
            .child(
                elide(title.to_owned())
                    .flex_1()
                    .text_size(rems(0.75))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().muted)),
            )
            .child({
                let snap = snapshot.cloned();
                hdr_btn(
                    "branches-new",
                    Icon::Add,
                    tr!(COMMON_NEW_BRANCH_ACTION),
                    create,
                    false,
                    None,
                )
                .when(create.enabled(), |btn| {
                    btn.on_click(cx.listener(move |view, _, window, cx| {
                        if let Some((oid, name)) = &create_origin {
                            view.open_create_branch_at_dialog(
                                oid.clone(),
                                name.clone(),
                                window,
                                cx,
                            );
                        } else if let Some(snap) = &snap {
                            view.open_branch_form(snap.clone(), window, cx);
                        }
                    }))
                })
            })
            .child({
                let head_oid_for_cmp = head_oid.clone();
                let current_name = snapshot
                    .and_then(|s| s.branch_ref())
                    .map(|r| short_branch_display(&r.to_string_lossy()).to_owned())
                    .unwrap_or_else(|| "HEAD".to_owned());
                hdr_btn(
                    "branches-compare",
                    Icon::Compare,
                    if compare == ButtonAvailability::Disabled
                        && compare_target.is_none()
                        && head_oid.is_some()
                    {
                        tr!(BRANCH_MENU_COMPARE_SELECT_TARGET)
                    } else {
                        tr!(BRANCH_MENU_COMPARE_CURRENT_BRANCH)
                    },
                    compare,
                    false,
                    None,
                )
                .when_some(compare_target, |btn, (oid, name)| {
                    btn.on_click(cx.listener(move |view, _, window, cx| {
                        if let Some(from) = &head_oid_for_cmp {
                            view.open_compare_revisions_labeled(
                                from.clone(),
                                oid.clone(),
                                Some(current_name.clone()),
                                Some(name.clone()),
                                window,
                                cx,
                            );
                        }
                    }))
                })
            })
            .child({
                let fav_enabled = fav_target.is_some();
                let tip = if selected_is_fav {
                    tr!(BRANCH_MENU_REMOVE_SELECTED_FAVORITES)
                } else if fav_enabled {
                    tr!(BRANCH_MENU_ADD_SELECTED_FAVORITES)
                } else {
                    tr!(BRANCH_MENU_TOGGLE_FAVORITES_FILTER_SELECT_BRANCH_STAR)
                };
                hdr_btn(
                    "branches-favorite",
                    if selected_is_fav || self.branches_only_favorites {
                        Icon::StarFilled
                    } else {
                        Icon::Star
                    },
                    tip,
                    ButtonAvailability::Enabled,
                    self.branches_only_favorites && !fav_enabled,
                    if selected_is_fav || self.branches_only_favorites {
                        Some(theme().warning)
                    } else {
                        None
                    },
                )
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some((ref_str, _)) = &fav_target {
                        view.toggle_favorite_ref(ref_str, cx);
                    } else {
                        view.branches_only_favorites = !view.branches_only_favorites;
                        view.save_preferences();
                        cx.notify();
                    }
                }))
            })
            .child(
                hdr_btn(
                    "branches-settings",
                    Icon::Settings,
                    tr!(BRANCH_MENU_BRANCH_VIEW_OPTIONS_ACTIONS_ACTION),
                    ButtonAvailability::Enabled,
                    false,
                    None,
                )
                .menu_trigger(self.menu_open(&MenuKind::BranchTreeSettings))
                .on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, window, cx| {
                        view.open_menu(MenuKind::BranchTreeSettings, event.position(), window, cx);
                    },
                )),
            )
            .child(if standalone {
                hdr_btn(
                    "branches-dock-drawer",
                    Icon::ChevronLeft,
                    tr!(BRANCH_MENU_DOCK_BACK_SIDEBAR_DRAWER_B),
                    ButtonAvailability::Enabled,
                    false,
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.dock_branch_tree(cx);
                }))
            } else {
                hdr_btn(
                    "branches-popout-col",
                    Icon::PanelLeft,
                    tr!(BRANCH_MENU_EXPAND_STANDALONE_COLUMN_B),
                    ButtonAvailability::Enabled,
                    false,
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.toggle_branches_panel(cx);
                    view.refresh_app_menus(cx);
                }))
            })
            .child(
                hdr_btn(
                    "branches-close-drawer",
                    Icon::Close,
                    tr!(BRANCH_MENU_HIDE_BRANCHES_DRAWER),
                    ButtonAvailability::Enabled,
                    false,
                    None,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.show_branches_drawer = false;
                    view.show_branches_panel = false;
                    view.save_preferences();
                    view.refresh_app_menus(cx);
                    cx.notify();
                })),
            )
    }

    fn branches_tree_body(
        &self,
        list_id: &'static str,
        snapshot: Option<&Arc<BranchSnapshot>>,
        rows: Arc<TreeRows>,
        query_text: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let has_query = !query_text.trim().is_empty();
        let search_bar = div()
            .px(px(6.))
            .py(px(4.))
            .flex_shrink_0()
            .child(self.branches_ui.search.clone());

        let fav_banner = self.branches_only_favorites.then(|| {
            div()
                .h(px(24.))
                .px(px(8.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .bg(rgb(theme().warn_bg))
                .border_b_1()
                .border_color(rgb(theme().warn_border))
                .text_size(px(11.))
                .text_color(rgb(theme().warning))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(icon(Icon::StarFilled, theme().warning))
                        .child(tr!(BRANCH_MENU_FAVORITES_ONLY)),
                )
                .child(
                    div()
                        .id("clear-only-favs")
                        .px(px(4.))
                        .rounded(px(3.))
                        .map(Control::tool)
                        .child("×")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.branches_only_favorites = false;
                            view.save_preferences();
                            cx.notify();
                        })),
                )
        });

        let list_content: AnyElement = if self.workspace.selected.is_none() {
            empty(tr!(BRANCH_MENU_SELECT_REPOSITORY)).into_any_element()
        } else if self.workspace.active_repo_unavailable() {
            let limited = self
                .workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .is_some_and(|r| r.read_limit_issue().is_some());
            empty(if limited {
                tr!(GROUP_STATUS_READ_FAILED)
            } else {
                tr!(GROUP_STATUS_UNAVAILABLE)
            })
            .into_any_element()
        } else if self.workspace.daily.branch_read_failed() {
            empty(tr!(BRANCH_FAILED_READ_BRANCHES_TAGS))
                .flex_col()
                .gap(px(6.))
                .child(
                    text_button("retry-branches", tr!(COMMON_RETRY), false).on_click(
                        cx.listener(|v, _, _, cx| v.dispatch_daily(DailyAction::LoadBranches, cx)),
                    ),
                )
                .into_any_element()
        } else if rows.is_empty()
            && snapshot.is_none()
            && (self.workspace.daily.branches_loading || self.branch_tree_pending())
        {
            empty(tr!(BRANCH_MENU_LOADING_BRANCHES_ACTION)).into_any_element()
        } else if rows.is_empty() {
            empty(if has_query {
                tr!(BRANCH_MENU_NO_MATCHING_BRANCHES_OR_TAGS)
            } else if self.branches_only_favorites {
                tr!(BRANCH_MENU_NO_FAVORITE_BRANCHES)
            } else {
                tr!(BRANCH_MENU_NO_BRANCHES_REPOSITORY)
            })
            .into_any_element()
        } else {
            let count = rows.len();
            let snap_arc = snapshot.cloned();
            let active_filter = self.workspace.branch_filter.clone();
            let selected_key = self.branches_ui.selected_key.clone();
            let writable = snapshot.is_some() && self.daily_can_write();
            uniform_list(
                list_id,
                count,
                cx.processor(move |view, range: std::ops::Range<usize>, window, cx| {
                    if snap_arc.is_some() && rows.shows_tags(&range) {
                        view.observe_visible_tags(cx);
                    }
                    let entity = cx.entity();
                    range
                        .filter_map(|index| {
                            let row = rows.get(index)?.clone();
                            let is_selected = selected_key.as_deref() == Some(row.key());
                            Some(render_branch_row(
                                index,
                                row,
                                BranchRowCtx {
                                    is_selected,
                                    view,
                                    cx,
                                    writable,
                                    active_filter: active_filter.as_deref(),
                                    snapshot: snap_arc.as_ref(),
                                },
                                &entity,
                                window,
                            ))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.branches_ui.scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(search_bar)
            .children(fav_banner)
            .child(
                div()
                    .relative()
                    .key_context("BranchesTree")
                    .track_focus(&self.branches_ui.focus)
                    .flex_1()
                    .min_h_0()
                    .py(px(3.))
                    .flex()
                    .flex_col()
                    .on_action(cx.listener(|view, _: &RenameSelectedBranch, window, cx| {
                        view.trigger_rename_selected_branch(window, cx);
                    }))
                    .on_action(cx.listener(|view, _: &DeleteSelectedBranch, window, cx| {
                        view.trigger_delete_selected_branch(window, cx);
                    }))
                    .child(list_content)
                    .when(snapshot.is_none(), |panel| {
                        panel.child(div().absolute().inset_0().occlude())
                    }),
            )
    }

    fn trigger_rename_selected_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || self.branch_tree_pending() || !self.daily_can_write() {
            return;
        }
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let Some(key) = self.branches_ui.selected_key.as_deref() else {
            return;
        };
        let Some(ref_str) = key.strip_prefix("ref:") else {
            return;
        };
        if let Some(branch) = snapshot
            .branches()
            .iter()
            .find(|b| b.reference.to_string_lossy() == ref_str)
        {
            let name = branch.name.to_string_lossy().into_owned();
            let reference = branch.reference.clone();
            self.open_rename_branch_dialog(snapshot, reference, name, window, cx);
        }
    }

    fn trigger_delete_selected_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || self.branch_tree_pending() || !self.daily_can_write() {
            return;
        }
        let Some(snapshot) = self.active_branch_snapshot() else {
            return;
        };
        let Some(key) = self.branches_ui.selected_key.as_deref() else {
            return;
        };
        let Some(ref_str) = key.strip_prefix("ref:") else {
            return;
        };
        let current_ref = snapshot.branch_ref();
        let root = &snapshot.worktree().root;
        if let Some(branch) = snapshot
            .branches()
            .iter()
            .find(|b| b.reference.to_string_lossy() == ref_str)
        {
            let is_current = current_ref == Some(branch.reference.as_os_str());
            let occupied = branch
                .worktree_path
                .as_ref()
                .is_some_and(|path| path != root);
            if !is_current && !occupied {
                let name = branch.name.to_string_lossy().into_owned();
                let reference = branch.reference.clone();
                self.open_delete_branch_dialog(snapshot, reference, name, window, cx);
            }
            return;
        }
        if let Some(remote) = snapshot
            .remote_branches()
            .iter()
            .find(|b| b.reference.to_string_lossy() == ref_str)
        {
            let target = snapshot.worktree().clone();
            self.open_delete_remote_branch_dialog(
                target,
                remote.remote.clone(),
                remote.short_name.clone(),
                window,
                cx,
            );
            return;
        }
        if let Some(tag) = snapshot
            .tags()
            .iter()
            .find(|t| t.reference.to_string_lossy() == ref_str)
        {
            let target = snapshot.worktree().clone();
            let name = tag.name.clone();
            self.open_delete_tag_dialog(target, name, window, cx);
        }
    }

    /// Context menu for the Branches Settings gear button.
    pub(super) fn branch_tree_settings_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mark = |on: bool| if on { "✓  " } else { "    " };
        let filter_mode = self.branches_click_mode == BranchClickMode::Filter;
        let mut items = vec![
            menu_item(
                "bt-setting-group",
                format!(
                    "{}{}",
                    mark(self.branches_group_by_dir),
                    tr!(BRANCH_MENU_GROUP_DIRECTORY)
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_group_by_dir = !view.branches_group_by_dir;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_item(
                "bt-setting-tags",
                format!(
                    "{}{}",
                    mark(self.branches_show_tags),
                    tr!(BRANCH_MENU_SHOW_TAGS)
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_show_tags = !view.branches_show_tags;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_item(
                "bt-setting-favs",
                format!(
                    "{}{}",
                    mark(self.branches_only_favorites),
                    tr!(BRANCH_MENU_SHOW_ONLY_FAVORITES)
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_only_favorites = !view.branches_only_favorites;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            menu_item(
                "bt-setting-mode-filter",
                format!(
                    "{}{}",
                    mark(filter_mode),
                    tr!(BRANCH_MENU_FILTER_LOG_BRANCH_SELECTION)
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_click_mode = BranchClickMode::Filter;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_item(
                "bt-setting-mode-navigate",
                format!(
                    "{}{}",
                    mark(!filter_mode),
                    tr!(BRANCH_MENU_NAVIGATE_LOG_BRANCH_SELECTION)
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.branches_click_mode = BranchClickMode::Navigate;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
        ];
        items.push(menu_rule());
        items.push(menu_item(
            "bt-setting-expand-all",
            tr!(BRANCH_MENU_EXPAND_ALL_DIRECTORIES),
            None,
            cx,
            |view, _, window, cx| {
                view.branches_ui.collapsed.clear();
                view.branches_ui.collapsed_version =
                    view.branches_ui.collapsed_version.wrapping_add(1);
                view.close_overlay(window, cx);
            },
        ));
        items.push(menu_item(
            "bt-setting-collapse-all",
            tr!(BRANCH_MENU_COLLAPSE_ALL_DIRECTORIES),
            None,
            cx,
            |view, _, window, cx| {
                if let Some(snap) = view.active_branch_snapshot() {
                    let query = view.branches_ui.search.read(cx).text().to_owned();
                    let empty = HashSet::new();
                    let all_rows = build_branch_tree_rows(
                        &snap,
                        &TreeBuildOptions {
                            query: &query,
                            group_by_dir: view.branches_group_by_dir,
                            show_tags: view.branches_show_tags,
                            only_favorites: view.branches_only_favorites,
                            favorites: &view.favorite_branches,
                            collapsed: &empty,
                        },
                    );
                    for row in all_rows {
                        if let BranchTreeRow::Section { key, .. }
                        | BranchTreeRow::Folder { key, .. } = row
                        {
                            view.branches_ui.collapsed.insert(key);
                        }
                    }
                    view.branches_ui.collapsed_version =
                        view.branches_ui.collapsed_version.wrapping_add(1);
                }
                view.close_overlay(window, cx);
            },
        ));
        if self.daily_can_write()
            && self
                .branches_ui
                .selected_key
                .as_deref()
                .is_some_and(|k| k.starts_with("ref:"))
        {
            items.push(menu_item_shortcut(
                "bt-setting-delete-sel",
                tr!(BRANCH_MENU_DELETE_SELECTED_BRANCH_OR_TAG_ACTION),
                "⌫",
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.trigger_delete_selected_branch(window, cx);
                },
            ));
        }
        if self.workspace.branch_filter.is_some() {
            items.push(menu_rule());
            items.push(menu_item(
                "bt-setting-clear-filter",
                tr!(BRANCH_MENU_CLEAR_ACTIVE_BRANCH_FILTER),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch(Action::SetBranchFilter(None), cx);
                },
            ));
        }
        items.push(menu_rule());
        items.push(menu_item(
            "bt-setting-refresh",
            tr!(BRANCH_MENU_REFRESH_BRANCHES),
            None,
            cx,
            |view, _, window, cx| {
                view.close_overlay(window, cx);
                view.dispatch_daily(DailyAction::LoadBranches, cx);
            },
        ));
        items
    }

    /// Context menu for a node in the Branches tree (matching Figure 3).
    pub(super) fn branch_tree_item_menu(
        &self,
        target: &BranchMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let writable = self.daily_can_write();
        let can_repo_op = self.can_start_repo_op();
        match target {
            BranchMenuTarget::Head {
                snapshot,
                current_label,
            } => {
                let mut items = Vec::new();
                if writable && snapshot.head_oid().is_some() {
                    let snap = snapshot.clone();
                    items.push(menu_item(
                        "bt-head-new-branch",
                        tr_format!(BranchMenuNewBranchAction, current_label),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_branch_form(snap.clone(), window, cx);
                        },
                    ));
                }
                if self.workspace.branch_filter.is_some() {
                    items.push(menu_item(
                        "bt-head-clear-filter",
                        tr!(BRANCH_MENU_SHOW_ALL_BRANCHES_LOG),
                        None,
                        cx,
                        |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(Action::SetBranchFilter(None), cx);
                        },
                    ));
                }
                if let Some(oid) = snapshot.head_oid().map(ToOwned::to_owned) {
                    items.push(menu_item(
                        "bt-head-jump",
                        tr!(BRANCH_MENU_JUMP_HEAD_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&oid, cx);
                        },
                    ));
                }
                items
            }
            BranchMenuTarget::RemoteRoot {
                target,
                remote_name,
            } => {
                let target_clone = target.clone();
                let mut items = vec![menu_item(
                    "bt-manage-remotes",
                    if let Some(name) = remote_name {
                        tr_format!(BranchMenuManageRemoteRemotesAction, name)
                    } else {
                        tr!(BRANCH_MENU_MANAGE_REMOTES_ACTION).to_owned()
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_remotes_dialog(target_clone.clone(), window, cx);
                    },
                )];
                if let Some(id) = self.workspace.selected {
                    items.push(menu_item(
                        "bt-fetch-remotes",
                        tr!(BRANCH_MENU_FETCH_ALL_REMOTES),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(Action::FetchRepo(id), cx);
                        },
                    ));
                }
                items
            }
            BranchMenuTarget::Local {
                snapshot,
                reference,
                ref_str,
                name,
                oid,
                upstream,
                ahead,
                behind,
                upstream_gone,
                is_current,
                occupied,
            } => {
                let active_matches = self.active_worktree() == Some(snapshot.worktree());
                let enabled = writable && active_matches;
                let current_ref = snapshot.branch_ref().map(OsString::from);
                let current_name = snapshot
                    .branch_ref()
                    .map(|r| short_branch_display(&r.to_string_lossy()).to_owned())
                    .unwrap_or_else(|| "HEAD".to_owned());
                let head_oid = snapshot.head_oid().map(ToOwned::to_owned);
                let is_fav = self.favorite_branches.contains(ref_str);
                let is_filtered = self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());

                let mut items = Vec::new();

                // Group 1: Checkout / New Branch / Checkout and Rebase
                if enabled && !*is_current && !*occupied {
                    let snap = snapshot.clone();
                    let r = reference.clone();
                    items.push(menu_item(
                        "bt-checkout",
                        tr!(BRANCH_MENU_CHECKOUT),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch_daily(
                                DailyAction::SwitchBranch {
                                    snapshot: snap.clone(),
                                    reference: r.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
                if enabled {
                    let oid_c = oid.clone();
                    let name_c = name.clone();
                    items.push(menu_item(
                        "bt-new-from",
                        tr_format!(BranchMenuNewBranchActionName, name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_branch_at_dialog(
                                oid_c.clone(),
                                name_c.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                if enabled
                    && !*is_current
                    && !*occupied
                    && can_repo_op
                    && let Some(onto_ref) = current_ref.clone()
                {
                    let target = snapshot.worktree().clone();
                    let b_ref = reference.clone();
                    let b_name = name.clone();
                    let o_name = current_name.clone();
                    items.push(menu_item(
                        "bt-checkout-rebase",
                        tr_format!(BranchMenuCheckoutRebaseOnto, current_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_checkout_and_rebase_dialog(
                                target.clone(),
                                b_ref.clone(),
                                b_name.clone(),
                                onto_ref.clone(),
                                o_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                // Group 2: Compare with current / Show Diff with Working Tree
                if !items.is_empty() {
                    items.push(menu_rule());
                }
                if !*is_current && let Some(from_oid) = head_oid.clone() {
                    let to_oid = oid.clone();
                    let cur_label = current_name.clone();
                    let target_label = name.clone();
                    items.push(menu_item(
                        "bt-compare-current",
                        tr_format!(BranchMenuCompare, current_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_revisions_labeled(
                                from_oid.clone(),
                                to_oid.clone(),
                                Some(cur_label.clone()),
                                Some(target_label.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let from_oid = oid.clone();
                    let label = name.clone();
                    items.push(menu_item(
                        "bt-diff-working-tree",
                        tr!(BRANCH_MENU_SHOW_DIFF_WORKING_TREE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_working_tree_dialog(
                                from_oid.clone(),
                                label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                // Group 3: Rebase current onto branch / Merge branch into current
                if enabled && !*is_current && can_repo_op {
                    items.push(menu_rule());
                    let r_rebase = reference.clone();
                    let r_merge = reference.clone();
                    items.push(branch_pair_menu_item(
                        "bt-rebase-onto",
                        tr_format!(BranchMenuRebaseOnto, current_name, name),
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_rebase_dialog(r_rebase.clone(), window, cx);
                        },
                    ));
                    items.push(branch_pair_menu_item(
                        "bt-merge-into",
                        tr_format!(BranchMenuMergeInto, name, current_name),
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_merge_dialog(r_merge.clone(), window, cx);
                        },
                    ));
                }

                // Group 4: New Worktree from branch
                items.push(menu_rule());
                {
                    let wt_branch = name.clone();
                    items.push(menu_item(
                        "bt-new-worktree",
                        tr_format!(BranchMenuNewWorktreeAction, name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_worktree_dialog(Some(wt_branch.clone()), window, cx);
                        },
                    ));
                }

                // Group 5: Pull / Push / Upstream / Filter / Favorite / Copy
                items.push(menu_rule());
                if enabled
                    && !*occupied
                    && let Some(up) = upstream.as_deref()
                {
                    let action = self
                        .sync_button(
                            RemoteOperation::Pull,
                            (!*is_current).then(|| reference.clone()),
                        )
                        .bind(reference, oid);
                    if *is_current {
                        items.push(menu_item(
                            "bt-pull",
                            action.label(),
                            action.tip(),
                            cx,
                            move |view, event, window, cx| {
                                view.close_overlay(window, cx);
                                action.invoke(view, event.modifiers().shift, window, cx);
                            },
                        ));
                    } else {
                        let subtitle = if *upstream_gone {
                            tr_format!(CommonUpstreamGone, up)
                        } else if *behind > 0 {
                            tr_format!(CommonFastForwardBehindNoCheckout, up, behind)
                        } else {
                            tr_format!(CommonFastForwardWithoutCheckout, up)
                        };
                        items.push(menu_item(
                            "bt-pull-ff",
                            action.label(),
                            Some(subtitle),
                            cx,
                            move |view, event, window, cx| {
                                view.close_overlay(window, cx);
                                action.invoke(view, event.modifiers().shift, window, cx);
                            },
                        ));
                    }
                }
                if enabled {
                    let action = self
                        .sync_button(
                            RemoteOperation::Push,
                            (!*is_current).then(|| reference.clone()),
                        )
                        .bind(reference, oid);
                    if *is_current {
                        items.push(menu_item(
                            "bt-push",
                            action.label(),
                            action.tip(),
                            cx,
                            move |view, event, window, cx| {
                                view.close_overlay(window, cx);
                                action.invoke(view, event.modifiers().shift, window, cx);
                            },
                        ));
                    } else {
                        let subtitle = if *ahead > 0 {
                            tr_format!(CommonPushAheadNoCheckout, name, ahead)
                        } else {
                            tr_format!(CommonPushRemoteWithoutCheckout, name)
                        };
                        items.push(menu_item(
                            "bt-push-branch",
                            action.label(),
                            Some(subtitle),
                            cx,
                            move |view, event, window, cx| {
                                view.close_overlay(window, cx);
                                action.invoke(view, event.modifiers().shift, window, cx);
                            },
                        ));
                    }
                }
                if enabled {
                    let up_snap = snapshot.clone();
                    let up_ref = reference.clone();
                    let up_name = name.clone();
                    let up_cur = upstream.clone();
                    items.push(menu_item(
                        "bt-set-upstream",
                        tr!(COMMON_SET_UPSTREAM_BRANCH_ACTION),
                        up_cur
                            .clone()
                            .map(|u| tr_format!(CommonCurrent, upstream = u)),
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_set_upstream_dialog(
                                up_snap.clone(),
                                up_ref.clone(),
                                up_name.clone(),
                                up_cur.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let filter_ref = ref_str.clone();
                    let jump_oid = oid.clone();
                    let fav_ref = ref_str.clone();
                    let copy_name = name.clone();
                    items.push(menu_item(
                        "bt-filter-log",
                        if is_filtered {
                            tr!(BRANCH_MENU_CLEAR_LOG_BRANCH_FILTER).to_owned()
                        } else {
                            tr_format!(BranchMenuFilterLog, name)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if is_filtered {
                                view.dispatch(Action::SetBranchFilter(None), cx);
                            } else {
                                view.dispatch(
                                    Action::SetBranchFilter(Some(filter_ref.clone())),
                                    cx,
                                );
                            }
                        },
                    ));
                    items.push(menu_item(
                        "bt-jump-commit",
                        tr!(BRANCH_MENU_NAVIGATE_BRANCH_TIP_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&jump_oid, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-toggle-fav",
                        if is_fav {
                            tr!(BRANCH_MENU_REMOVE_FAVORITES)
                        } else {
                            tr!(BRANCH_MENU_ADD_FAVORITES)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.toggle_favorite_ref(&fav_ref, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-copy-name",
                        tr!(BRANCH_MENU_COPY_BRANCH_NAME),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_name.clone()));
                            view.close_overlay(window, cx);
                        },
                    ));
                }

                // Group 6: Rename / Delete
                if enabled {
                    items.push(menu_rule());
                    let r_snap = snapshot.clone();
                    let r_ref = reference.clone();
                    let r_name = name.clone();
                    items.push(menu_item_shortcut(
                        "bt-rename",
                        tr!(COMMON_RENAME_ACTION),
                        "F2",
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_rename_branch_dialog(
                                r_snap.clone(),
                                r_ref.clone(),
                                r_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                    if !*is_current && !*occupied {
                        let d_snap = snapshot.clone();
                        let d_ref = reference.clone();
                        let d_name = name.clone();
                        items.push(menu_item_shortcut(
                            "bt-delete",
                            tr!(BRANCH_MENU_DELETE),
                            "⌫",
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.open_delete_branch_dialog(
                                    d_snap.clone(),
                                    d_ref.clone(),
                                    d_name.clone(),
                                    window,
                                    cx,
                                );
                            },
                        ));
                    }
                }
                items
            }
            BranchMenuTarget::Remote {
                snapshot,
                reference,
                ref_str,
                full_name,
                remote,
                short_name,
                oid,
            } => {
                let active_matches = self.active_worktree() == Some(snapshot.worktree());
                let enabled = writable && active_matches;
                let current_name = snapshot
                    .branch_ref()
                    .map(|r| short_branch_display(&r.to_string_lossy()).to_owned())
                    .unwrap_or_else(|| "HEAD".to_owned());
                let head_oid = snapshot.head_oid().map(ToOwned::to_owned);
                let is_fav = self.favorite_branches.contains(ref_str);
                let is_filtered = self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());

                let mut items = Vec::new();
                if enabled {
                    let c_snap = snapshot.clone();
                    let c_ref = reference.clone();
                    let c_full = full_name.clone();
                    let c_short = short_name.clone();
                    items.push(menu_item(
                        "bt-remote-checkout",
                        tr!(BRANCH_MENU_CHECKOUT_ACTION),
                        Some(tr_format!(
                            BranchMenuCreateLocalTrackingBranch,
                            short_name,
                            full_name
                        )),
                        cx,
                        move |view, _, window, cx| {
                            view.open_checkout_remote_dialog(
                                c_snap.clone(),
                                c_ref.clone(),
                                c_full.clone(),
                                c_short.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                    let n_oid = oid.clone();
                    let n_name = full_name.clone();
                    items.push(menu_item(
                        "bt-remote-new-branch",
                        tr_format!(BranchMenuNewBranchActionFullName, full_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_branch_at_dialog(
                                n_oid.clone(),
                                n_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                items.push(menu_rule());
                if let Some(from_oid) = head_oid {
                    let to_oid = oid.clone();
                    let cur_label = current_name.clone();
                    let target_label = full_name.clone();
                    items.push(menu_item(
                        "bt-remote-compare",
                        tr_format!(BranchMenuCompare, current_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.compare_branch_tips(
                                &from_oid,
                                &to_oid,
                                cur_label.clone(),
                                target_label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let from_oid = oid.clone();
                    let label = full_name.clone();
                    items.push(menu_item(
                        "bt-remote-diff-wt",
                        tr!(BRANCH_MENU_SHOW_DIFF_WORKING_TREE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_working_tree_dialog(
                                from_oid.clone(),
                                label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }

                if enabled && can_repo_op {
                    items.push(menu_rule());
                    let r_rebase = reference.clone();
                    let r_merge = reference.clone();
                    items.push(branch_pair_menu_item(
                        "bt-remote-rebase",
                        tr_format!(
                            BranchMenuRebaseOntoCurrentNameFullName,
                            current_name,
                            full_name
                        ),
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_rebase_dialog(r_rebase.clone(), window, cx);
                        },
                    ));
                    items.push(branch_pair_menu_item(
                        "bt-remote-merge",
                        tr_format!(
                            BranchMenuMergeIntoFullNameCurrentName,
                            full_name,
                            current_name
                        ),
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_merge_dialog(r_merge.clone(), window, cx);
                        },
                    ));
                }

                items.push(menu_rule());
                {
                    let wt_branch = full_name.clone();
                    items.push(menu_item(
                        "bt-remote-worktree",
                        tr_format!(BranchMenuNewWorktreeActionFullName, full_name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_worktree_dialog(Some(wt_branch.clone()), window, cx);
                        },
                    ));
                }

                items.push(menu_rule());
                {
                    let filter_ref = ref_str.clone();
                    let jump_oid = oid.clone();
                    let fav_ref = ref_str.clone();
                    let copy_name = full_name.clone();
                    items.push(menu_item(
                        "bt-remote-filter",
                        if is_filtered {
                            tr!(BRANCH_MENU_CLEAR_LOG_BRANCH_FILTER).to_owned()
                        } else {
                            tr_format!(BranchMenuFilterLogFullName, full_name)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if is_filtered {
                                view.dispatch(Action::SetBranchFilter(None), cx);
                            } else {
                                view.dispatch(
                                    Action::SetBranchFilter(Some(filter_ref.clone())),
                                    cx,
                                );
                            }
                        },
                    ));
                    items.push(menu_item(
                        "bt-remote-jump",
                        tr!(BRANCH_MENU_NAVIGATE_BRANCH_TIP_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&jump_oid, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-remote-fav",
                        if is_fav {
                            tr!(BRANCH_MENU_REMOVE_FAVORITES)
                        } else {
                            tr!(BRANCH_MENU_ADD_FAVORITES)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.toggle_favorite_ref(&fav_ref, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-remote-copy",
                        tr!(BRANCH_MENU_COPY_BRANCH_NAME),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_name.clone()));
                            view.close_overlay(window, cx);
                        },
                    ));
                }

                if enabled {
                    items.push(menu_rule());
                    let d_target = snapshot.worktree().clone();
                    let d_remote = remote.clone();
                    let d_branch = short_name.clone();
                    items.push(menu_item_shortcut(
                        "bt-remote-delete",
                        tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH_ACTION),
                        "⌫",
                        cx,
                        move |view, _, window, cx| {
                            view.open_delete_remote_branch_dialog(
                                d_target.clone(),
                                d_remote.clone(),
                                d_branch.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                items
            }
            BranchMenuTarget::Tag {
                target,
                ref_str,
                name,
                oid,
            } => {
                let is_fav = self.favorite_branches.contains(ref_str);
                let is_filtered = self.workspace.branch_filter.as_deref() == Some(ref_str.as_str());
                let head_oid = self
                    .active_branch_snapshot()
                    .and_then(|s| s.head_oid().map(ToOwned::to_owned));
                let mut items = Vec::new();
                if writable {
                    let n_oid = oid.clone();
                    let n_name = name.clone();
                    items.push(menu_item(
                        "bt-tag-new-branch",
                        tr_format!(BranchMenuNewBranchTagAction, name),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_create_branch_at_dialog(
                                n_oid.clone(),
                                n_name.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                if let Some(from_oid) = head_oid {
                    let to_oid = oid.clone();
                    let tag_label = name.clone();
                    items.push(menu_item(
                        "bt-tag-compare",
                        tr!(BRANCH_MENU_COMPARE_CURRENT_HEAD),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_revisions_labeled(
                                from_oid.clone(),
                                to_oid.clone(),
                                Some("HEAD".to_owned()),
                                Some(tag_label.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let from_oid = oid.clone();
                    let tag_label = name.clone();
                    items.push(menu_item(
                        "bt-tag-diff-wt",
                        tr!(BRANCH_MENU_SHOW_DIFF_WORKING_TREE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_compare_working_tree_dialog(
                                from_oid.clone(),
                                tag_label.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                items.push(menu_rule());
                {
                    let filter_ref = ref_str.clone();
                    let jump_oid = oid.clone();
                    let fav_ref = ref_str.clone();
                    let copy_name = name.clone();
                    items.push(menu_item(
                        "bt-tag-filter",
                        if is_filtered {
                            tr!(BRANCH_MENU_CLEAR_LOG_TAG_FILTER).to_owned()
                        } else {
                            tr_format!(BranchMenuFilterLog, name)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if is_filtered {
                                view.dispatch(Action::SetBranchFilter(None), cx);
                            } else {
                                view.dispatch(
                                    Action::SetBranchFilter(Some(filter_ref.clone())),
                                    cx,
                                );
                            }
                        },
                    ));
                    items.push(menu_item(
                        "bt-tag-jump",
                        tr!(BRANCH_MENU_NAVIGATE_TAG_LOG),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.jump_to_commit_oid(&jump_oid, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-tag-fav",
                        if is_fav {
                            tr!(BRANCH_MENU_REMOVE_FAVORITES)
                        } else {
                            tr!(BRANCH_MENU_ADD_FAVORITES)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.toggle_favorite_ref(&fav_ref, cx);
                        },
                    ));
                    items.push(menu_item(
                        "bt-tag-copy",
                        tr!(BRANCH_MENU_COPY_TAG_NAME),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_name.clone()));
                            view.close_overlay(window, cx);
                        },
                    ));
                }
                if writable {
                    items.push(menu_rule());
                    let t_manage = target.clone();
                    let name_manage = name.clone();
                    let t_del = target.clone();
                    let name_del = name.clone();
                    items.push(menu_item(
                        "bt-tag-manage",
                        tr!(BRANCH_MENU_PUSH_MANAGE_TAGS_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_tags_dialog(
                                t_manage.clone(),
                                Some(name_manage.clone()),
                                window,
                                cx,
                            );
                        },
                    ));
                    items.push(menu_item_shortcut(
                        "bt-tag-delete",
                        tr!(BRANCH_MENU_DELETE_LOCAL_TAG_ACTION),
                        "⌫",
                        cx,
                        move |view, _, window, cx| {
                            view.open_delete_tag_dialog(
                                t_del.clone(),
                                name_del.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                items
            }
        }
    }

    pub(super) fn open_checkout_remote_dialog(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        remote_ref: OsString,
        remote_display: String,
        suggested_local: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            TextField::new(
                msg::BRANCH_MENU_LOCAL_BRANCH_NAME,
                suggested_local,
                false,
                cx,
            )
        });
        self.open_confirmation(
            Dialog::CheckoutRemote(CheckoutRemoteForm {
                snapshot,
                remote_ref,
                remote_display,
                input: input.clone(),
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn checkout_remote_dialog(
        &self,
        form: &CheckoutRemoteForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled =
            self.daily_can_write() && self.active_worktree() == Some(form.snapshot.worktree());
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| {
                    view.submit_checkout_remote(window, cx)
                }),
            )
            .child(dialog_heading(tr!(BRANCH_MENU_CHECKOUT_REMOTE_BRANCH)))
            .child(review_detail(
                tr!(COMMON_REMOTE_BRANCH),
                form.remote_display.clone(),
            ))
            .child(form.input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-checkout-remote",
                tr!(BRANCH_MENU_CHECKOUT_TRACK),
                enabled,
                Self::submit_checkout_remote,
                cx,
            ))
    }

    fn submit_checkout_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::CheckoutRemote(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(form.snapshot.worktree()) {
            return;
        }
        if form.input.read(cx).is_composing() {
            return;
        }
        let local_name = form.input.read(cx).text().trim().to_owned();
        if local_name.is_empty() {
            form.error = Some(tr!(BRANCH_MENU_ENTER_LOCAL_BRANCH_NAME).into());
            cx.notify();
            return;
        }
        let action = RepoOpAction::CheckoutRemoteBranch {
            snapshot: form.snapshot.clone(),
            remote_ref: form.remote_ref.clone(),
            local_name,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn open_delete_remote_branch_dialog(
        &mut self,
        target: WorktreeTarget,
        remote: String,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(
            Dialog::DeleteRemoteBranch(DeleteRemoteBranchDialog {
                target,
                remote,
                branch,
            }),
            window,
            cx,
        );
    }

    pub(super) fn delete_remote_branch_dialog(
        &self,
        dialog: &DeleteRemoteBranchDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(&dialog.target);
        let full = format!("{}/{}", dialog.remote, dialog.branch);
        let target = dialog.target.clone();
        let remote = dialog.remote.clone();
        let branch = dialog.branch.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH)))
            .child(review_detail(tr!(COMMON_REMOTE), dialog.remote.clone()))
            .child(review_detail(tr!(BRANCH_MENU_BRANCH), full))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().warning))
                    .child(tr!(
                        BRANCH_MENU_RUNS_GIT_PUSH_DELETE_REMOVES_BRANCH_REMOTE_REPOSITORY
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-del-remote", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| {
                                view.close_overlay(window, cx);
                            }),
                        ),
                    )
                    .child(
                        danger_button(
                            "confirm-del-remote",
                            tr!(BRANCH_MENU_DELETE_REMOTE_BRANCH),
                            enabled,
                        )
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_repo_op(
                                    RepoOpAction::DeleteRemoteBranch {
                                        target: target.clone(),
                                        remote: remote.clone(),
                                        branch: branch.clone(),
                                    },
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_checkout_and_rebase_dialog(
        &mut self,
        target: WorktreeTarget,
        branch_ref: OsString,
        branch_name: String,
        onto_ref: OsString,
        onto_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(
            Dialog::CheckoutAndRebase(CheckoutAndRebaseDialog {
                target,
                branch_ref,
                branch_name,
                onto_ref,
                onto_name,
                autostash: false,
            }),
            window,
            cx,
        );
    }

    pub(super) fn checkout_and_rebase_dialog(
        &self,
        dialog: &CheckoutAndRebaseDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.can_start_repo_op() && self.active_worktree() == Some(&dialog.target);
        let autostash = dialog.autostash;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(BRANCH_MENU_CHECKOUT_REBASE)))
            .child(review_detail(
                tr!(BRANCH_MENU_CHECKOUT_BRANCH),
                dialog.branch_name.clone(),
            ))
            .child(review_detail(
                tr!(BRANCH_MENU_REBASE_ONTO_BRANCH_MENU),
                dialog.onto_name.clone(),
            ))
            .child(
                div()
                    .id("checkout-rebase-autostash")
                    .role(Role::CheckBox)
                    .aria_toggled(if autostash {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .child(check_indicator(autostash))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(theme().text))
                            .child(tr!(
                                BRANCH_MENU_AUTOMATICALLY_STASH_POP_LOCAL_CHANGES_AUTOSTASH
                            )),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(Overlay::Dialog(Dialog::CheckoutAndRebase(d))) =
                            &mut view.overlay
                        {
                            d.autostash = !d.autostash;
                            cx.notify();
                        }
                    })),
            )
            .child(self.review_buttons(
                "confirm-checkout-rebase",
                tr!(BRANCH_MENU_CHECKOUT_REBASE_BRANCH_MENU),
                enabled,
                Self::submit_checkout_and_rebase,
                cx,
            ))
    }

    fn submit_checkout_and_rebase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(Overlay::Dialog(Dialog::CheckoutAndRebase(dialog))) = &self.overlay else {
            return;
        };
        if self.active_worktree() != Some(&dialog.target) {
            return;
        }
        let action = RepoOpAction::CheckoutAndRebase {
            target: dialog.target.clone(),
            branch_ref: dialog.branch_ref.clone(),
            onto_ref: dialog.onto_ref.clone(),
            autostash: dialog.autostash,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }
}

fn menu_item_shortcut(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    shortcut: &'static str,
    cx: &mut Context<DesktopView>,
    on_click: impl Fn(&mut DesktopView, &gpui::ClickEvent, &mut Window, &mut Context<DesktopView>)
    + 'static,
) -> AnyElement {
    let label = label.into();
    let on_click = std::rc::Rc::new(on_click);
    super::overlay::menu_entry(false)
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label.clone())
        .tab_index(0)
        .rounded(px(4.))
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .map(Control::menu)
        .child(elide(label))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
                .child(shortcut),
        )
        .on_click(cx.listener(move |view, event, window, cx| {
            cx.stop_propagation();
            view.run_menu_action(event, window, cx, std::rc::Rc::clone(&on_click));
        }))
        .into_any_element()
}

struct BranchRowCtx<'a, 'b> {
    view: &'a DesktopView,
    cx: &'a mut Context<'b, DesktopView>,
    is_selected: bool,
    writable: bool,
    active_filter: Option<&'a str>,
    snapshot: Option<&'a Arc<BranchSnapshot>>,
}

fn render_branch_row(
    index: usize,
    row: BranchTreeRow,
    ctx: BranchRowCtx<'_, '_>,
    entity: &Entity<DesktopView>,
    window: &mut Window,
) -> AnyElement {
    let BranchRowCtx {
        view,
        cx,
        is_selected,
        writable,
        active_filter,
        snapshot,
    } = ctx;
    let click_row = row.clone();
    let base = div()
        .id(("branch-tree-row", index))
        .role(Role::ListItem)
        .aria_selected(is_selected)
        .h(rems(1.625))
        .mx(px(4.))
        .px(px(6.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .gap(px(5.))
        .when(is_selected, |el| el.bg(rgb(theme().active)))
        .map(|b| Control::row(b, is_selected, true));

    match row {
        BranchTreeRow::Head { branch_label, .. } => {
            let menu_snap = snapshot.cloned();
            let menu_label = branch_label.clone();
            let is_filtered = active_filter == Some("HEAD");
            base.when(is_filtered && !is_selected, |el| {
                el.bg(rgb(theme().brand_bg))
            })
            .child(icon(Icon::HeadTag, theme().brand))
            .child(
                elide(tr!(BRANCH_MENU_HEAD_CURRENT_BRANCH))
                    .flex_1()
                    .text_size(rems(0.8125))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if is_filtered {
                        theme().brand_text
                    } else {
                        theme().text
                    })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().subtle))
                    .child(branch_label),
            )
            .when(is_filtered, |el| {
                el.child(
                    div()
                        .size(px(5.5))
                        .flex_shrink_0()
                        .rounded(px(999.))
                        .bg(rgb(theme().brand)),
                )
            })
            .on_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                },
            ))
            .on_mouse_down(
                MouseButton::Right,
                window.listener_for(
                    entity,
                    move |view, event: &gpui::MouseDownEvent, window, cx| {
                        view.branches_ui.selected_key = Some("head".to_owned());
                        if let Some(snap) = &menu_snap {
                            view.open_menu(
                                MenuKind::BranchTreeItem(BranchMenuTarget::Head {
                                    snapshot: snap.clone(),
                                    current_label: menu_label.clone(),
                                }),
                                event.position,
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    },
                ),
            )
            .into_any_element()
        }
        BranchTreeRow::AllBranches { .. } => {
            let is_filtered = active_filter.is_none();
            base.when(is_filtered && !is_selected, |el| {
                el.bg(rgb(theme().brand_bg))
            })
            .child(icon(
                Icon::Stack,
                if is_filtered {
                    theme().brand
                } else {
                    theme().subtle
                },
            ))
            .child(
                elide(tr!(BRANCH_MENU_ALL_BRANCHES))
                    .flex_1()
                    .text_size(rems(0.8125))
                    .font_weight(if is_filtered {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if is_filtered {
                        theme().brand_text
                    } else {
                        theme().muted
                    })),
            )
            .when(is_filtered, |el| {
                el.child(
                    div()
                        .size(px(5.5))
                        .flex_shrink_0()
                        .rounded(px(999.))
                        .bg(rgb(theme().brand)),
                )
            })
            .on_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                },
            ))
            .into_any_element()
        }
        BranchTreeRow::Section {
            key,
            title,
            count,
            expanded,
            is_remote_section,
        } => {
            let menu_snap = snapshot.cloned();
            let row_el = base
                .when(key == "section:tags", |r| r.w_full())
                .child(icon(
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    theme().subtle,
                ))
                .child(
                    elide(title)
                        .when(key != "section:tags", |d| d.flex_1())
                        .text_size(rems(0.8125))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme().text)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.7))
                        .text_color(rgb(theme().subtle))
                        .child(count.to_string()),
                )
                .when(key == "section:tags", |r| {
                    r.child(div().flex_1())
                        .children(view.tag_controls(false, cx))
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                    },
                ));
            if is_remote_section {
                row_el
                    .on_mouse_down(
                        MouseButton::Right,
                        window.listener_for(
                            entity,
                            move |view, event: &gpui::MouseDownEvent, window, cx| {
                                view.branches_ui.selected_key = Some(key.clone());
                                if let Some(snap) = &menu_snap {
                                    view.open_menu(
                                        MenuKind::BranchTreeItem(BranchMenuTarget::RemoteRoot {
                                            target: snap.worktree().clone(),
                                            remote_name: None,
                                        }),
                                        event.position,
                                        window,
                                        cx,
                                    );
                                }
                                cx.stop_propagation();
                            },
                        ),
                    )
                    .into_any_element()
            } else {
                row_el.into_any_element()
            }
        }
        BranchTreeRow::Folder {
            key,
            label,
            depth,
            count,
            expanded,
            remote_name,
        } => {
            let indent = px((depth as f32) * 14.);
            let menu_snap = snapshot.cloned();
            let row_el = base
                .pl(indent + px(5.))
                .child(icon(
                    if expanded {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    theme().subtle,
                ))
                .child(icon(Icon::Folder, theme().muted))
                .child(
                    elide(label)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .text_color(rgb(theme().text)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(rems(0.7))
                        .text_color(rgb(theme().subtle))
                        .child(count.to_string()),
                )
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                    },
                ));
            if let Some(remote) = remote_name {
                row_el
                    .on_mouse_down(
                        MouseButton::Right,
                        window.listener_for(
                            entity,
                            move |view, event: &gpui::MouseDownEvent, window, cx| {
                                view.branches_ui.selected_key = Some(key.clone());
                                if let Some(snap) = &menu_snap {
                                    view.open_menu(
                                        MenuKind::BranchTreeItem(BranchMenuTarget::RemoteRoot {
                                            target: snap.worktree().clone(),
                                            remote_name: Some(remote.clone()),
                                        }),
                                        event.position,
                                        window,
                                        cx,
                                    );
                                }
                                cx.stop_propagation();
                            },
                        ),
                    )
                    .into_any_element()
            } else {
                row_el.into_any_element()
            }
        }
        BranchTreeRow::LocalBranch {
            key,
            depth,
            label,
            full_name,
            reference,
            ref_str,
            oid,
            upstream,
            ahead,
            behind,
            upstream_gone,
            is_current,
            is_favorite,
            occupied_path,
        } => {
            let indent = px((depth as f32) * 14. + 18.);
            let is_filtered = active_filter == Some(ref_str.as_str());
            let (kind, icon_color) = if is_current {
                (Icon::Branch, theme().brand)
            } else if is_favorite {
                (Icon::StarFilled, theme().warning)
            } else {
                (Icon::Branch, theme().muted)
            };
            let menu_snap = snapshot.cloned();
            let occupied = occupied_path.is_some();
            let delta = snapshot
                .and_then(|s| {
                    view.workspace
                        .repo(s.worktree().id)
                        .filter(|r| !r.summary_failed && &r.target == s.worktree())
                })
                .and_then(|r| r.branch_summary.as_ref())
                .and_then(|s| s.branch(&reference, &oid));
            let ahead = delta.map_or(ahead, |b| b.counts.ahead as usize);
            let has_counts = !occupied && (behind > 0 || ahead > 0);
            let upstream_hint = upstream
                .clone()
                .filter(|_| !occupied && !is_filtered && !has_counts);
            let target_branch_arg = (!is_current).then(|| reference.clone());

            let sync_badges = has_counts.then(|| {
                let mut container = div().flex().items_center().flex_shrink_0().gap(px(3.));
                if behind > 0 {
                    let up_desc = upstream.as_deref().unwrap_or("");
                    let tip = match (is_current, up_desc.is_empty()) {
                        (true, false) => {
                            tr_format!(BranchMenuPullBehind, full_name, up_desc, behind)
                        }
                        (true, true) => {
                            tr_format!(BranchMenuPullBehindFullNameBehind, full_name, behind)
                        }
                        (false, false) => tr_format!(
                            BranchMenuFastForwardBehindWithoutCheckout,
                            full_name,
                            up_desc,
                            behind
                        ),
                        (false, true) => tr_format!(
                            BranchMenuFastForwardBehindWithoutCheckoutFullNameBehind,
                            full_name,
                            behind
                        ),
                    };
                    container = container.child(local_branch_sync_pill(
                        ("bt-pull-badge", index),
                        format!("↓{behind}"),
                        tip,
                        (theme().accent_bg, theme().accent_border, theme().link),
                        theme().brand,
                        writable,
                        view.sync_button(RemoteOperation::Pull, target_branch_arg.clone())
                            .bind(&reference, &oid),
                        entity,
                        window,
                    ));
                }
                if ahead > 0 {
                    let up_desc = delta
                        .and_then(|b| b.push.as_ref())
                        .map(|d| d.label.as_str())
                        .or(upstream.as_deref())
                        .unwrap_or("");
                    let tip = match (is_current, up_desc.is_empty()) {
                        (true, false) => tr_format!(BranchMenuPushAhead, full_name, up_desc, ahead),
                        (true, true) => {
                            tr_format!(BranchMenuPushAheadFullNameAhead, full_name, ahead)
                        }
                        (false, false) => tr_format!(
                            BranchMenuPushAheadWithoutCheckout,
                            full_name,
                            up_desc,
                            ahead
                        ),
                        (false, true) => tr_format!(
                            BranchMenuPushAheadWithoutCheckoutFullNameAhead,
                            full_name,
                            ahead
                        ),
                    };
                    container = container.child(local_branch_sync_pill(
                        ("bt-push-badge", index),
                        format!("↑{ahead}"),
                        tip,
                        (theme().success_bg, theme().success_border, theme().success),
                        theme().success,
                        writable,
                        view.sync_button(RemoteOperation::Push, target_branch_arg.clone())
                            .bind(&reference, &oid),
                        entity,
                        window,
                    ));
                }
                container
            });

            base.pl(indent)
                .child(icon(kind, icon_color))
                .child(
                    elide(label)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .when(is_current, |t| t.font_weight(FontWeight::SEMIBOLD))
                        .text_color(rgb(if is_filtered {
                            theme().brand_text
                        } else {
                            theme().text
                        })),
                )
                .when_some(upstream_hint, |r, up| {
                    let text = if upstream_gone {
                        tr_format!(BranchMenuGone, up)
                    } else {
                        up
                    };
                    r.child(
                        elide(text)
                            .max_w(px(88.))
                            .text_size(rems(0.66))
                            .text_color(rgb(if upstream_gone {
                                theme().warning
                            } else {
                                theme().subtle
                            })),
                    )
                })
                .children(sync_badges)
                .when(is_filtered, |r| {
                    r.child(div().size(px(6.)).rounded(px(999.)).bg(rgb(theme().brand)))
                })
                .when(occupied, |r| {
                    r.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .text_color(rgb(theme().subtle))
                            .child("wt"),
                    )
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.branches_ui.selected_key = Some(key.clone());
                            if let Some(snap) = &menu_snap {
                                view.open_menu(
                                    MenuKind::BranchTreeItem(BranchMenuTarget::Local {
                                        snapshot: snap.clone(),
                                        reference: reference.clone(),
                                        ref_str: ref_str.clone(),
                                        name: full_name.clone(),
                                        oid: oid.clone(),
                                        upstream: upstream.clone(),
                                        ahead,
                                        behind,
                                        upstream_gone,
                                        is_current,
                                        occupied,
                                    }),
                                    event.position,
                                    window,
                                    cx,
                                );
                            }
                            cx.stop_propagation();
                        },
                    ),
                )
                .into_any_element()
        }
        BranchTreeRow::RemoteBranch {
            key,
            depth,
            label,
            full_name,
            remote,
            short_name,
            reference,
            ref_str,
            oid,
            is_favorite,
        } => {
            let indent = px((depth as f32) * 14. + 18.);
            let is_filtered = active_filter == Some(ref_str.as_str());
            let (kind, icon_color) = if is_favorite {
                (Icon::StarFilled, theme().warning)
            } else {
                (Icon::Branch, theme().remote_text)
            };
            let menu_snap = snapshot.cloned();
            base.pl(indent)
                .child(icon(kind, icon_color))
                .child(
                    elide(label)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .text_color(rgb(if is_filtered {
                            theme().brand_text
                        } else {
                            theme().text
                        })),
                )
                .when(is_filtered, |r| {
                    r.child(div().size(px(6.)).rounded(px(999.)).bg(rgb(theme().brand)))
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.branches_ui.selected_key = Some(key.clone());
                            if let Some(snap) = &menu_snap {
                                view.open_menu(
                                    MenuKind::BranchTreeItem(BranchMenuTarget::Remote {
                                        snapshot: snap.clone(),
                                        reference: reference.clone(),
                                        ref_str: ref_str.clone(),
                                        full_name: full_name.clone(),
                                        remote: remote.clone(),
                                        short_name: short_name.clone(),
                                        oid: oid.clone(),
                                    }),
                                    event.position,
                                    window,
                                    cx,
                                );
                            }
                            cx.stop_propagation();
                        },
                    ),
                )
                .into_any_element()
        }
        BranchTreeRow::RemoteTag { name, .. } => {
            let marker = view.tag_locations.marker(&name);
            let aria = marker
                .as_ref()
                .map_or_else(|| name.clone(), |m| m.accessible(&name));
            base.w_full()
                .pl(px(32.))
                .aria_label(aria.clone())
                .tab_index(0)
                .focus_visible(|s| s.bg(rgb(theme().hover)))
                .child(icon(Icon::Tag, theme().warning))
                .child(elide(name).flex_1().text_size(rems(0.8125)))
                .children(marker.map(|m| m.render(index, false)))
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, w, cx| {
                        view.handle_branch_row_click(&click_row, event.click_count(), w, cx)
                    },
                ))
                .map(|row| super::tag_locations::keyboard_hint(row, index, false, aria))
        }
        BranchTreeRow::Tag {
            key,
            depth,
            label,
            full_name,
            ref_str,
            oid,
            is_favorite,
            ..
        } => {
            let indent = px((depth as f32) * 14. + 18.);
            let is_filtered = active_filter == Some(ref_str.as_str());
            let (kind, icon_color) = if is_favorite {
                (Icon::StarFilled, theme().warning)
            } else {
                (Icon::Tag, theme().warning)
            };
            let menu_snap = snapshot.cloned();
            let marker = view.tag_locations.marker(&full_name);
            let aria = marker
                .as_ref()
                .map_or_else(|| full_name.clone(), |m| m.accessible(&full_name));
            base.w_full()
                .aria_label(aria.clone())
                .tab_index(0)
                .focus_visible(|s| s.bg(rgb(theme().hover)))
                .pl(indent)
                .child(icon(kind, icon_color))
                .child(
                    elide(label)
                        .flex_1()
                        .text_size(rems(0.8125))
                        .text_color(rgb(if is_filtered {
                            theme().brand_text
                        } else {
                            theme().text
                        })),
                )
                .when(is_filtered, |r| {
                    r.child(div().size(px(6.)).rounded(px(999.)).bg(rgb(theme().brand)))
                })
                .children(marker.map(|m| m.render(index, false)))
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.handle_branch_row_click(&click_row, event.click_count(), window, cx);
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            view.branches_ui.selected_key = Some(key.clone());
                            if let Some(snap) = &menu_snap {
                                view.open_menu(
                                    MenuKind::BranchTreeItem(BranchMenuTarget::Tag {
                                        target: snap.worktree().clone(),
                                        ref_str: ref_str.clone(),
                                        name: full_name.clone(),
                                        oid: oid.clone(),
                                    }),
                                    event.position,
                                    window,
                                    cx,
                                );
                            }
                            cx.stop_propagation();
                        },
                    ),
                )
                .map(|row| super::tag_locations::keyboard_hint(row, index, false, aria))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn local_branch_sync_pill(
    id: (&'static str, usize),
    label: String,
    tip: String,
    colors: (u32, u32, u32),
    hover_border: u32,
    writable: bool,
    action: super::operations::direct::SyncButton,
    entity: &Entity<DesktopView>,
    window: &mut Window,
) -> AnyElement {
    let tip = action.tip().unwrap_or(tip);
    let (bg, border, fg) = if writable {
        colors
    } else {
        (theme().hover, theme().border, theme().subtle)
    };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(tip.clone())
        .tooltip(tooltip(tip))
        .flex_shrink_0()
        .px(px(4.5))
        .py(px(0.5))
        .rounded(px(4.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_size(rems(0.65))
        .line_height(rems(0.88))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .when(writable, |el| {
            el.cursor_pointer()
                .hover(move |s| s.border_color(rgb(hover_border)))
                .on_click(window.listener_for(
                    entity,
                    move |view, e: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        action.invoke(view, e.modifiers().shift, window, cx);
                    },
                ))
        })
        .child(label)
        .into_any_element()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use githalo::branch_ops::read_branches;
    use githalo::worktree::WorktreeId;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    #[test]
    fn short_windows_keep_repository_space_without_overwriting_preference() {
        assert_eq!(drawer_height(px(519.), 1., px(236.)), px(183.));
        assert_eq!(drawer_height(px(460.), 1., px(236.)), px(124.));
        assert_eq!(drawer_height(px(810.), 1., px(236.)), px(236.));
        assert_eq!(drawer_height(px(810.), 1., px(154.)), px(154.));
        assert!(drawer_height(px(610.), 1.3, px(236.)) < px(180.));
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(args)
            .output()
            .expect("git");
        assert!(output.status.success(), "git {:?} failed", args);
    }

    pub(in crate::ui) fn make_tree_repo() -> (tempfile::TempDir, BranchSnapshot) {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join("origin.git");
        let local = dir.path().join("repo");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&local).unwrap();
        git(&bare, &["init", "--bare", "--initial-branch=main"]);
        git(&local, &["init", "--initial-branch=main"]);
        git(&local, &["config", "user.name", "Tester"]);
        git(&local, &["config", "user.email", "tester@example.com"]);
        fs::write(local.join("a.txt"), "1\n").unwrap();
        git(&local, &["add", "a.txt"]);
        git(&local, &["commit", "-m", "init"]);
        git(&local, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&local, &["push", "-u", "origin", "main"]);

        for name in [
            "x-branch-1",
            "gitbutler/target",
            "xsh/dev",
            "dev",
            "release",
        ] {
            git(&local, &["branch", name]);
        }
        git(&local, &["push", "origin", "gitbutler/target"]);
        git(&local, &["push", "origin", "xsh/dev"]);
        git(&local, &["tag", "v1.0.0"]);
        git(&local, &["checkout", "x-branch-1"]);

        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: fs::canonicalize(&local).unwrap(),
            path_revision: 1,
        };
        let snap = read_branches(&target).expect("read_branches");
        (dir, snap)
    }

    #[test]
    fn tag_checks_require_an_expanded_section_in_the_viewport() {
        let (_dir, snap) = make_tree_repo();
        let build = |show_tags, collapsed| {
            TreeRows::build(
                &snap,
                &TreeBuildOptions {
                    query: "",
                    group_by_dir: true,
                    show_tags,
                    only_favorites: false,
                    favorites: &BTreeSet::new(),
                    collapsed,
                },
                None,
            )
        };
        let open = HashSet::new();
        let closed = HashSet::from(["section:tags".to_owned()]);
        let rows = build(true, &open);
        let heading = rows.positions["section:tags"];
        assert!(!rows.shows_tags(&(0..heading)));
        assert!(rows.shows_tags(&(heading..heading + 1)));
        assert!(rows.shows_tags(&(heading + 1..rows.len())));
        assert!(!build(true, &closed).shows_tags(&(0..rows.len())));
        assert!(!build(false, &open).shows_tags(&(0..rows.len())));
    }

    #[test]
    fn tree_groups_by_directory_and_prioritizes_current_and_favorites() {
        let (_dir, snap) = make_tree_repo();
        let mut favs = BTreeSet::new();
        favs.insert("refs/heads/main".to_owned());
        let collapsed = HashSet::new();

        let rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "",
                group_by_dir: true,
                show_tags: false,
                only_favorites: false,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );

        // Order in Local should be: current (x-branch-1), favorite (main), dirs (gitbutler, xsh), regular (dev, release)
        let local_items: Vec<&str> = rows
            .iter()
            .skip_while(
                |r| !matches!(r, BranchTreeRow::Section { key, .. } if key == "section:local"),
            )
            .skip(1)
            .take_while(|r| !matches!(r, BranchTreeRow::Section { .. }))
            .map(|r| match r {
                BranchTreeRow::Folder { label, .. } => label.as_str(),
                BranchTreeRow::LocalBranch { label, .. } => label.as_str(),
                _ => "",
            })
            .collect();

        assert_eq!(
            local_items,
            vec![
                "x-branch-1",
                "main",
                "gitbutler",
                "target",
                "xsh",
                "dev",
                "dev",
                "release"
            ]
        );

        // Tags hidden when show_tags is false and query is empty
        assert!(!rows.iter().any(|r| matches!(r, BranchTreeRow::Tag { .. })));
    }

    #[test]
    fn tree_search_auto_expands_collapsed_dirs_and_matches_tags() {
        let (_dir, snap) = make_tree_repo();
        let favs = BTreeSet::new();
        let mut collapsed = HashSet::new();
        collapsed.insert("section:local".to_owned());
        collapsed.insert("dir:local/gitbutler".to_owned());

        let rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "target",
                group_by_dir: true,
                show_tags: false,
                only_favorites: false,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );
        assert!(rows.iter().any(|r| matches!(
            r,
            BranchTreeRow::LocalBranch { full_name, .. } if full_name == "gitbutler/target"
        )));
        assert!(rows.iter().any(|r| matches!(
            r,
            BranchTreeRow::RemoteBranch { full_name, .. } if full_name == "origin/gitbutler/target"
        )));

        // Searching a tag reveals matching tag even when show_tags is false
        let tag_rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "v1.0",
                group_by_dir: true,
                show_tags: false,
                only_favorites: false,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );
        assert!(tag_rows.iter().any(|r| matches!(
            r,
            BranchTreeRow::Tag { full_name, .. } if full_name == "v1.0.0"
        )));
    }

    #[test]
    fn tree_only_favorites_filters_non_favorite_branches() {
        let (_dir, snap) = make_tree_repo();
        let mut favs = BTreeSet::new();
        favs.insert("refs/heads/main".to_owned());
        let collapsed = HashSet::new();

        let rows = build_branch_tree_rows(
            &snap,
            &TreeBuildOptions {
                query: "",
                group_by_dir: false,
                show_tags: false,
                only_favorites: true,
                favorites: &favs,
                collapsed: &collapsed,
            },
        );
        let local_names: Vec<&str> = rows
            .iter()
            .filter_map(|r| match r {
                BranchTreeRow::LocalBranch { full_name, .. } => Some(full_name.as_str()),
                _ => None,
            })
            .collect();
        // Keeps current branch (x-branch-1) + favorited branch (main)
        assert_eq!(local_names, vec!["x-branch-1", "main"]);
    }
}
