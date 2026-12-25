mod group_status;
mod multi;
mod order;
mod panel_highlight;
pub(super) use panel_highlight::PanelHighlight;

use order::{Edge, apply_group_repo_order, ordered_groups, sort_nested_children};

use githalo::branch_ops::RemoteOperation;
use githalo::i18n::is_zh;
use githalo::tr;
use githalo::tr_format;
use group_status::{Detail, GroupSummary, Inspection, StatusKind, repo_has_blocking_issue};
use std::cell::RefCell;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use githalo::workspace::{
    Action, BatchFetchProgress, ComparisonIssue, DailyAction, FileGitStatus, GroupId, GroupView,
    Panel, RepoRow, format_fetch_time,
};
use githalo::worktree::WorktreeId;
use gpui::{
    AnyElement, Context, Div, ExternalDragPayload, ExternalPaths, FileDragPaths, Focusable,
    FontWeight, MouseButton, Pixels, Render, Role, Window, div, prelude::*, px, rems, rgb,
    transparent_black,
};

use super::components::*;
use super::file_icons::{file_type_icon, folder_type_icon};
use super::file_viewer::{ProjectEntryFormKind, ProjectEntryMenuTarget};
use super::overlay::{MenuKind, PathOperation};
use super::{Confirm, DesktopView, PaletteDown, PaletteUp};

// Fits four single-digit badges with either set of tab labels at the default scale.
pub(super) const DEFAULT_SIDEBAR_MIN_WIDTH: f32 = 336.0;

const DEFAULT_NESTED_VISIBLE_LIMIT: usize = 10;
const AUTO_DIVERGED_NESTED_CAP: usize = 20;
const FILTERED_NESTED_VISIBLE_LIMIT: usize = 30;
const NESTED_EXPAND_STEP: usize = 30;

const SIDEBAR_PARENT_PL: f32 = 8.0;
const SIDEBAR_TOGGLE_BTN_W: f32 = 18.0;
const SIDEBAR_ICON_GAP: f32 = 4.0;
const SIDEBAR_TOP_ICON_X: f32 = SIDEBAR_PARENT_PL + SIDEBAR_TOGGLE_BTN_W + SIDEBAR_ICON_GAP; // 30.0
const SIDEBAR_NESTED_GUIDE_GAP: f32 = 6.0;
const SIDEBAR_FOLDER_INDENT: f32 = 14.0;

#[derive(Clone, Copy, Debug)]
struct SidebarTreeMetrics {
    top_icon_x: f32,
    #[cfg_attr(not(test), allow(dead_code))]
    top_text_x: f32,
    parent_branch_indent: f32,
    leaf_branch_indent: f32,
    nested_guide_x: f32,
    nested_row_pl: f32,
}

// Change row geometry only on resize or scale changes. New status counts
// must never cause the virtual list to switch between one and two lines.
fn stacked_repo_rows(width: Pixels, rem: Pixels) -> bool {
    width < rem * 19.
}

fn sidebar_tree_metrics(rem_px: f32, stacked: bool) -> SidebarTreeMetrics {
    if stacked {
        // Without the stack icon the child guide follows the disclosure.
        let guide = SIDEBAR_PARENT_PL + (SIDEBAR_TOGGLE_BTN_W - 1.) * 0.5;
        let indent = SIDEBAR_TOGGLE_BTN_W + SIDEBAR_ICON_GAP;
        return SidebarTreeMetrics {
            top_icon_x: SIDEBAR_PARENT_PL,
            top_text_x: SIDEBAR_PARENT_PL + indent,
            parent_branch_indent: indent,
            leaf_branch_indent: rem_px + SIDEBAR_ICON_GAP,
            nested_guide_x: guide.floor(),
            nested_row_pl: 12.,
        };
    }

    let icon_w = rem_px.max(10.0);
    let top_icon_x = SIDEBAR_TOP_ICON_X;
    let top_text_x = top_icon_x + icon_w + SIDEBAR_ICON_GAP;
    // 1px 竖直引导线居中落在父仓库图标正下方（100% 缩放下：30 + 8 - 0.5 -> 37px）
    let nested_guide_x = (top_icon_x + icon_w * 0.5 - 0.5).floor();
    let nested_row_x = nested_guide_x + 1.0 + SIDEBAR_NESTED_GUIDE_GAP;
    // 让子仓库图标精确对齐父仓库标题左缘（100% 缩放下：44 + 6 = 50px，相对父仓图标右移 20px）
    let nested_row_pl = (top_text_x - nested_row_x).max(4.0);
    SidebarTreeMetrics {
        top_icon_x,
        top_text_x,
        parent_branch_indent: top_text_x - SIDEBAR_PARENT_PL,
        leaf_branch_indent: top_text_x - top_icon_x,
        nested_guide_x,
        nested_row_pl,
    }
}

/// 虚拟列表中的嵌套行外壳：用外层 padding 替代在列表根元素上会被忽略的 margin，
/// 并将引导竖线稳定锚定到父仓库图标正下方。
fn nested_tree_row_shell(
    metrics: SidebarTreeMetrics,
    bottom_pad: Pixels,
    content: impl IntoElement,
) -> Div {
    let mut outer = div().w_full().min_w_0().pl(px(metrics.nested_guide_x));
    if bottom_pad > px(0.) {
        outer = outer.pb(bottom_pad);
    }
    outer.child(
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .pl(px(SIDEBAR_NESTED_GUIDE_GAP))
            .border_l_1()
            .border_color(rgb(theme().border_strong))
            .child(content),
    )
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum RepoFilterMode {
    #[default]
    All,
    Dirty,
    Diverged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SidebarRow {
    GroupHeader {
        group_id: Option<GroupId>,
        group_index: usize,
        visible_member_count: usize,
        total_member_count: usize,
        filtering: bool,
        expanded: bool,
        has_members: bool,
    },
    /// First-level folder heading inside a group imported from a container directory.
    FolderHeader {
        group: GroupId,
        name: String,
        count: usize,
        filtering: bool,
        expanded: bool,
    },
    Repo {
        detail: Option<Detail>,
        id: WorktreeId,
        group: Option<GroupId>,
        nested_parent: Option<WorktreeId>,
        selected: bool,
        nested_total: usize,
        nested_diverged: usize,
        nested_dirty: usize,
        nested_expanded: bool,
        matched_self: bool,
        filtered_child_matches: usize,
        filter_mode: RepoFilterMode,
        filtering: bool,
    },
    ScanningNested {
        parent_id: WorktreeId,
        group: Option<GroupId>,
    },
    DiscoveredNested {
        parent_id: WorktreeId,
        group: Option<GroupId>,
        count: usize,
    },
    NestedControls {
        parent_id: WorktreeId,
        group: Option<GroupId>,
        total_children: usize,
        default_limit: usize,
        current_limit: usize,
        remaining: usize,
        is_expanded_beyond_default: bool,
    },
    BackgroundDirtyScanning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SidebarCacheKey {
    inspection: Option<Inspection>,
    board_version: u64,
    selected: Option<WorktreeId>,
    preferred_group: Option<Option<GroupId>>,
    query: String,
    filter_mode: RepoFilterMode,
    background_dirty_scanning: bool,
    nested_limits_version: u64,
    repo_order_version: u64,
}

#[derive(Default)]
struct ProjectTreeCache {
    tree_version: u64,
    pending_ignore_rows: Option<std::ops::Range<usize>>,
}

#[derive(Default)]
pub(super) struct SidebarBoardCache {
    key: Option<SidebarCacheKey>,
    rows: Vec<SidebarRow>,
    // Header and menu share the same filtered targets without growing every list row.
    summaries: std::collections::HashMap<Option<GroupId>, GroupSummary>,
    inspection: Option<Inspection>,
    pub(super) total_repos: usize,
    pub(super) top_level_repos: usize,
    pub(super) nested_repos: usize,
    pub(super) diverged_repos: usize,
    pub(super) dirty_repos: usize,
    pub(super) dirty_has_conflicts: bool,
    pub(super) actionable_repos: usize,
    pub(super) unscanned_dirty_repos: usize,
    pub(super) matched_repo_count: usize,
    pub(super) filtered_empty: bool,
    pub(super) has_query: bool,
    project_tree_cache: RefCell<ProjectTreeCache>,
    search: RepoSearch,
}

// Keep the keyboard cursor independent of the active worktree. Header rows,
// container-only parents and pagination controls are not actionable matches.
#[derive(Default)]
struct RepoSearch {
    hits: Vec<(usize, WorktreeId, Option<GroupId>)>,
    cursor: usize,
}

impl RepoSearch {
    fn rebuild(&mut self, rows: &[SidebarRow], reset: bool) {
        let previous = self.current();
        self.hits.clear();
        self.cursor = 0;
        for (ix, row) in rows.iter().enumerate() {
            if let SidebarRow::Repo {
                id,
                group,
                matched_self: true,
                ..
            } = *row
            {
                if !reset && previous.is_some_and(|(_, old, g)| old == id && g == group) {
                    self.cursor = self.hits.len();
                }
                self.hits.push((ix, id, group));
            }
        }
    }

    fn current(&self) -> Option<(usize, WorktreeId, Option<GroupId>)> {
        self.hits.get(self.cursor).copied()
    }

    fn step(&mut self, down: bool) -> Option<usize> {
        let n = self.hits.len();
        if n == 0 {
            return None;
        }
        self.cursor = if down {
            (self.cursor + 1) % n
        } else {
            (self.cursor + n - 1) % n
        };
        Some(self.hits[self.cursor].0)
    }
}

struct RepoFilter {
    tokens: Vec<String>,
    mode: RepoFilterMode,
}

impl RepoFilter {
    fn new(raw_query: &str, mode: RepoFilterMode) -> Self {
        let tokens = raw_query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        Self { tokens, mode }
    }

    fn is_active(&self) -> bool {
        !self.tokens.is_empty() || self.mode != RepoFilterMode::All
    }

    fn has_query(&self) -> bool {
        !self.tokens.is_empty()
    }

    fn matches(&self, repo: &RepoRow) -> bool {
        match self.mode {
            RepoFilterMode::All => {}
            RepoFilterMode::Dirty => {
                if !repo_is_dirty(repo) {
                    return false;
                }
            }
            RepoFilterMode::Diverged => {
                if !repo_is_live_diverged(repo) {
                    return false;
                }
            }
        }
        repo_matches_tokens(repo, &self.tokens)
    }
}

fn repo_is_diverged(repo: &RepoRow) -> bool {
    repo.repository_counts()
        .is_some_and(|counts| counts.behind > 0 || counts.ahead > 0)
}

fn repo_is_live_diverged(repo: &RepoRow) -> bool {
    !repo.branch_counts_stale() && repo_is_diverged(repo)
}

fn repo_is_dirty(repo: &RepoRow) -> bool {
    repo.local_changes.is_some_and(|c| c.files > 0)
}

/// 仓库是否存在需要用户关注的活跃状态（待推送/待拉取，或有未提交本地改动）。
fn repo_is_actionable(repo: &RepoRow) -> bool {
    repo_is_diverged(repo) || repo_is_dirty(repo)
}

fn repo_matches_tokens(repo: &RepoRow, tokens: &[String]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    tokens
        .iter()
        .all(|token| repo.name_lower.contains(token) || repo.path_lower.contains(token))
}

fn group_order_key(group: Option<GroupId>) -> i64 {
    group.map_or(0, GroupId::get)
}

/// 为同一仓库在不同分组/嵌套层级中生成无冲突的稳定元素键，避免 GPUI ElementId 冲突。
fn scoped_repo_element_key(group: Option<GroupId>, id: WorktreeId, nested: bool) -> usize {
    let g = (group_order_key(group) as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let r = (id.get() as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((g ^ r.rotate_left(17)) ^ u64::from(nested)) as usize
}

/// Picks the visible slice of sorted nested children according to `limit`, ensuring the
/// currently selected child stays visible even if it falls beyond the initial fold cutoff.
fn select_visible_nested_children<'a>(
    sorted: &[&'a RepoRow],
    limit: usize,
    selected: Option<WorktreeId>,
) -> Vec<&'a RepoRow> {
    if sorted.len() <= limit {
        return sorted.to_vec();
    }
    let mut visible: Vec<&'a RepoRow> = sorted.iter().take(limit).copied().collect();
    if let Some(selected_id) = selected
        && !visible.iter().any(|repo| repo.target.id == selected_id)
        && let Some(selected_repo) = sorted.iter().copied().find(|r| r.target.id == selected_id)
    {
        if !visible.is_empty() {
            visible.pop();
        }
        visible.push(selected_repo);
    }
    visible
}

#[derive(Clone)]
struct DraggedGroup {
    id: GroupId,
    name: String,
}

#[derive(Clone)]
struct DraggedRepo {
    verified_dir: bool,
    id: WorktreeId,
    from: Option<GroupId>,
    nested_parent: Option<WorktreeId>,
    name: String,
    path: PathBuf,
}

fn outbound_repo_drag_payload(path: &Path, verified_dir: bool) -> Option<ExternalDragPayload> {
    if !verified_dir {
        return None;
    }
    Some(ExternalDragPayload::Files(FileDragPaths::new([(
        path.to_path_buf(),
        true,
    )])))
}

struct DragRepoBadge(String, gpui::Point<Pixels>);

impl Render for DragRepoBadge {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        // GPUI anchors the drag view at the source row's origin. Offset the
        // label past the pointer so neither the target name nor its edge is hidden.
        div().pl(self.1.x + px(18.)).pt(self.1.y + px(14.)).child(
            div()
                .max_w(px(240.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(6.))
                .bg(rgb(theme().brand_bg))
                .border_1()
                .border_color(rgb(theme().brand))
                .text_size(px(12.))
                .text_color(rgb(theme().text))
                .child(elide(self.0.clone())),
        )
    }
}

#[derive(Clone, Copy)]
struct TabBadgeStyle {
    bg: u32,
    active_bg: u32,
    fg: u32,
    dot: u32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct SidebarBadgeCounts {
    pub(super) diverged_repos: usize,
    pub(super) dirty_repos: usize,
    pub(super) actionable_repos: usize,
    pub(super) commit_files: usize,
    commit_split: Option<(usize, usize)>,
    pub(super) commit_conflicts: bool,
    pub(super) worktree_linked: usize,
    pub(super) worktree_prunable: usize,
    pub(super) stash_entries: usize,
    pub(super) shelf_entries: usize,
}

fn format_badge_count(count: usize) -> String {
    if count > 99 {
        "99+".to_owned()
    } else {
        count.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BatchHeaderLayout {
    Full,
    Compact,
    Counter,
}

fn batch_header_layout(
    width: Pixels,
    scale: f32,
    drawer_button: bool,
    total: usize,
) -> BatchHeaderLayout {
    // Budget the toolbar padding, button gaps and 1.5 rem actions first.
    // Use the total for both halves of the counter so 9 → 10 cannot move Cancel.
    let buttons = if drawer_button { 5. } else { 4. };
    let available = (f32::from(width) - 16. - buttons * 3.) / scale - buttons * 24.;
    let digits = total.max(1).ilog10() + 1;
    let remaining = available - (16. * digits as f32 + 6.);
    if remaining >= 160. {
        BatchHeaderLayout::Full
    } else if remaining >= 94. {
        BatchHeaderLayout::Compact
    } else {
        BatchHeaderLayout::Counter
    }
}

const TAB_BADGE_GAP: f32 = 2.5;
const TAB_BADGE_DOT_WIDTH: f32 = 5.5;
const TAB_BADGE_MAX_WIDTH: f32 = 25.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct TabLayoutMode {
    tight: bool,
    number_slot: Option<f32>,
}

impl TabLayoutMode {
    fn badge_slot_width(self) -> f32 {
        self.number_slot.unwrap_or(TAB_BADGE_DOT_WIDTH)
    }

    fn fits_count(self, count: usize) -> bool {
        self.number_slot
            .is_some_and(|width| width >= numeric_badge_width(count))
    }
}

fn numeric_badge_width(count: usize) -> f32 {
    match count {
        0..=9 => 14.0,
        10..=99 => 19.0,
        _ => TAB_BADGE_MAX_WIDTH,
    }
}

fn sidebar_tab_layout_mode(width_px: f32, scale: f32, zh: bool) -> TabLayoutMode {
    let w = width_px / scale.max(0.5);
    let labels = if zh { 156.0 } else { 168.0 };
    let frame_and_labels = 28.0 + labels + 36.0;
    // Reserve one equal slot for each tab, even when its count is zero.
    let number_slot = (w - frame_and_labels - 18.0) / 4.0 - TAB_BADGE_GAP;
    TabLayoutMode {
        tight: w < frame_and_labels + 12.0 + 4.0 * 8.5,
        number_slot: (number_slot >= 18.5).then_some(number_slot.min(TAB_BADGE_MAX_WIDTH)),
    }
}

fn tab_badge(
    count: usize,
    active: bool,
    layout: TabLayoutMode,
    scale: f32,
    style: TabBadgeStyle,
) -> Div {
    let slot = div()
        .w(px(layout.badge_slot_width() * scale))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();
    if count == 0 {
        return slot;
    }

    let badge = if !layout.fits_count(count) {
        div()
            .size(px(TAB_BADGE_DOT_WIDTH * scale))
            .flex_shrink_0()
            .rounded(px(999.))
            .bg(rgb(style.dot))
    } else {
        div()
            .flex_shrink_0()
            .w(px(numeric_badge_width(count) * scale))
            .py(px(0.5))
            .rounded(px(999.))
            .bg(rgb(if active { style.active_bg } else { style.bg }))
            .flex()
            .items_center()
            .justify_center()
            .text_size(rems(0.625))
            .line_height(rems(0.875))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(style.fg))
            .child(format_badge_count(count))
    };
    slot.child(badge)
}

impl DesktopView {
    pub(super) fn sync_sidebar_board_cache(&mut self, cx: &Context<Self>) {
        let raw_query = self.repo_filter.read(cx).text().to_owned();
        let mut next_key = SidebarCacheKey {
            inspection: self.sidebar_board_cache.inspection,
            board_version: self.workspace.board_version,
            selected: self.workspace.selected,
            preferred_group: self.preferred_group,
            query: raw_query,
            filter_mode: self.repo_filter_mode,
            background_dirty_scanning: self.workspace.is_background_dirty_scanning(),
            nested_limits_version: self.nested_limits_version,
            repo_order_version: self.repo_order_version,
        };
        if self.sidebar_board_cache.key.as_ref() == Some(&next_key) {
            return;
        }
        let filter_changed = self.sidebar_board_cache.key.as_ref().is_none_or(|prev| {
            prev.query != next_key.query || prev.filter_mode != next_key.filter_mode
        });

        if filter_changed {
            next_key.inspection = None;
        }
        let mut inspected_row = None;
        let total_repos = self.workspace.repos.len();
        let mut is_nested_child = vec![false; total_repos];
        for nested in self.workspace.nested.values() {
            for &child_id in &nested.children {
                if let Ok(idx) = self
                    .workspace
                    .repos
                    .binary_search_by_key(&child_id, |r| r.target.id)
                {
                    is_nested_child[idx] = true;
                }
            }
        }

        let selected = self.workspace.selected;
        let mut top_level_repos = 0usize;
        let mut nested_repos = 0usize;
        let mut diverged_repos = 0usize;
        let mut dirty_repos = 0usize;
        let mut dirty_has_conflicts = false;
        let mut actionable_repos = 0usize;
        let mut unscanned_dirty_repos = 0usize;
        for (idx, r) in self.workspace.repos.iter().enumerate() {
            let is_nested = is_nested_child[idx];
            if is_nested {
                nested_repos += 1;
            } else {
                top_level_repos += 1;
            }
            let is_live_diverged = repo_is_live_diverged(r);
            let is_dirty = repo_is_dirty(r);
            if is_live_diverged {
                diverged_repos += 1;
            }
            if is_dirty {
                dirty_repos += 1;
                if r.local_changes.is_some_and(|c| c.has_conflicts) {
                    dirty_has_conflicts = true;
                }
            }
            if is_live_diverged || is_dirty {
                actionable_repos += 1;
            }
            if Some(r.target.id) != selected && r.is_dirty_unscanned() {
                unscanned_dirty_repos += 1;
            }
        }

        let filter = RepoFilter::new(&next_key.query, next_key.filter_mode);
        let filtering = filter.is_active();
        let has_query = filter.has_query();

        // Precompute per-repo match flags once so nested parents & groups never scan tokens 3x.
        let matched_flags: Vec<bool> = if filtering {
            self.workspace
                .repos
                .iter()
                .map(|repo| filter.matches(repo))
                .collect()
        } else {
            Vec::new()
        };
        let matched_repo_count = if filtering {
            matched_flags.iter().filter(|&&m| m).count()
        } else {
            total_repos
        };
        let repo_matches = |id: WorktreeId| -> bool {
            if !filtering {
                return true;
            }
            self.workspace
                .repos
                .binary_search_by_key(&id, |r| r.target.id)
                .ok()
                .is_some_and(|idx| matched_flags[idx])
        };

        let groups = ordered_groups(&self.workspace.groups, &self.sidebar_group_order);
        let visible_group = selected.and_then(|id| {
            let mut expanded = groups.iter().map(|&(_, g)| g).filter(|group| {
                (filtering
                    || group.expanded
                    || next_key
                        .inspection
                        .is_some_and(|s| s.group == group.id && s.target == id))
                    && (group.members.contains(&id)
                        || group.members.iter().any(|member| {
                            self.workspace.nested.get(member).is_some_and(|n| {
                                (filtering || n.expanded) && n.children.contains(&id)
                            })
                        }))
            });
            let first = expanded.clone().next().map(|group| group.id);
            self.preferred_group
                .filter(|preferred| expanded.any(|group| group.id == *preferred))
                .or(first)
        });

        let mut rows = Vec::with_capacity(self.workspace.groups.len() * 4 + 16);
        self.sidebar_board_cache.summaries.clear();

        for (group_index, group) in groups {
            if group.id.is_none() && group.members.is_empty() {
                continue;
            }
            let mut visible_members: Vec<WorktreeId> = if !filtering {
                group.members.clone()
            } else {
                group
                    .members
                    .iter()
                    .copied()
                    .filter(|&member_id| {
                        repo_matches(member_id)
                            || self.workspace.nested.get(&member_id).is_some_and(|nested| {
                                nested
                                    .children
                                    .iter()
                                    .any(|&child_id| repo_matches(child_id))
                            })
                    })
                    .collect()
            };
            apply_group_repo_order(
                &mut visible_members,
                self.group_repo_order
                    .get(&group_order_key(group.id))
                    .map(Vec::as_slice),
            );
            if filtering && visible_members.is_empty() {
                continue;
            }

            // Count each matching worktree once, including collapsed children.
            let mut summary = GroupSummary::default();
            let mut counted = std::collections::HashSet::new();
            for &id in &visible_members {
                let children = self
                    .workspace
                    .nested
                    .get(&id)
                    .into_iter()
                    .flat_map(|n| &n.children);
                for &target in std::iter::once(&id).chain(children) {
                    if (!filtering || repo_matches(target))
                        && counted.insert(target)
                        && let Some(repo) = self.workspace.repo(target)
                    {
                        summary.add(repo);
                    }
                }
            }
            let total_member_count = if filtering {
                group
                    .members
                    .iter()
                    .flat_map(|id| {
                        let children = self
                            .workspace
                            .nested
                            .get(id)
                            .into_iter()
                            .flat_map(|n| &n.children);
                        std::iter::once(id).chain(children)
                    })
                    .collect::<std::collections::HashSet<_>>()
                    .len()
            } else {
                counted.len()
            };
            let inspection = next_key
                .inspection
                .filter(|request| request.group == group.id)
                .and_then(|request| summary.detail(request));
            let expanded = filtering || group.expanded || inspection.is_some();
            self.sidebar_board_cache.summaries.insert(group.id, summary);
            rows.push(SidebarRow::GroupHeader {
                group_id: group.id,
                group_index,
                visible_member_count: counted.len(),
                total_member_count,
                filtering,
                expanded,
                has_members: !group.members.is_empty(),
            });

            if !expanded {
                continue;
            }

            // Direct children come first, then one heading per folder in name order.
            // The registry already indexed folder membership. Bucket once
            // per board version, preserving the manual order within a folder.
            let mut folder_starts = std::collections::BTreeMap::new();
            if group
                .id
                .is_some_and(|g| self.workspace.group_containers.contains_key(&g))
            {
                let mut buckets = std::collections::BTreeMap::<&str, Vec<WorktreeId>>::new();
                visible_members.retain(|&id| {
                    if let Some(name) = self.workspace.group_folder(group.id, id) {
                        buckets.entry(name).or_default().push(id);
                        false
                    } else {
                        true
                    }
                });
                for (name, items) in buckets {
                    folder_starts.insert(visible_members.len(), (name, items.len()));
                    visible_members.extend(items);
                }
            }
            let mut folder_expanded = true;
            for (idx, member_id) in visible_members.into_iter().enumerate() {
                if let Some(&(name, count)) = folder_starts.get(&idx)
                    && let Some(group_id) = group.id
                {
                    folder_expanded = filtering
                        || self.workspace.folder_visible(group_id, member_id)
                        || inspection.is_some_and(|d| {
                            self.workspace.group_folder(group.id, d.inspection.target) == Some(name)
                        });
                    rows.push(SidebarRow::FolderHeader {
                        group: group_id,
                        name: name.to_owned(),
                        count,
                        filtering,
                        expanded: folder_expanded,
                    });
                }
                if !folder_expanded {
                    continue;
                }
                let Some(repo) = self.workspace.repo(member_id) else {
                    continue;
                };
                let nested = self
                    .workspace
                    .nested
                    .get(&member_id)
                    .filter(|n| !n.children.is_empty());
                let (nested_total, nested_diverged, nested_dirty, nested_expanded_raw) =
                    match nested {
                        Some(n) => {
                            let mut diverged = 0usize;
                            let mut dirty = 0usize;
                            for &child_id in &n.children {
                                if let Some(child) = self.workspace.repo(child_id) {
                                    if repo_is_live_diverged(child) {
                                        diverged += 1;
                                    }
                                    if repo_is_dirty(child) {
                                        dirty += 1;
                                    }
                                }
                            }
                            (n.children.len(), diverged, dirty, n.expanded)
                        }
                        None => (0, 0, 0, false),
                    };

                let all_children: Vec<&RepoRow> = nested
                    .map(|n| {
                        n.children
                            .iter()
                            .filter_map(|&child_id| self.workspace.repo(child_id))
                            .collect()
                    })
                    .unwrap_or_default();
                let matched_children: Vec<&RepoRow> = if filtering && nested.is_some() {
                    all_children
                        .iter()
                        .copied()
                        .filter(|child| repo_matches(child.target.id))
                        .collect()
                } else {
                    Vec::new()
                };
                let show_filtered_children = filtering && !matched_children.is_empty();
                let inspected_child = inspection
                    .map(|d| d.inspection.target)
                    .filter(|target| nested.is_some_and(|n| n.children.contains(target)));
                let should_show_children = nested.is_some()
                    && (show_filtered_children || nested_expanded_raw || inspected_child.is_some());
                let matched_self = repo_matches(member_id);
                let filtered_child_matches = matched_children.len();

                let row_selected =
                    self.workspace.selected == Some(member_id) && visible_group == Some(group.id);
                let detail = inspection.filter(|d| d.inspection.target == member_id);
                if detail.is_some() {
                    inspected_row = Some(rows.len());
                }
                rows.push(SidebarRow::Repo {
                    detail,
                    id: repo.target.id,
                    group: group.id,
                    nested_parent: None,
                    selected: row_selected,
                    nested_total,
                    nested_diverged,
                    nested_dirty,
                    nested_expanded: should_show_children,
                    matched_self,
                    filtered_child_matches,
                    filter_mode: next_key.filter_mode,
                    filtering,
                });

                if self.workspace.scanning_nested.contains(&member_id) {
                    rows.push(SidebarRow::ScanningNested {
                        parent_id: member_id,
                        group: group.id,
                    });
                } else if let Some(found) = self
                    .workspace
                    .discovered_nested
                    .get(&member_id)
                    .filter(|d| !d.is_empty())
                {
                    rows.push(SidebarRow::DiscoveredNested {
                        parent_id: member_id,
                        group: group.id,
                        count: found.len(),
                    });
                }

                if should_show_children {
                    let mut sorted_children = if show_filtered_children {
                        matched_children
                    } else {
                        all_children
                    };
                    let custom_order = self
                        .nested_repo_order
                        .get(&member_id.get())
                        .map(Vec::as_slice);
                    let promoted = sort_nested_children(
                        &mut sorted_children,
                        custom_order,
                        Some((&self.nested_order_holds, member_id.get())),
                        self.prioritize_changed_children,
                    );
                    let total_children = sorted_children.len();
                    let default_limit = if show_filtered_children {
                        FILTERED_NESTED_VISIBLE_LIMIT
                    } else {
                        DEFAULT_NESTED_VISIBLE_LIMIT.max(promoted.min(AUTO_DIVERGED_NESTED_CAP))
                    };
                    let current_limit = self
                        .nested_visible_limits
                        .get(&member_id)
                        .copied()
                        .map_or(default_limit, |saved| saved.max(default_limit));
                    let visible_children = select_visible_nested_children(
                        &sorted_children,
                        current_limit,
                        inspected_child.or(self.workspace.selected),
                    );
                    let remaining = total_children.saturating_sub(visible_children.len());
                    let is_expanded_beyond_default =
                        total_children > default_limit && current_limit > default_limit;

                    for child in visible_children {
                        let child_id = child.target.id;
                        let child_selected = self.workspace.selected == Some(child_id)
                            && visible_group == Some(group.id);
                        let detail = inspection.filter(|d| d.inspection.target == child_id);
                        if detail.is_some() {
                            inspected_row = Some(rows.len());
                        }
                        rows.push(SidebarRow::Repo {
                            detail,
                            id: child_id,
                            group: group.id,
                            nested_parent: Some(member_id),
                            selected: child_selected,
                            nested_total: 0,
                            nested_diverged: 0,
                            nested_dirty: 0,
                            nested_expanded: false,
                            matched_self: repo_matches(child_id),
                            filtered_child_matches: 0,
                            filter_mode: next_key.filter_mode,
                            filtering,
                        });
                    }

                    if remaining > 0 || is_expanded_beyond_default {
                        rows.push(SidebarRow::NestedControls {
                            parent_id: member_id,
                            group: group.id,
                            total_children,
                            default_limit,
                            current_limit,
                            remaining,
                            is_expanded_beyond_default,
                        });
                    }
                }
            }
        }

        if next_key.filter_mode == RepoFilterMode::Dirty
            && !self.sidebar_board_cache.summaries.is_empty()
            && next_key.background_dirty_scanning
        {
            rows.push(SidebarRow::BackgroundDirtyScanning);
        }

        let old_rows = &self.sidebar_board_cache.rows;
        // Check the previous measurements before splicing. Keep the header
        // and pointer stationary when the row and its explanation already fit.
        let reveal = inspected_row.filter(|&ix| {
            if self
                .sidebar_board_cache
                .key
                .as_ref()
                .and_then(|key| key.inspection)
                == next_key.inspection
            {
                return false;
            }
            let viewport = self.sidebar_list_state.viewport_bounds();
            let message_height = px(next_key.inspection.map_or(0., |i| i.extra_height() + 10.)
                * self.ui_scale as f32
                / 100.);
            let same_repo = matches!((old_rows.get(ix), next_key.inspection),
                (Some(SidebarRow::Repo { id, group, .. }), Some(s))
                    if *id == s.target && *group == s.group);
            !same_repo
                || !self
                    .sidebar_list_state
                    .bounds_for_item(ix)
                    .is_some_and(|bounds| {
                        bounds.top() >= viewport.top()
                            && bounds.bottom() + message_height <= viewport.bottom()
                    })
        });
        let old_len = old_rows.len();
        let new_len = rows.len();
        if filter_changed {
            self.sidebar_list_state.reset(new_len);
        } else if old_len != new_len || !sidebar_row_shapes_match(old_rows, &rows) {
            // Splice only the changed middle span so expanding/collapsing preserves scroll offset.
            let mut prefix = 0usize;
            let min_len = old_len.min(new_len);
            while prefix < min_len && sidebar_row_same_slot(&old_rows[prefix], &rows[prefix]) {
                prefix += 1;
            }
            let mut suffix = 0usize;
            while suffix < (min_len - prefix)
                && sidebar_row_same_slot(
                    &old_rows[old_len - 1 - suffix],
                    &rows[new_len - 1 - suffix],
                )
            {
                suffix += 1;
            }
            // A splice that includes the viewport start resets it to the first
            // changed row. Keep the visible slot and fractional offset on reorders.
            let keep_position = self
                .sidebar_board_cache
                .key
                .as_ref()
                .is_some_and(|previous| previous.repo_order_version != next_key.repo_order_version);
            let scroll = self.sidebar_list_state.logical_scroll_top();
            self.sidebar_list_state
                .splice(prefix..(old_len - suffix), new_len - prefix - suffix);
            if keep_position
                && (prefix..old_len - suffix).contains(&scroll.item_ix)
                && scroll.item_ix < new_len
            {
                self.sidebar_list_state.scroll_to(scroll);
            }
        }

        if has_query {
            self.sidebar_board_cache
                .search
                .rebuild(&rows, filter_changed);
        } else {
            if self.sidebar_board_cache.has_query
                && let Some(ix) = rows
                    .iter()
                    .position(|row| matches!(row, SidebarRow::Repo { selected: true, .. }))
            {
                // reset() drops measured row sizes. Anchor by index instead of
                // trying to reveal the new row using stale pixel bounds.
                self.sidebar_list_state.scroll_to(gpui::ListOffset {
                    item_ix: ix.saturating_sub(1),
                    offset_in_item: px(0.),
                });
            }
            self.sidebar_board_cache.search.hits.clear();
        }
        if let Some(ix) = reveal {
            let show_header = ix > 0
                && matches!(
                    rows[ix - 1],
                    SidebarRow::GroupHeader { .. } | SidebarRow::FolderHeader { .. }
                )
                && self.sidebar_list_state.viewport_bounds().size.height
                    >= px(165. * self.ui_scale as f32 / 100.);
            self.sidebar_list_state.scroll_to(gpui::ListOffset {
                item_ix: if show_header { ix - 1 } else { ix },
                offset_in_item: px(0.),
            });
        }
        if inspected_row.is_none() {
            // Filters, removal, or a successful comparison can invalidate the target.
            next_key.inspection = None;
        }
        self.sidebar_board_cache.inspection = next_key.inspection;
        self.sidebar_board_cache.key = Some(next_key);
        self.sidebar_board_cache.rows = rows;
        self.sidebar_board_cache.total_repos = total_repos;
        self.sidebar_board_cache.top_level_repos = top_level_repos;
        self.sidebar_board_cache.nested_repos = nested_repos;
        self.sidebar_board_cache.diverged_repos = diverged_repos;
        self.sidebar_board_cache.dirty_repos = dirty_repos;
        self.sidebar_board_cache.dirty_has_conflicts = dirty_has_conflicts;
        self.sidebar_board_cache.actionable_repos = actionable_repos;
        self.sidebar_board_cache.unscanned_dirty_repos = unscanned_dirty_repos;
        self.sidebar_board_cache.matched_repo_count = matched_repo_count;
        self.sidebar_board_cache.filtered_empty =
            filtering && self.sidebar_board_cache.summaries.is_empty() && total_repos > 0;
        self.sidebar_board_cache.has_query = has_query;
    }

    /// Read the already laid-out viewport once per return, never from render.
    pub(super) fn visible_sidebar_repositories(&self) -> Vec<WorktreeId> {
        let mut ids = Vec::new();
        if !self.sidebar_visible && !self.repo_tabs.drawer {
            return ids;
        }
        let list = &self.sidebar_list_state;
        let viewport = list.viewport_bounds();
        let start = list.logical_scroll_top().item_ix;
        for (ix, row) in self.sidebar_board_cache.rows.iter().enumerate().skip(start) {
            let Some(bounds) = list.bounds_for_item(ix) else {
                break;
            };
            if bounds.top() >= viewport.bottom() {
                break;
            }
            if let SidebarRow::Repo { id, .. } = row {
                ids.push(*id);
            }
        }
        ids
    }

    pub(super) fn sidebar_badge_counts(&self) -> SidebarBadgeCounts {
        let diverged_repos = self.sidebar_board_cache.diverged_repos;
        let dirty_repos = self.sidebar_board_cache.dirty_repos;
        let actionable_repos = self.sidebar_board_cache.actionable_repos;

        let indicators = self.workspace.tab_indicators();
        let changes = indicators.changes.unwrap_or_default();
        SidebarBadgeCounts {
            diverged_repos,
            dirty_repos,
            actionable_repos,
            commit_files: changes.files,
            commit_conflicts: changes.has_conflicts,
            commit_split: indicators.staged_and_unstaged,
            worktree_linked: indicators.linked,
            worktree_prunable: indicators.prunable,
            stash_entries: indicators.stash.unwrap_or_default(),
            shelf_entries: indicators.shelf.unwrap_or_default(),
        }
    }

    pub(super) fn local_bar(
        &self,
        width: Pixels,
        counts: SidebarBadgeCounts,
        cx: &mut Context<Self>,
    ) -> Div {
        let panel = self.workspace.panel;
        let scale = self.ui_scale as f32 / 100.;
        let stash_total = counts.stash_entries.saturating_add(counts.shelf_entries);
        let compact = width < px(840. * scale);
        let layout =
            sidebar_tab_layout_mode(if compact { 240. } else { 360. } * scale, scale, is_zh());
        let tight = layout.tight;
        let commit_tip = (counts.commit_files > 0).then(|| {
            let Some((staged, unstaged)) = counts.commit_split else {
                let files = counts.commit_files;
                return if counts.commit_conflicts {
                    tr_format!(SidebarLocalChangeConflictsClickOpenCommit, files)
                } else {
                    tr_format!(SidebarLocalChangeClickOpenCommit, files)
                };
            };
            let mut text = tr_format!(
                SidebarPendingChangeStagedUnstaged,
                commit_files = counts.commit_files,
                commit_staged = staged,
                commit_unstaged = unstaged
            );
            if counts.commit_conflicts {
                text.push_str(tr!(SIDEBAR_UNRESOLVED_CONFLICTS));
            }
            text
        });
        let worktree_tip = (counts.worktree_linked > 0).then(|| {
            if counts.worktree_prunable > 0 {
                tr_format!(
                    SidebarLinkedWorktreesStaleReadyPrune,
                    worktree_linked = counts.worktree_linked,
                    worktree_prunable = counts.worktree_prunable
                )
            } else {
                tr_format!(
                    SidebarLinkedWorktreesRepository,
                    worktree_linked = counts.worktree_linked
                )
            }
        });
        let stash_tip = (stash_total > 0).then(|| {
            tr_format!(
                SidebarStashShelfCounts,
                stash_entries = counts.stash_entries,
                shelf_entries = counts.shelf_entries
            )
        });

        let t = theme();
        let repos_badge_style = TabBadgeStyle {
            bg: t.brand_bg,
            active_bg: t.badge_repos_active_bg,
            fg: t.brand_text,
            dot: t.brand,
        };
        let commit_badge_style = if counts.commit_conflicts {
            TabBadgeStyle {
                bg: t.danger_bg,
                active_bg: t.badge_conflict_active_bg,
                fg: t.error,
                dot: t.error,
            }
        } else {
            TabBadgeStyle {
                bg: t.accent_bg,
                active_bg: t.badge_commit_active_bg,
                fg: t.link,
                dot: t.link,
            }
        };
        let worktree_badge_style = TabBadgeStyle {
            bg: t.remote_bg,
            active_bg: t.badge_shelf_active_bg,
            fg: t.remote_text,
            dot: t.remote_text,
        };
        let stash_badge_style = TabBadgeStyle {
            bg: t.warn_bg,
            active_bg: t.badge_stash_active_bg,
            fg: t.warning,
            dot: t.warning,
        };

        let seg_tab = |id: &'static str,
                       label: &'static str,
                       target: Panel,
                       badge_count: usize,
                       badge_style: TabBadgeStyle,
                       tip: Option<String>| {
            let active = target == panel;
            // Center a label without a count in exactly the same slot it will
            // occupy after the background indicator arrives.
            let counted = matches!(target, Panel::Commit | Panel::Worktrees | Panel::Stash);
            let padding = if tight { 0.32 } else { 0.58 };
            let extra = if counted && badge_count == 0 {
                (layout.badge_slot_width() * scale + TAB_BADGE_GAP) * 0.5
            } else {
                0.
            };
            (
                target,
                div()
                    .id(id)
                    .role(Role::Tab)
                    .aria_label(label)
                    .aria_selected(active)
                    .tab_index(0)
                    .when(tight, |t| t.min_w_0().flex_shrink(1.))
                    .when(!tight, |t| t.flex_shrink_0())
                    .h(rems(2.45))
                    .px(px(padding * 16. * scale + extra))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(TAB_BADGE_GAP))
                    .text_color(rgb(if active {
                        theme().brand_text
                    } else {
                        theme().muted
                    }))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(move |s| {
                        s.text_color(rgb(if active {
                            theme().brand_text
                        } else {
                            theme().text
                        }))
                    })
                    .focus_visible(|s| s.text_color(rgb(theme().brand_text)).underline())
                    .when_some(tip, |tab, text| {
                        let tip_text = text.clone();
                        tab.tooltip(tooltip(tip_text)).on_hover(cx.listener(
                            move |view, hovered: &bool, _, cx| {
                                view.set_hovered_hint(hovered.then(|| text.clone()), cx);
                            },
                        ))
                    })
                    .when(!tight && target == Panel::ProjectFiles, |b| {
                        b.child(icon(
                            Icon::Folder,
                            if active {
                                theme().brand_text
                            } else {
                                theme().muted
                            },
                        ))
                    })
                    .when(!tight && target == Panel::Repositories, |b| {
                        b.child(icon(
                            Icon::HistoryClock,
                            if active { theme().brand } else { theme().muted },
                        ))
                    })
                    .child(elide(label))
                    .when(counted && badge_count > 0, |b| {
                        b.child(tab_badge(badge_count, active, layout, scale, badge_style))
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.show_repo_view(target, cx);
                    })),
            )
        };

        let tabs = [
            seg_tab(
                "project-tool",
                tr!(NAV_FILES),
                Panel::ProjectFiles,
                0,
                repos_badge_style,
                Some(tr!(WINDOW_PROJECT_FILES_EDITOR_2).into()),
            ),
            seg_tab(
                "repositories-tab",
                tr!(NAV_HISTORY),
                Panel::Repositories,
                0,
                repos_badge_style,
                Some(tr!(LOG_HISTORY).into()),
            ),
            seg_tab(
                "commit-tab",
                "Commit",
                Panel::Commit,
                counts.commit_files,
                commit_badge_style,
                commit_tip,
            ),
            seg_tab(
                "worktree-tab",
                "Worktree",
                Panel::Worktrees,
                if counts.worktree_linked > 0 {
                    self.workspace
                        .tab_indicators()
                        .worktree_total
                        .unwrap_or(counts.worktree_linked)
                } else {
                    0
                },
                worktree_badge_style,
                worktree_tip,
            ),
            seg_tab(
                "stash-tab",
                "Stash",
                Panel::Stash,
                stash_total,
                stash_badge_style,
                stash_tip,
            ),
        ];
        let buttons = panel_highlight::strip(
            tabs,
            panel,
            self.panel_highlight.clone(),
            !self.repo_tabs.reduce_motion
                && !self.repo_tabs.system_reduce_motion
                && !cx.reduce_motion(),
        );
        let row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .min_w_0()
            .overflow_hidden()
            .h(rems(2.56))
            .px(px(7.))
            .gap(px(6.))
            .text_size(rems(if tight { 0.72 } else { 0.80 }))
            .bg(rgb(theme().panel))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(self.branch_placement_button(cx))
            .child(vertical_rule())
            .child(buttons);
        if panel != Panel::Repositories {
            return row.child(div().flex_1()).child(
                icon_text_button("cross-history", Icon::Search, tr!(CROSS_TITLE), false, true)
                    .on_click(cx.listener(|v, _, w, cx| v.open_cross(None, w, cx))),
            );
        }
        let filters = self.history_filters(width, cx);
        if width < px(660. * scale) {
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .child(row)
                .child(div().px(px(8.)).py(px(4.)).child(filters))
        } else {
            row.child(filters)
        }
    }

    pub(super) fn repository_board(
        &self,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(width)
            .min_h_0()
            .bg(rgb(theme().sidebar_bg))
            .overflow_hidden()
            .child(self.repositories(width, height, cx))
    }

    pub(super) fn task_sidebar(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .h_full()
            .w(width)
            .min_h_0()
            .bg(rgb(theme().sidebar_bg))
            .border_r_1()
            .border_color(rgb(theme().border))
            .overflow_hidden()
            .child(match self.workspace.panel {
                Panel::ProjectFiles => self.project_files(cx),
                Panel::Commit => self.commit_panel(cx),
                Panel::Worktrees => self.worktrees_panel(cx),
                Panel::Stash => self.combined_stash_panel(cx),
                Panel::Repositories => div(),
            })
    }

    fn step_repo_search(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.repo_filter.read(cx).is_composing() {
            return;
        }
        self.sync_sidebar_board_cache(cx);
        if let Some(ix) = self.sidebar_board_cache.search.step(down) {
            self.sidebar_list_state.scroll_to_reveal_item(ix);
            cx.notify();
        }
    }

    fn confirm_repo_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo_filter.read(cx).is_composing() || self.overlay.is_some() {
            return;
        }
        // A paste and Return can arrive before the next paint.
        self.sync_sidebar_board_cache(cx);
        if let Some((ix, id, group)) = self.sidebar_board_cache.search.current() {
            self.sidebar_list_state.scroll_to_reveal_item(ix);
            if self.batch_ui.selecting {
                self.pick_repo(id, ix, false, cx);
            } else {
                self.select_repo(id, Some(group), window, cx);
            }
        }
    }

    fn batch_fetch_controls(
        progress: &BatchFetchProgress,
        layout: BatchHeaderLayout,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let stopping = progress.cancelling;
        let full = layout == BatchHeaderLayout::Full;
        let title = if stopping {
            tr_format!(SidebarCancellingAction, label = progress.label)
        } else if progress.all_repositories {
            tr!(SIDEBAR_FETCHING_ALL).to_owned()
        } else {
            tr_format!(SidebarFetching, label = progress.label)
        };
        let counter = format!("{}/{}", progress.completed, progress.total);
        let mut tip = format!("{title} · {counter}");
        if progress.skipped > 0 {
            tip.push('\n');
            tip.push_str(&tr_format!(SidebarBatchSkipped, skipped = progress.skipped));
        }
        let failed =
            (progress.failed > 0).then(|| tr_format!(SidebarFailed, failed = progress.failed));
        if let Some(failed) = &failed {
            tip.push('\n');
            tip.push_str(failed);
        }
        let accent = if stopping { t.warning } else { t.brand_text };
        let cancel_hint = if stopping {
            tr!(SIDEBAR_STOPPING)
        } else {
            tr!(SIDEBAR_CANCEL_FETCH)
        };
        let cancel = if full {
            let label = if stopping {
                tr!(SIDEBAR_STOPPING)
            } else {
                tr!(COMMON_CANCEL)
            };
            command_button("cancel-batch-fetch", label, false, !stopping)
                .h(rems(1.3))
                .px(px(4.))
                .w(rems(if is_zh() { 2.9 } else { 3.9 }))
                .text_size(rems(0.68))
                .aria_label(cancel_hint)
                .tooltip(tooltip(cancel_hint.to_owned()))
        } else if stopping {
            div()
                .id("cancel-batch-fetch")
                .role(Role::Status)
                .aria_label(cancel_hint)
                .tooltip(tooltip(cancel_hint.to_owned()))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(rems(1.5))
                .child(icon(Icon::HistoryClock, t.muted))
        } else {
            icon_button("cancel-batch-fetch", Icon::Close, cancel_hint).size(rems(1.5))
        };
        let cancel = cancel.when(!stopping, |b| {
            b.cursor_pointer()
                .on_click(cx.listener(|view, _, _, cx| view.dispatch(Action::CancelBatchFetch, cx)))
        });

        let status = div()
            .id("batch-fetch-progress")
            .role(Role::Status)
            .aria_label(tip.clone())
            .tooltip(tooltip(tip))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(5.))
            .text_size(rems(0.70))
            .text_color(rgb(accent))
            .when(layout == BatchHeaderLayout::Counter, |row| {
                row.justify_center()
            })
            .when(layout != BatchHeaderLayout::Counter, |row| {
                let label = if full && !stopping {
                    title
                } else {
                    progress.label.clone()
                };
                row.child(elide(label).flex_1().text_ellipsis_middle())
            })
            .when_some(failed.filter(|_| full), |row, label| {
                row.child(div().flex_shrink_0().text_color(rgb(t.error)).child(label))
            })
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(!full && progress.failed > 0, |count| {
                        count.text_color(rgb(t.error))
                    })
                    .child(counter),
            );
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(4.))
            .child(status)
            .child(cancel)
    }

    fn repositories(&self, width: Pixels, viewport_height: Pixels, cx: &mut Context<Self>) -> Div {
        let cache = &self.sidebar_board_cache;
        let total_repos = cache.total_repos;
        let top_level_repos = cache.top_level_repos;
        let nested_repos = cache.nested_repos;
        let diverged_repos = cache.diverged_repos;
        let dirty_repos = cache.dirty_repos;
        let dirty_has_conflicts = cache.dirty_has_conflicts;
        let has_query = cache.has_query;
        let matched_repo_count = cache.matched_repo_count;
        let filtered_empty = cache.filtered_empty;
        let filter_mode = self.repo_filter_mode;
        let filtering = has_query || filter_mode != RepoFilterMode::All;

        let scale = self.ui_scale as f32 / 100.;
        let batch = self.workspace.batch_fetch_progress();
        let summary_label: Option<AnyElement> = (batch.is_none() && total_repos > 0).then(|| {
            let actionable = cache.actionable_repos;
            let label = match filtering {
                true => tr_format!(SidebarMatched, matched_repo_count, total_repos),
                false => tr_format!(SidebarPendingTotal, actionable, total_repos),
            };
            let tip = if nested_repos > 0 {
                tr_format!(SidebarRepositoriesSubRepos, top_level_repos, nested_repos)
            } else {
                tr_format!(SidebarRepositoriesTopLevelRepos, top_level_repos)
            };
            let tip = format!(
                "{} · {}",
                tip,
                tr!(SIDEBAR_PENDING_COUNTS_EACH_REPOSITORY_LOCAL_CHANGES_OR)
            );
            div()
                .id("repo-summary-label")
                .tooltip(tooltip(tip.clone()))
                .min_w_0()
                .pr(px(4.))
                .text_size(rems(0.70))
                .text_color(rgb(theme().subtle))
                .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                    view.set_hovered_hint(hovered.then(|| tip.clone()), cx);
                }))
                .child(elide(label))
                .into_any_element()
        });

        let health = self.sidebar_badge_counts();
        let status_tip = if health.actionable_repos == 0 {
            tr!(WINDOW_REPOSITORIES_GIT_1).to_owned()
        } else {
            let sync = tr_format!(SidebarSync, diverged_repos = health.diverged_repos);
            let changes = tr_format!(SidebarLocalChanges, dirty_repos = health.dirty_repos);
            tr_format!(SidebarRepositories, value = format!("{sync} · {changes}"))
        };
        let drawer_shown = self.workspace.selected.is_some()
            && self.show_branches_drawer
            && !self.show_branches_panel;
        let inspecting = cache.inspection.is_some();
        let short_search =
            (has_query || inspecting) && viewport_height < px(400. * self.ui_scale as f32 / 100.);
        let fetch_all = if self.workspace.can_fetch_all_repositories() {
            icon_button(
                "fetch-all-repositories",
                Icon::Fetch,
                tr!(MENU_FETCH_ALL_REPOSITORIES),
            )
            .aria_description(tr!(SIDEBAR_FETCH_ALL_HINT))
            .cursor_pointer()
            .on_click(cx.listener(|view, _, _, cx| {
                view.dispatch(Action::FetchAllRepositories, cx);
            }))
        } else {
            let hint = if batch.is_some() {
                tr!(SIDEBAR_FETCH_ALL_BUSY)
            } else {
                tr!(SYNC_NO_REPOSITORIES_TO_FETCH)
            };
            div()
                .id("fetch-all-repositories")
                .role(Role::Button)
                .aria_label(tr!(MENU_FETCH_ALL_REPOSITORIES))
                .aria_description(hint)
                .tooltip(tooltip(hint.to_owned()))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(icon(Icon::Fetch, theme().subtle))
                .opacity(0.48)
        };
        let show_drawer_button = !drawer_shown && !self.show_branches_panel;
        let batch_controls = batch.as_ref().map(|progress| {
            let layout = batch_header_layout(width, scale, show_drawer_button, progress.total);
            (progress, layout)
        });
        // Leave room for three-digit counts and Cancel at the minimum width.
        // Keep the same spacing before, during and after a batch.
        let tight_toolbar = width < px(250. * scale);
        let toolbar = div()
            .relative()
            .h(rems(2.44))
            .px(px(if tight_toolbar { 4. } else { 8. }))
            .flex()
            .flex_shrink_0()
            .items_center()
            .border_b_1()
            .border_color(rgb(theme().border))
            .gap(px(if tight_toolbar { 1. } else { 3. }))
            .when(
                !matches!(batch_controls, Some((_, BatchHeaderLayout::Counter))),
                |bar| {
                    bar.child(
                        elide(tr!(SIDEBAR_REPOS))
                            .id("library-title")
                            .tooltip(tooltip(status_tip))
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(rems(0.94)),
                    )
                },
            )
            .children(summary_label)
            .when(batch.is_none(), |bar| bar.child(div().flex_1()))
            .when_some(batch_controls, |bar, (progress, layout)| {
                // Anchor the progress line to the bottom edge. Fetching must never
                // change the list viewport, its scroll offset or the drawer height.
                let ratio = progress.completed as f32 / progress.total.max(1) as f32;
                bar.child(Self::batch_fetch_controls(progress, layout, cx))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom_0()
                            .h(px(2.))
                            .w(gpui::relative(ratio.min(1.)))
                            .bg(rgb(if progress.cancelling {
                                theme().warning
                            } else {
                                theme().brand
                            })),
                    )
            })
            .when(total_repos > 1 && batch.is_none(), |bar| {
                bar.child(
                    icon_button("batch-select", Icon::MultiSelect, tr!(BATCH_SELECT))
                        .cursor_pointer()
                        .size(rems(1.5))
                        .on_click(cx.listener(|view, _, _, cx| view.enter_batch_selection(cx))),
                )
            })
            .child(
                icon_button(
                    "add",
                    Icon::Add,
                    tr!(SIDEBAR_ADD_LOCAL_REPO_CLONE_INIT_NEW_GROUP),
                )
                .cursor_pointer()
                .size(rems(1.5))
                .on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, window, cx| {
                        view.open_menu(MenuKind::Add, event.position(), window, cx);
                    },
                )),
            )
            .child(fetch_all.size(rems(1.5)))
            .child(
                icon_button("reload", Icon::Reload, tr!(SIDEBAR_RELOAD_LOCAL_STATUS))
                    .cursor_pointer()
                    .size(rems(1.5))
                    .on_click(cx.listener(|view, _, _, cx| view.dispatch(Action::Reload, cx))),
            )
            .when(show_drawer_button, |bar| {
                bar.child(
                    icon_button(
                        "reopen-branches-drawer",
                        Icon::Branch,
                        tr!(SIDEBAR_SHOW_BRANCHES_TAGS_DRAWER),
                    )
                    .cursor_pointer()
                    .size(rems(1.5))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.show_branches_drawer = true;
                        view.ensure_branches_loaded_if_visible(cx);
                        view.save_preferences();
                        cx.notify();
                    })),
                )
            })
            .child(
                icon_button("collapse-library", Icon::PanelLeft, tr!(NAV_SIDE))
                    .cursor_pointer()
                    .size(rems(1.5))
                    .on_click(cx.listener(|view, _, _, cx| view.toggle_library(cx))),
            );

        let search_bar =
            (total_repos > 0).then(|| {
                div()
                    .key_context("RepositorySearch")
                    .px(px(6.))
                    .pt(px(5.))
                    .pb(px(3.))
                    .flex_shrink_0()
                    .on_action(
                        cx.listener(|view, _: &PaletteUp, _, cx| view.step_repo_search(false, cx)),
                    )
                    .on_action(
                        cx.listener(|view, _: &PaletteDown, _, cx| view.step_repo_search(true, cx)),
                    )
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        view.confirm_repo_search(window, cx)
                    }))
                    .child(self.repo_filter.clone())
            });

        let show_filter_dots = f32::from(width) >= 240. * scale;
        let filter_bar = (total_repos > 0).then(|| {
            let dirty_tip = if dirty_repos > 0 {
                tr_format!(SidebarShowRepositoriesLocalChanges, dirty_repos)
            } else {
                tr!(SIDEBAR_FILTER_REPOSITORIES_LOCAL_CHANGES).to_owned()
            };
            let diverged_tip = if diverged_repos > 0 {
                tr_format!(SidebarShowRepositoriesPushOrPull, diverged_repos)
            } else {
                tr!(SIDEBAR_FILTER_REPOSITORIES_PUSH_OR_PULL).to_owned()
            };
            let all_tip = tr!(SIDEBAR_SHOW_ALL_REPOSITORIES).to_owned();

            let (dirty_active_bg, dirty_active_border, dirty_fg) = if dirty_has_conflicts {
                (theme().danger_bg, theme().danger_border, theme().error)
            } else {
                (theme().accent_bg, theme().accent_border, theme().link)
            };

            let seg_item = |id: &'static str,
                            target_mode: RepoFilterMode,
                            label: &'static str,
                            count: usize,
                            dot_color: Option<u32>,
                            active_style: (u32, u32, u32),
                            tip: String| {
                let active = filter_mode == target_mode;
                let (active_bg, active_border, active_fg) = active_style;
                let has_items = count > 0;
                let text_fg = if active {
                    active_fg
                } else if target_mode == RepoFilterMode::All || has_items {
                    theme().muted
                } else {
                    theme().subtle
                };
                div()
                    .id(id)
                    .role(Role::Tab)
                    .aria_label(label)
                    .aria_selected(active)
                    .tab_index(0)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .px(px(4.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(3.5))
                    .border_1()
                    .border_color(if active {
                        rgb(active_border).into()
                    } else {
                        transparent_black()
                    })
                    .bg(rgb(if active { active_bg } else { theme().chrome }))
                    .text_size(rems(0.69))
                    .line_height(rems(0.95))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(text_fg))
                    .hover(move |s| {
                        s.bg(rgb(if active { active_bg } else { theme().hover }))
                            .text_color(rgb(if active { active_fg } else { theme().text }))
                    })
                    .focus_visible(|s| s.border_color(rgb(theme().brand)))
                    .tooltip(tooltip(tip.clone()))
                    .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                        view.set_hovered_hint(hovered.then(|| tip.clone()), cx);
                    }))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if target_mode == RepoFilterMode::Dirty
                            && view.sidebar_board_cache.unscanned_dirty_repos > 0
                        {
                            view.dispatch(Action::ScanUnscannedDirty, cx);
                        }
                        if view.repo_filter_mode != target_mode {
                            view.repo_filter_mode = target_mode;
                            cx.notify();
                        }
                    }))
                    .when_some(
                        dot_color.filter(|_| has_items && show_filter_dots),
                        |row, c| {
                            row.child(
                                div()
                                    .size(px(4.5))
                                    .flex_shrink_0()
                                    .rounded(px(999.))
                                    .bg(rgb(c)),
                            )
                        },
                    )
                    .child(elide(label))
                    .when(has_items, |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .text_size(rems(0.64))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(if active {
                                    active_fg
                                } else {
                                    dot_color.unwrap_or(theme().subtle)
                                }))
                                .child(format_badge_count(count)),
                        )
                    })
            };

            div().px(px(6.)).pb(px(4.)).flex_shrink_0().child(
                div()
                    .h(px(24.))
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(6.))
                    .bg(rgb(theme().chrome))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .items_center()
                    .child(seg_item(
                        "repo-filter-all",
                        RepoFilterMode::All,
                        tr!(SIDEBAR_ALL),
                        0,
                        None,
                        (theme().select_soft, theme().border_strong, theme().text),
                        all_tip,
                    ))
                    .child(seg_item(
                        "repo-filter-dirty",
                        RepoFilterMode::Dirty,
                        tr!(SIDEBAR_CHANGES),
                        dirty_repos,
                        Some(dirty_fg),
                        (dirty_active_bg, dirty_active_border, dirty_fg),
                        dirty_tip,
                    ))
                    .child(seg_item(
                        "repo-filter-diverged",
                        RepoFilterMode::Diverged,
                        tr!(SIDEBAR_SYNC_SIDEBAR),
                        diverged_repos,
                        Some(theme().brand),
                        (theme().brand_bg, theme().brand_border, theme().brand_text),
                        diverged_tip,
                    )),
            )
        });

        let selected = self.workspace.selected;
        let has_rows = !cache.rows.is_empty();
        let weak_view = cx.weak_entity();
        let board = div()
            .id("repository-board")
            .role(Role::Tree)
            .aria_label(tr!(SIDEBAR_REPOSITORY_GROUPS))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .px(px(6.))
            .py(px(3.))
            .border_1()
            .border_color(transparent_black())
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style
                    .bg(rgb(theme().brand_bg))
                    .border_color(rgb(theme().brand))
            })
            .on_drop::<ExternalPaths>(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                view.drop_external_paths(paths, None, cx);
            }))
            .when(has_rows, |list_container| {
                let state = self.sidebar_list_state.clone();
                list_container.child(
                    gpui::list(state, move |ix, window, cx| {
                        let Some(entity) = weak_view.upgrade() else {
                            return div().into_any_element();
                        };
                        let view = entity.read(cx);
                        let cursor = view
                            .sidebar_board_cache
                            .search
                            .current()
                            .is_some_and(|(row, _, _)| row == ix)
                            && view.repo_filter.focus_handle(cx).is_focused(window);
                        view.render_sidebar_row(ix, cursor, &entity, window)
                    })
                    .flex_1()
                    .min_h_0()
                    .w_full(),
                )
            })
            .when(filtered_empty, |list| {
                let title = if filter_mode == RepoFilterMode::Dirty && !has_query {
                    if self.workspace.is_background_dirty_scanning() {
                        tr!(SIDEBAR_CHECKING_REPOSITORIES_SUB_REPOS_LOCAL_CHANGES_ACTION)
                    } else {
                        tr!(SIDEBAR_NO_UNCOMMITTED_LOCAL_CHANGES)
                    }
                } else if filter_mode == RepoFilterMode::Diverged && !has_query {
                    tr!(SIDEBAR_NO_REPOSITORIES_PUSH_OR_PULL)
                } else {
                    tr!(SIDEBAR_NO_REPOSITORIES_OR_SUB_REPOS_MATCH_CURRENT_FILTER)
                };
                list.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(6.))
                        .py(px(14.))
                        .px(px(7.))
                        .child(
                            div()
                                .text_size(rems(0.78))
                                .text_color(rgb(theme().muted))
                                .child(title),
                        )
                        .when(has_query, |col| {
                            col.child(
                                div().pt(px(2.)).child(
                                    text_button(
                                        "reset-repo-filter",
                                        tr!(SIDEBAR_CLEAR_FILTER),
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |view, _, window, cx| {
                                            view.repo_filter_mode = RepoFilterMode::All;
                                            view.repo_filter
                                                .update(cx, |field, cx| field.clear(window, cx));
                                            cx.notify();
                                        },
                                    )),
                                ),
                            )
                        }),
                )
            })
            .when(!self.workspace.ready, |list| {
                list.child(
                    div()
                        .py(px(14.))
                        .px(px(7.))
                        .text_color(rgb(theme().subtle))
                        .child(if self.workspace.message.is_some() {
                            tr!(SIDEBAR_FAILED_LOAD_REPOSITORIES)
                        } else {
                            tr!(SIDEBAR_LOADING_REPOSITORIES_ACTION)
                        }),
                )
            })
            .when(
                self.workspace.ready && self.workspace.repos.is_empty(),
                |list| {
                    list.child(
                        div()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap(px(8.))
                            .py(px(14.))
                            .px(px(7.))
                            .child(
                                div()
                                    .text_color(rgb(theme().subtle))
                                    .child(tr!(SIDEBAR_NO_REPOSITORIES_YET_CLICK_BELOW_OR_DRAG)),
                            )
                            .child(
                                text_button(
                                    "add-first-worktree",
                                    tr!(COMMON_ADD_LOCAL_REPOSITORY_ACTION),
                                    true,
                                )
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.select_path(PathOperation::Add(None), window, cx);
                                    },
                                )),
                            ),
                    )
                },
            );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                if self.batch_ui.selecting || self.workspace.repo_batch().is_some() {
                    self.batch_toolbar(width, cx)
                } else {
                    toolbar
                },
            )
            .children(search_bar)
            .children(filter_bar)
            .child(board)
            .when(drawer_shown && !short_search, |col| {
                let detail_space =
                    px(cache.inspection.map_or(0., Inspection::extra_height) * scale);
                col.child(self.sidebar_branches_drawer(viewport_height - detail_space, cx))
            })
            .children(
                selected
                    .and_then(|id| self.workspace.repo(id))
                    .map(|repo| self.repo_metadata(repo, cx)),
            )
    }

    fn repo_tree_metrics(&self, window: &Window) -> SidebarTreeMetrics {
        let width = self.sidebar_width_for(window.viewport_size().width);
        sidebar_tree_metrics(
            f32::from(window.rem_size()),
            stacked_repo_rows(width, window.rem_size()),
        )
    }

    fn render_sidebar_row(
        &self,
        ix: usize,
        cursor: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let Some(row) = self.sidebar_board_cache.rows.get(ix) else {
            return div().into_any_element();
        };
        // Rows below a folder heading move one level in, including nested repositories.
        let folder_member = match *row {
            SidebarRow::Repo {
                id,
                group,
                nested_parent,
                ..
            } => Some((group, nested_parent.unwrap_or(id))),
            SidebarRow::ScanningNested { parent_id, group }
            | SidebarRow::DiscoveredNested {
                parent_id, group, ..
            }
            | SidebarRow::NestedControls {
                parent_id, group, ..
            } => Some((group, parent_id)),
            _ => None,
        };
        let content = self.render_sidebar_row_content(ix, row, cursor, entity, window);
        if folder_member.is_some_and(|(group, id)| self.workspace.group_folder(group, id).is_some())
        {
            div()
                .w_full()
                .min_w_0()
                .pl(px(SIDEBAR_FOLDER_INDENT))
                .child(content)
                .into_any_element()
        } else {
            content
        }
    }

    fn render_sidebar_row_content(
        &self,
        ix: usize,
        row: &SidebarRow,
        cursor: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        match *row {
            SidebarRow::FolderHeader {
                group,
                ref name,
                count,
                filtering,
                expanded,
            } => {
                let folder = name.clone();
                let contains_active = !expanded
                    && self.workspace.selected.is_some_and(|id| {
                        self.workspace.group_folder(Some(group), id) == Some(name.as_str())
                    });
                div()
                    .when(contains_active, |row| row.bg(rgb(theme().brand_bg)))
                    .id((
                        gpui::ElementId::from(("group-folder", group.get() as usize)),
                        name.clone(),
                    ))
                    .role(Role::Button)
                    .aria_label(name.clone())
                    .aria_expanded(expanded)
                    .tab_index(0)
                    .w_full()
                    .min_w_0()
                    .h(rems(1.625))
                    .pl(px(SIDEBAR_FOLDER_INDENT))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .focus_visible(|s| s.bg(rgb(theme().hover)))
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme().subtle,
                    ))
                    .child(icon(Icon::Folder, theme().subtle))
                    .when(contains_active, |row| {
                        row.child(
                            div()
                                .id("active-folder-mark")
                                .tooltip(tooltip(tr!(FOLDER_CURRENT).into()))
                                .child(icon(Icon::Check, theme().brand)),
                        )
                    })
                    .child(
                        elide(name.clone())
                            .text_size(rems(0.75))
                            .text_color(rgb(theme().text)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(rems(0.7))
                            .text_color(rgb(theme().subtle))
                            .child(count.to_string()),
                    )
                    .when(!filtering, |row| {
                        row.on_click(window.listener_for(entity, move |view, _, _, cx| {
                            view.dismiss_group_inspection(cx);
                            view.dispatch(Action::ToggleGroupFolder(group, folder.clone()), cx);
                        }))
                    })
                    .into_any_element()
            }
            SidebarRow::GroupHeader {
                group_id,
                group_index,
                visible_member_count,
                total_member_count,
                filtering,
                expanded,
                has_members,
            } => {
                let Some(group) = self.workspace.groups.get(group_index) else {
                    return div().into_any_element();
                };
                let Some(summary) = self.sidebar_board_cache.summaries.get(&group_id) else {
                    return div().into_any_element();
                };
                self.render_group_header_row(
                    ix,
                    group,
                    group_id,
                    visible_member_count,
                    total_member_count,
                    filtering,
                    summary,
                    expanded,
                    has_members,
                    entity,
                    window,
                )
            }
            SidebarRow::Repo {
                detail,
                id,
                group,
                nested_parent,
                selected,
                nested_total,
                nested_diverged,
                nested_dirty,
                nested_expanded,
                matched_self,
                filtered_child_matches,
                filter_mode,
                filtering,
            } => {
                let Some(repo) = self.workspace.repo(id) else {
                    return div().into_any_element();
                };
                if self.batch_ui.selecting {
                    return self.pick_row(
                        ix,
                        repo,
                        group,
                        nested_parent,
                        nested_total,
                        nested_expanded,
                        matched_self,
                        cursor,
                        entity,
                        window,
                    );
                }
                let row = self.render_repo_row_virtual(
                    ix,
                    detail.is_some(),
                    repo,
                    group,
                    nested_parent,
                    selected,
                    cursor,
                    nested_total,
                    nested_diverged,
                    nested_dirty,
                    nested_expanded,
                    matched_self,
                    filtered_child_matches,
                    filter_mode,
                    filtering,
                    entity,
                    window,
                );
                if let Some(detail) = detail {
                    self.inspected_repo(row, repo, detail, entity, window)
                } else {
                    row
                }
            }
            SidebarRow::ScanningNested { parent_id, group } => {
                let metrics = self.repo_tree_metrics(window);
                nested_tree_row_shell(
                    metrics,
                    px(0.),
                    div().py(px(2.)).pr(px(4.)).child(
                        div()
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(5.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(11.))
                            .text_color(rgb(theme().subtle))
                            .child(tr!(SIDEBAR_SCANNING_NESTED_REPOSITORIES_ACTION)),
                    ),
                )
                .id((
                    "scanning-nested",
                    scoped_repo_element_key(group, parent_id, false),
                ))
                .on_drop::<ExternalPaths>(window.listener_for(
                    entity,
                    move |view, paths: &ExternalPaths, _, cx| {
                        view.drop_external_paths(paths, group, cx);
                    },
                ))
                .on_drop::<DraggedRepo>(window.listener_for(
                    entity,
                    move |view, dragged: &DraggedRepo, _, cx| {
                        view.drop_repo_to_group(dragged, group, cx);
                    },
                ))
                .into_any_element()
            }
            SidebarRow::DiscoveredNested {
                parent_id,
                group,
                count,
            } => self.render_discovered_nested_row(parent_id, group, count, entity, window),
            SidebarRow::NestedControls {
                parent_id,
                group,
                total_children,
                default_limit,
                current_limit,
                remaining,
                is_expanded_beyond_default,
            } => self.render_nested_controls_row(
                parent_id,
                group,
                total_children,
                default_limit,
                current_limit,
                remaining,
                is_expanded_beyond_default,
                entity,
                window,
            ),
            SidebarRow::BackgroundDirtyScanning => self.render_background_dirty_scanning_row(),
        }
    }

    fn render_background_dirty_scanning_row(&self) -> AnyElement {
        div()
            .id("repo-background-dirty-scanning")
            .w_full()
            .px(px(8.))
            .pt(px(8.))
            .pb(px(6.))
            .flex()
            .items_center()
            .gap(px(5.))
            .min_w_0()
            .child(
                div()
                    .size(px(4.5))
                    .flex_shrink_0()
                    .rounded(px(999.))
                    .bg(rgb(theme().brand)),
            )
            .child(
                elide(tr!(SIDEBAR_CHECKING_COLLAPSED_SUB_REPOS_ACTION))
                    .flex_1()
                    .text_size(rems(0.67))
                    .text_color(rgb(theme().subtle)),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_group_header_row(
        &self,
        ix: usize,
        group: &GroupView,
        id: Option<GroupId>,
        visible_member_count: usize,
        total_member_count: usize,
        filtering: bool,
        badges: &GroupSummary,
        expanded: bool,
        has_members: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let group_key = id.map_or(0, |id| id.get() as usize);
        let group_title = if id.is_none() {
            tr!(UNGROUPED).to_owned()
        } else {
            group.name.clone()
        };
        let changed = badges.count(StatusKind::Sync);
        let uncertain = badges.count(StatusKind::Issue);
        let mut summary = if filtering {
            tr_format!(
                SidebarMatchedReposDiverged,
                visible_member_count,
                total_member_count,
                changed
            )
        } else {
            tr_format!(SidebarReposDiverged, visible_member_count, changed)
        };
        badges.append_status_summary(&mut summary);
        let temporarily_open = expanded && !filtering && !group.expanded;
        let disclosure = if expanded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let count_text = if filtering {
            format!("{visible_member_count}/{total_member_count}")
        } else {
            visible_member_count.to_string()
        };
        let width = self.sidebar_width_for(window.viewport_size().width);
        let both = changed > 0 && uncertain > 0;
        let tight = width < window.rem_size() * if both { 19. } else { 17. };
        let compact_issue = both && width < window.rem_size() * if is_zh() { 18.5 } else { 22. };
        let summary = if id.is_some() {
            format!("{summary} · {}", tr!(SIDEBAR_DRAG_GROUP))
        } else {
            summary
        };
        // Only the name and the free space beside it start a group drag.
        // The disclosure and the action buttons have independent hit targets.
        let group_body = div()
            .id(("group-body", group_key))
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap(px(5.))
            .when_some(id, |row, id| {
                // GPUI takes the drag cursor from the base style, before hover.
                row.cursor_grabbing().hover(|s| s.cursor_grab()).on_drag(
                    DraggedGroup {
                        id,
                        name: group_title.clone(),
                    },
                    |group, offset, _, cx| cx.new(|_| DragRepoBadge(group.name.clone(), offset)),
                )
            })
            .child(
                elide(group_title.clone())
                    .text_size(rems(0.75))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().muted)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(if filtering {
                        theme().muted
                    } else {
                        theme().subtle
                    }))
                    .child(count_text),
            )
            .children(self.status_badge(id, badges, StatusKind::Sync, tight, entity, window))
            .children(self.status_badge(
                id,
                badges,
                StatusKind::Issue,
                compact_issue,
                entity,
                window,
            ));
        let toggle = div()
            .id(("toggle-group", group_key))
            .role(Role::Button)
            .aria_label(group_title.clone())
            .aria_description(summary.clone())
            .on_hover(
                window.listener_for(entity, move |view, hovered: &bool, _, cx| {
                    view.hover_status_row(
                        ("toggle-group", group_key),
                        hovered.then(|| summary.clone()),
                        cx,
                    );
                }),
            )
            .aria_expanded(expanded)
            .tab_index(0)
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .h(rems(1.625))
            .px(px(4.))
            .gap(px(5.))
            .rounded(px(5.))
            .cursor_pointer()
            .group_hover("repo-group-header", |s| s.bg(rgb(theme().hover)))
            .focus_visible(|s| s.bg(rgb(theme().hover)))
            .child(icon(disclosure, theme().subtle))
            .child(group_body)
            .on_click(
                window.listener_for(entity, move |view, event: &gpui::ClickEvent, _, cx| {
                    if event.click_count() == 1 {
                        view.set_hovered_hint(None, cx);
                        if view
                            .sidebar_board_cache
                            .inspection
                            .is_some_and(|s| s.group == id)
                        {
                            view.dismiss_group_inspection(cx);
                        }
                        if !temporarily_open {
                            view.dispatch(Action::ToggleGroup(id), cx);
                        }
                    }
                }),
            );

        // Keep the action slots in the layout. Mouse focus can survive closing
        // the search dialog, so reveal on keyboard focus, not general focus.
        let can_fetch_group = self.workspace.can_extend_batch_fetch();
        let group_action = |name: &'static str, icon, label: &'static str| {
            icon_button((name, group_key), icon, label)
                .cursor_pointer()
                .size(rems(1.5))
                .opacity(if window.last_input_was_touch() {
                    1.
                } else {
                    0.
                })
                .group_hover("repo-group-header", |s| s.opacity(1.))
                .focus_visible(|s| {
                    s.opacity(1.)
                        .bg(rgb(theme().active))
                        .border_1()
                        .border_color(rgb(theme().brand))
                })
        };

        div()
            .id(("repo-group", group_key))
            .group("repo-group-header")
            .w_full()
            .role(Role::Group)
            .aria_label(group_title)
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(2.))
            .pt(px(5.))
            .pb(px(2.))
            .rounded(px(6.))
            .border_1()
            .border_color(transparent_black())
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style
                    .bg(rgb(theme().brand_bg))
                    .border_color(rgb(theme().brand))
            })
            .when_some(id, |header, id| {
                let list = self.sidebar_list_state.clone();
                header
                    .drag_over::<DraggedGroup>(move |style, dragged, window, _| {
                        if dragged.id == id {
                            return style;
                        }
                        Edge::for_row(&list, ix, window, None).highlight(style)
                    })
                    .on_drop::<DraggedGroup>(window.listener_for(
                        entity,
                        move |view, dragged: &DraggedGroup, window, cx| {
                            let edge = Edge::for_row(&view.sidebar_list_state, ix, window, None);
                            view.reorder_sidebar_group(dragged.id, id, edge, cx);
                        },
                    ))
            })
            .drag_over::<DraggedRepo>(|style, dragged, _, _| {
                if dragged.nested_parent.is_some() {
                    return style;
                }
                style
                    .bg(rgb(theme().brand_bg))
                    .border_color(rgb(theme().brand))
            })
            .on_drop::<ExternalPaths>(window.listener_for(
                entity,
                move |view, paths: &ExternalPaths, _, cx| {
                    view.drop_external_paths(paths, id, cx);
                },
            ))
            .on_drop::<DraggedRepo>(window.listener_for(
                entity,
                move |view, dragged: &DraggedRepo, _, cx| {
                    if dragged.nested_parent.is_some() {
                        return;
                    }
                    if dragged.from == id {
                        view.reorder_group_repo(id, dragged.id, None, cx);
                    } else {
                        view.drop_repo_to_group(dragged, id, cx);
                    }
                },
            ))
            .child(toggle)
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(1.))
                    .when_some(
                        id.filter(|id| self.workspace.group_containers.contains_key(id)),
                        |actions, id| {
                            let scanning = self.workspace.scanning_folder(id);
                            actions.child(
                                group_action(
                                    "sync-container",
                                    if scanning { Icon::Close } else { Icon::Reload },
                                    if scanning {
                                        tr!(FOLDER_STOP_SCAN)
                                    } else {
                                        tr!(SIDEBAR_SYNC_CONTAINER)
                                    },
                                )
                                .on_click(window.listener_for(
                                    entity,
                                    move |view, _, _, cx| {
                                        cx.stop_propagation();
                                        view.dispatch(
                                            if scanning {
                                                Action::CancelContainerScan(id)
                                            } else {
                                                Action::SyncContainer(id)
                                            },
                                            cx,
                                        );
                                    },
                                )),
                            )
                        },
                    )
                    .when(has_members, |actions| {
                        actions
                            .child(
                                group_action("cross-group", Icon::Search, tr!(CROSS_FROM_GROUP))
                                    .on_click(window.listener_for(
                                        entity,
                                        move |view, _, window, cx| {
                                            cx.stop_propagation();
                                            view.cross_from_group(id, window, cx);
                                        },
                                    )),
                            )
                            .when(can_fetch_group, |actions| {
                                actions.child(
                                    group_action(
                                        "refresh-group",
                                        Icon::Fetch,
                                        tr!(SIDEBAR_FETCH_GROUP),
                                    )
                                    .on_click(
                                        window.listener_for(entity, move |view, _, _, cx| {
                                            cx.stop_propagation();
                                            view.dispatch(Action::RefreshGroup(id), cx);
                                        }),
                                    ),
                                )
                            })
                            .when(!can_fetch_group, |actions| {
                                actions.child(
                                    div()
                                        .size(rems(1.5))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .opacity(0.)
                                        .group_hover("repo-group-header", |s| s.opacity(0.4))
                                        .child(icon(Icon::Fetch, theme().muted)),
                                )
                            })
                    })
                    .child(
                        icon_button(
                            ("group-options", group_key),
                            Icon::More,
                            tr!(SIDEBAR_GROUP_ACTIONS),
                        )
                        .cursor_pointer()
                        .size(rems(1.5))
                        .on_click(window.listener_for(
                            entity,
                            move |view, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.open_menu(MenuKind::Group(id), event.position(), window, cx);
                            },
                        )),
                    ),
            )
            .into_any_element()
    }

    fn render_discovered_nested_row(
        &self,
        parent_id: WorktreeId,
        group: Option<GroupId>,
        count: usize,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let banner_label = tr_format!(SidebarNestedReposFound, count);
        let parent_key = scoped_repo_element_key(group, parent_id, false);
        let metrics = self.repo_tree_metrics(window);
        let banner_card = div()
            .id(("nested-banner", parent_key))
            .w_full()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(rgb(theme().brand_bg))
            .border_1()
            .border_color(rgb(theme().brand_border))
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .on_hover(
                window.listener_for(entity, move |view, hovered: &bool, _, cx| {
                    let tip = hovered.then(|| {
                        let name = view
                            .workspace
                            .repo(parent_id)
                            .map(|r| r.name.as_str())
                            .unwrap_or_default();
                        tr_format!(
                            SidebarDetectedGitRepositoriesUnderClickAdoptManageThem,
                            name,
                            count
                        )
                    });
                    view.set_hovered_hint(tip, cx);
                }),
            )
            .child(
                div()
                    .size(px(5.5))
                    .flex_shrink_0()
                    .rounded(px(3.))
                    .bg(rgb(theme().brand)),
            )
            .child(
                elide(banner_label)
                    .flex_1()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme().brand_text)),
            )
            .child(
                div()
                    .id(("nested-adopt-btn", parent_key))
                    .role(Role::Button)
                    .aria_label(tr!(SIDEBAR_ADOPT_ACTION))
                    .tab_index(0)
                    .flex_shrink_0()
                    .px(px(7.))
                    .h(px(19.))
                    .rounded(px(4.))
                    .bg(rgb(theme().primary_bg))
                    .border_1()
                    .border_color(rgb(theme().primary_border))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().primary_text))
                    .hover(|s| s.bg(rgb(theme().primary_hover)))
                    .child(tr!(SIDEBAR_ADOPT_ACTION))
                    .on_click(window.listener_for(entity, move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.open_adopt_nested_dialog(parent_id, window, cx);
                    })),
            )
            .child(
                div()
                    .id(("nested-dismiss-btn", parent_key))
                    .role(Role::Button)
                    .aria_label(tr!(SIDEBAR_DISMISS_NESTED_REPOS))
                    .tab_index(0)
                    .flex_shrink_0()
                    .size(px(18.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .tooltip(tooltip(tr!(SIDEBAR_IGNORE_THESE).to_owned()))
                    .child(icon(Icon::Close, theme().subtle))
                    .on_click(window.listener_for(entity, move |view, _, _, cx| {
                        cx.stop_propagation();
                        let dismiss_paths = view
                            .workspace
                            .discovered_nested
                            .get(&parent_id)
                            .map(|items| items.iter().map(|r| r.root.clone()).collect())
                            .unwrap_or_default();
                        view.dispatch(
                            Action::DismissNested {
                                parent: parent_id,
                                paths: dismiss_paths,
                            },
                            cx,
                        );
                    })),
            );

        nested_tree_row_shell(
            metrics,
            px(0.),
            div()
                .w_full()
                .min_w_0()
                .py(px(2.))
                .pr(px(4.))
                .child(banner_card),
        )
        .on_drop::<ExternalPaths>(window.listener_for(
            entity,
            move |view, paths: &ExternalPaths, _, cx| {
                view.drop_external_paths(paths, group, cx);
            },
        ))
        .on_drop::<DraggedRepo>(window.listener_for(
            entity,
            move |view, dragged: &DraggedRepo, _, cx| {
                view.drop_repo_to_group(dragged, group, cx);
            },
        ))
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_nested_controls_row(
        &self,
        parent_id: WorktreeId,
        group: Option<GroupId>,
        total_children: usize,
        default_limit: usize,
        current_limit: usize,
        remaining: usize,
        is_expanded_beyond_default: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let parent_key = scoped_repo_element_key(group, parent_id, false);
        let metrics = self.repo_tree_metrics(window);
        let step_target = current_limit
            .saturating_add(NESTED_EXPAND_STEP)
            .min(total_children);
        let controls = if remaining > 0 {
            let expand_label = if remaining <= NESTED_EXPAND_STEP {
                tr_format!(SidebarShowMoreSubRepos, remaining)
            } else {
                tr_format!(
                    SidebarShowMoreLeft,
                    nested_expand_step = NESTED_EXPAND_STEP,
                    remaining
                )
            };
            let mut bar = div()
                .flex()
                .items_center()
                .gap(px(4.))
                .mt(px(1.))
                .min_w_0()
                .child(
                    div()
                        .id(("nested-expand-more", parent_key))
                        .role(Role::Button)
                        .tab_index(0)
                        .flex_1()
                        .min_w_0()
                        .h(rems(1.5))
                        .pl(px(metrics.nested_row_pl))
                        .pr(px(6.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .gap(px(SIDEBAR_ICON_GAP))
                        .text_size(rems(0.71))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme().brand_text))
                        .hover(|s| s.bg(rgb(theme().hover)))
                        .on_hover(window.listener_for(
                            entity,
                            move |view, hovered: &bool, _, cx| {
                                let tip = hovered.then(|| {
                                    tr_format!(
                                        SidebarSubReposTotalDivergedFirstClickShowMore,
                                        total_children
                                    )
                                });
                                view.set_hovered_hint(tip, cx);
                            },
                        ))
                        .on_click(window.listener_for(entity, move |view, _, _, cx| {
                            view.nested_visible_limits.insert(parent_id, step_target);
                            view.nested_limits_version = view.nested_limits_version.wrapping_add(1);
                            cx.notify();
                        }))
                        .child(icon(Icon::ChevronDown, theme().brand_text))
                        .child(elide(expand_label)),
                );
            if remaining > NESTED_EXPAND_STEP {
                let all_label = tr_format!(SidebarAllTotalChildren, total_children);
                bar = bar.child(
                    div()
                        .id(("nested-expand-all", parent_key))
                        .role(Role::Button)
                        .tab_index(0)
                        .flex_shrink_0()
                        .h(rems(1.375))
                        .px(px(6.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .bg(rgb(theme().card))
                        .flex()
                        .items_center()
                        .text_size(rems(0.66))
                        .text_color(rgb(theme().muted))
                        .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                        .on_click(window.listener_for(entity, move |view, _, _, cx| {
                            view.nested_visible_limits.insert(parent_id, total_children);
                            view.nested_limits_version = view.nested_limits_version.wrapping_add(1);
                            cx.notify();
                        }))
                        .child(all_label),
                );
            }
            if is_expanded_beyond_default {
                bar = bar.child(
                    div()
                        .id(("nested-collapse-limit", parent_key))
                        .role(Role::Button)
                        .tab_index(0)
                        .flex_shrink_0()
                        .h(rems(1.375))
                        .px(px(6.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .text_size(rems(0.66))
                        .text_color(rgb(theme().subtle))
                        .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                        .on_click(window.listener_for(entity, move |view, _, _, cx| {
                            view.nested_visible_limits.remove(&parent_id);
                            view.nested_limits_version = view.nested_limits_version.wrapping_add(1);
                            cx.notify();
                        }))
                        .child(tr!(SIDEBAR_LESS)),
                );
            }
            bar.into_any_element()
        } else {
            let collapse_label = tr_format!(SidebarShowTopOnlyTotal, default_limit, total_children);
            div()
                .id(("nested-collapse-to-top", parent_key))
                .role(Role::Button)
                .tab_index(0)
                .mt(px(1.))
                .h(rems(1.5))
                .pl(px(metrics.nested_row_pl))
                .pr(px(6.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .gap(px(SIDEBAR_ICON_GAP))
                .text_size(rems(0.71))
                .text_color(rgb(theme().subtle))
                .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                .on_click(window.listener_for(entity, move |view, _, _, cx| {
                    view.nested_visible_limits.remove(&parent_id);
                    view.nested_limits_version = view.nested_limits_version.wrapping_add(1);
                    cx.notify();
                }))
                .child(icon(Icon::ChevronUp, theme().subtle))
                .child(elide(collapse_label))
                .into_any_element()
        };

        nested_tree_row_shell(metrics, px(2.), controls)
            .on_drop::<ExternalPaths>(window.listener_for(
                entity,
                move |view, paths: &ExternalPaths, _, cx| {
                    view.drop_external_paths(paths, group, cx);
                },
            ))
            .on_drop::<DraggedRepo>(window.listener_for(
                entity,
                move |view, dragged: &DraggedRepo, _, cx| {
                    view.drop_repo_to_group(dragged, group, cx);
                },
            ))
            .into_any_element()
    }

    pub(super) fn drop_external_paths(
        &mut self,
        paths: &ExternalPaths,
        group: Option<GroupId>,
        cx: &mut Context<Self>,
    ) {
        let paths = paths.paths().to_vec();
        if paths.is_empty() {
            return;
        }
        self.notice = None;
        self.dispatch(Action::AddRepos { paths, group }, cx);
    }

    fn drop_repo_to_group(
        &mut self,
        dragged: &DraggedRepo,
        target: Option<GroupId>,
        cx: &mut Context<Self>,
    ) {
        if dragged.nested_parent.is_some() || dragged.from == target {
            return;
        }
        self.notice = None;
        match (dragged.from, target) {
            (Some(from), Some(to)) => {
                self.dispatch(
                    Action::MoveMember {
                        id: dragged.id,
                        from,
                        to,
                    },
                    cx,
                );
            }
            (None, Some(to)) => {
                self.dispatch(
                    Action::AddMember {
                        id: dragged.id,
                        group: to,
                    },
                    cx,
                );
            }
            (Some(from), None) => {
                self.dispatch(
                    Action::RemoveMember {
                        id: dragged.id,
                        group: from,
                    },
                    cx,
                );
            }
            (None, None) => {}
        }
    }

    pub(super) fn reset_group_repo_order(
        &mut self,
        group: Option<GroupId>,
        cx: &mut Context<Self>,
    ) {
        if self
            .group_repo_order
            .remove(&group_order_key(group))
            .is_some()
        {
            self.notice = Some(tr!(SIDEBAR_RESTORED_DEFAULT_GROUP_ORDER).to_owned());
            self.sidebar_order_changed(cx);
        }
    }

    pub(super) fn reset_nested_repo_order(
        &mut self,
        parent_id: WorktreeId,
        cx: &mut Context<Self>,
    ) {
        self.clear_nested_order_holds(parent_id);
        if self.nested_repo_order.remove(&parent_id.get()).is_some() {
            self.notice = Some(tr!(SIDEBAR_RESTORED_DEFAULT_NESTED_REPOSITORY_ORDER).to_owned());
            self.sidebar_order_changed(cx);
        }
    }

    pub(super) fn has_custom_repo_order(
        &self,
        group: Option<GroupId>,
        nested_parent: Option<WorktreeId>,
    ) -> bool {
        match nested_parent {
            Some(parent_id) => self
                .nested_repo_order
                .get(&parent_id.get())
                .is_some_and(|v| !v.is_empty()),
            None => self
                .group_repo_order
                .get(&group_order_key(group))
                .is_some_and(|v| !v.is_empty()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_repo_row_virtual(
        &self,
        ix: usize,
        inspected: bool,
        repo: &RepoRow,
        group: Option<GroupId>,
        nested_parent: Option<WorktreeId>,
        selected: bool,
        cursor: bool,
        nested_total: usize,
        nested_diverged: usize,
        nested_dirty: usize,
        nested_expanded: bool,
        matched_self: bool,
        filtered_child_matches: usize,
        filter_mode: RepoFilterMode,
        filtering: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let id = repo.target.id;
        let row_key = scoped_repo_element_key(group, id, nested_parent.is_some());
        let sidebar_width = self.sidebar_width_for(window.viewport_size().width);
        let stacked = stacked_repo_rows(sidebar_width, window.rem_size());
        let metrics = sidebar_tree_metrics(f32::from(window.rem_size()), stacked);
        let active_write = self.workspace.active_write(id);
        // Activity must not compete with repository or branch text for width.
        // Reuse the selection rail, including for an operation in another row.
        let activity = match active_write.map(|active| active.kind) {
            Some(githalo::workspace::WriteKind::Pull) => Some(theme().link),
            Some(githalo::workspace::WriteKind::Push) => Some(theme().success),
            _ if repo.fetching => Some(theme().brand),
            _ => None,
        };
        let committing =
            active_write.is_some_and(|active| active.kind == githalo::workspace::WriteKind::Commit);
        let is_transient_status = repo.loading && !repo.has_status();
        let status_label = if committing {
            None
        } else if is_transient_status {
            Some(tr!(SIDEBAR_LOADING_STATUS_ACTION).to_owned())
        } else {
            group_status::warning_label(repo)
        };
        let count_is_historical = repo.branch_counts_stale();

        let wt_count = repo.linked_worktree_count;
        let wt_badge = (wt_count > 0).then(|| {
            let in_linked = self
                .workspace
                .active_linked
                .as_ref()
                .is_some_and(|w| w.owner_id == id);
            let (bg, border, fg) = if in_linked {
                (theme().brand_bg, theme().brand_border, theme().brand_text)
            } else {
                (
                    theme().remote_bg,
                    theme().remote_border,
                    theme().remote_text,
                )
            };
            let tip = tr_format!(SidebarLinkedWorktreesClickOpenWorktreePanel, wt_count);
            div()
                .id(("repo-wt-pill", row_key))
                .flex_shrink_0()
                .px(px(4.5))
                .py(px(0.5))
                .rounded(px(4.))
                .bg(rgb(bg))
                .border_1()
                .border_color(rgb(border))
                .text_size(rems(0.64))
                .line_height(rems(0.9))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(fg))
                .hover(|s| s.border_color(rgb(theme().brand)))
                .on_hover(
                    window.listener_for(entity, move |view, hovered: &bool, _, cx| {
                        view.set_hovered_hint(hovered.then(|| tip.clone()), cx);
                    }),
                )
                .on_click(window.listener_for(entity, move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.open_repo_panel(id, group, Panel::Worktrees, window, cx);
                    view.refresh_app_menus(cx);
                }))
                .child(format!("{wt_count} wt"))
        });

        let local_changes_badge = repo.local_changes.filter(|c| c.files > 0).map(|changes| {
            let fg = if changes.has_conflicts {
                theme().error
            } else {
                theme().link
            };
            let count_text = format_badge_count(changes.files);
            let badge_text = if changes.has_conflicts {
                tr_format!(SidebarCountText, count_text)
            } else {
                tr_format!(SidebarM, count_text)
            };
            let tip = if changes.has_conflicts {
                tr_format!(
                    SidebarLocalChangeConflictsClickOpenCommit,
                    files = changes.files
                )
            } else {
                tr_format!(SidebarLocalChangeClickOpenCommit, files = changes.files)
            };
            div()
                .id(("repo-dirty-pill", row_key))
                .flex_shrink_0()
                .px(px(3.))
                .py(px(1.))
                .rounded(px(4.))
                .text_size(rems(0.7))
                .line_height(rems(0.94))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(fg))
                .hover(|s| s.bg(rgb(theme().hover)).underline())
                .on_hover(
                    window.listener_for(entity, move |view, hovered: &bool, _, cx| {
                        view.set_hovered_hint(hovered.then(|| tip.clone()), cx);
                    }),
                )
                .on_click(window.listener_for(entity, move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.open_repo_panel(id, group, Panel::Commit, window, cx);
                }))
                .child(badge_text)
        });

        // Both lanes describe this worktree's local branches. The title bar
        // continues to show the current branch only. Keep empty lanes aligned.
        let sync_badges = repo
            .repository_counts()
            .filter(|c| c.behind > 0 || c.ahead > 0)
            .map(|counts| {
                let lane = |op: RemoteOperation, n: u64| {
                    let pull = op == RemoteOperation::Pull;
                    let color = if count_is_historical {
                        theme().warning
                    } else if pull {
                        theme().link
                    } else {
                        theme().success
                    };
                    let mut slot = div()
                        .min_w(rems(1.45))
                        .text_right()
                        .text_size(rems(0.70))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color));
                    if n == 0 {
                        return slot.into_any_element();
                    }
                    slot = slot.child(if pull {
                        format!("↓{n}")
                    } else {
                        format!("↑{n}")
                    });
                    let Some(summary) = repo.branch_summary.as_ref() else {
                        return slot.into_any_element();
                    };
                    let label = if pull {
                        tr_format!(
                            SidebarBranchPullTotal,
                            count = summary.candidates(op).len(),
                            commits = n
                        )
                    } else {
                        tr_format!(
                            SidebarBranchPushTotal,
                            count = summary.candidates(op).len(),
                            commits = n
                        )
                    };
                    let available = !count_is_historical
                        && !repo.fetching
                        && !self.workspace.writing(id)
                        && !(self.workspace.selected == Some(id) && self.workspace.daily.preparing);
                    let slot = slot
                        .id((
                            if pull {
                                "sidebar-review-pull"
                            } else {
                                "sidebar-review-push"
                            },
                            row_key,
                        ))
                        .line_height(rems(1.25))
                        .rounded(px(4.));
                    if !available {
                        return slot
                            .tooltip(tooltip(if count_is_historical {
                                tr!(SYNC_COUNTS_STALE).to_owned()
                            } else {
                                tr!(WINDOW_BUSY).to_owned()
                            }))
                            .into_any_element();
                    }
                    let summary = summary.clone();
                    let bg = if pull {
                        theme().accent_bg
                    } else {
                        theme().success_bg
                    };
                    slot.role(Role::Button)
                        .aria_label(label.clone())
                        .tooltip(tooltip(label))
                        .tab_index(0)
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(bg)).underline())
                        .focus_visible(move |s| s.bg(rgb(bg)).underline())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(window.listener_for(
                            entity,
                            move |view, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                if event.click_count() == 1 || event.is_keyboard() {
                                    view.request_branch_sync(
                                        summary.clone(),
                                        op,
                                        group,
                                        window,
                                        cx,
                                    );
                                }
                            },
                        ))
                        .into_any_element()
                };
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(2.))
                    .child(lane(RemoteOperation::Pull, counts.behind))
                    .child(lane(RemoteOperation::Push, counts.ahead))
            });

        let nested_counts = match (nested_diverged > 0, nested_dirty > 0) {
            (true, true) => Some(tr_format!(
                SidebarNestedCounts,
                nested_diverged,
                nested_dirty
            )),
            (true, false) => Some(tr_format!(SidebarDiverged, nested_diverged)),
            (false, true) => Some(tr_format!(SidebarModified, nested_dirty)),
            _ => None,
        };
        let nested_summary = (nested_parent.is_none() && nested_total > 0).then(|| {
            let has_alert = nested_diverged > 0 || nested_dirty > 0;
            let badge_text = tr_format!(SidebarSubNestedTotal, nested_total);
            (
                nested_expanded,
                has_alert,
                nested_dirty > 0 && nested_diverged == 0,
                badge_text,
            )
        });

        let branch_label = if repo.branch.is_empty() {
            "—"
        } else {
            &repo.branch
        };

        let more_btn = icon_button(
            ("repo-options", row_key),
            Icon::More,
            tr!(SIDEBAR_REPOSITORY_ACTIONS),
        )
        .size(rems(1.25))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .opacity(if selected { 1. } else { 0. })
        .group_hover("repo-row", |s| s.opacity(1.))
        .on_click(window.listener_for(
            entity,
            move |view, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                view.open_menu(
                    MenuKind::Repository {
                        id,
                        group,
                        nested_parent,
                    },
                    event.position(),
                    window,
                    cx,
                );
            },
        ));

        let drag_name = repo.name.clone();
        let drag_path = repo.target.root.clone();
        let is_container_only = filtering && !matched_self && filtered_child_matches > 0;
        let single_line = !stacked
            && !sidebar_repo_uses_two_lines(
                nested_parent,
                nested_total,
                filtering,
                filter_mode,
                matched_self,
                filtered_child_matches,
            )
            && !repo.historical;

        // An expanded status explanation shares the list slot, but only the
        // repository row itself is a drop target. Measure just that one row.
        let midpoint = inspected.then(|| Rc::new(std::cell::Cell::new(None)));
        let preview_midpoint = midpoint.clone();
        let drop_midpoint = midpoint.clone();
        let list = self.sidebar_list_state.clone();
        // Rows are sorted by folder, so an order only applies between rows of the same one.
        let same_folder = {
            let container = group.and_then(|id| {
                self.workspace
                    .group_containers
                    .get(&id)
                    .map(|c| c.root.clone())
            });
            let root = repo.target.root.clone();
            move |dragged: &DraggedRepo| {
                container.as_ref().is_none_or(|c| {
                    githalo::registry::GroupContainer::folder_under(c, &dragged.path)
                        == githalo::registry::GroupContainer::folder_under(c, &root)
                })
            }
        };
        let can_reorder = same_folder.clone();
        let nested_label = nested_parent.and_then(|parent| self.workspace.nested_label(parent, id));
        let label = gpui::SharedString::from(nested_label.unwrap_or(&repo.name).to_owned());
        let note = self.workspace.repository_note(id);
        let inline_note =
            note.filter(|_| self.show_repository_notes && sidebar_width >= window.rem_size() * 17.);
        let base_row = div()
            .id(("repository", row_key))
            .when(stacked || note.is_some() || nested_label.is_some(), |row| {
                let title = (stacked || nested_label.is_some()).then(|| label.clone());
                let note = note.map(gpui::SharedString::from);
                row.tooltip(super::repository_note::note_tooltip(title, note))
            })
            .group("repo-row")
            .when(cursor, |r| {
                r.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme().link)),
                )
            })
            .role(Role::TreeItem)
            .aria_label(label.clone())
            .aria_description(match (active_write, &repo.issue) {
                (Some(write), _) => format!("{} · {branch_label} · {}", repo.name, write.label),
                (_, Some(issue)) => format!("{} · {branch_label} · {issue}", repo.name),
                _ => format!("{} · {branch_label}", repo.name),
            })
            .aria_selected(selected)
            .tab_index(0)
            .relative()
            .w_full()
            .min_w_0()
            .rounded(px(6.))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(theme().brand_bg)))
            .drag_over::<DraggedRepo>(move |style, dragged, window, _| {
                if dragged.id == id {
                    return style;
                }
                match (dragged.nested_parent, nested_parent) {
                    (Some(parent), None) if parent == id => style.bg(rgb(theme().brand_bg)),
                    (None, Some(_)) if dragged.from != group => style.bg(rgb(theme().brand_bg)),
                    (None, None) if !same_folder(dragged) => {
                        if dragged.from == group {
                            style
                        } else {
                            style.bg(rgb(theme().brand_bg))
                        }
                    }
                    (a, b) if a == b => Edge::for_row(
                        &list,
                        ix,
                        window,
                        preview_midpoint.as_ref().and_then(|m| m.get()),
                    )
                    .highlight(style),
                    _ => style,
                }
            })
            .on_drop::<ExternalPaths>(window.listener_for(
                entity,
                move |view, paths: &ExternalPaths, _, cx| {
                    view.drop_external_paths(paths, group, cx);
                },
            ))
            .on_drop::<DraggedRepo>(window.listener_for(
                entity,
                move |view, dragged: &DraggedRepo, window, cx| {
                    if dragged.id == id {
                        return;
                    }
                    let edge = Edge::for_row(
                        &view.sidebar_list_state,
                        ix,
                        window,
                        drop_midpoint.as_ref().and_then(|m| m.get()),
                    );
                    match (dragged.nested_parent, nested_parent) {
                        // Only siblings can be reordered inside a parent.
                        (Some(drag_parent), Some(target_parent))
                            if drag_parent == target_parent =>
                        {
                            view.reorder_nested_repo(
                                target_parent,
                                dragged.id,
                                Some((id, edge)),
                                cx,
                            );
                        }
                        // Drag nested child onto its own parent row -> pin to top
                        (Some(drag_parent), None) if drag_parent == id => {
                            view.reorder_nested_repo(drag_parent, dragged.id, None, cx);
                        }
                        // Ignore dropping a nested child onto unrelated groups/parents
                        (Some(_), _) => {}
                        // Top-level repo dropped onto another top-level repo
                        (None, None) => {
                            if dragged.from != group {
                                view.drop_repo_to_group(dragged, group, cx);
                            }
                            if can_reorder(dragged) {
                                view.reorder_group_repo(group, dragged.id, Some((id, edge)), cx);
                            }
                        }
                        // Top-level repo dropped onto a nested child row -> move to its group
                        (None, Some(_)) => {
                            view.drop_repo_to_group(dragged, group, cx);
                        }
                    }
                },
            ))
            .on_hover(
                window.listener_for(entity, move |view, hovered: &bool, _, cx| {
                    let hint = hovered
                        .then(|| {
                            view.workspace.repo(id).map(|row| {
                                repo_hover_summary(row, view.workspace.auto_fetch_failed(id))
                            })
                        })
                        .flatten();
                    view.hover_status_row(("repository", row_key), hint, cx);
                }),
            )
            .on_drag(
                DraggedRepo {
                    id,
                    from: group,
                    nested_parent,
                    name: drag_name,
                    path: drag_path,
                    verified_dir: repo.has_status()
                        && !matches!(
                            repo.comparison_issue(),
                            Some(ComparisonIssue::Unavailable | ComparisonIssue::ReadFailed)
                        ),
                },
                |dragged, offset, _, cx| cx.new(|_| DragRepoBadge(dragged.name.clone(), offset)),
            )
            .external_drag_payload(|dragged: &DraggedRepo, _, _| {
                outbound_repo_drag_payload(&dragged.path, dragged.verified_dir)
            })
            .when(selected, |row| row.bg(rgb(theme().brand_bg)))
            .when(selected || activity.is_some(), |row| {
                row.child(selection_bar().bg(rgb(activity.unwrap_or(theme().brand))))
            })
            .hover(move |s| {
                s.bg(rgb(if selected {
                    theme().brand_bg
                } else {
                    theme().hover
                }))
            })
            .focus_visible(|s| s.bg(rgb(theme().active)))
            .on_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    let modifiers = event.modifiers();
                    if view.workspace.repo_batch().is_none()
                        && (modifiers.platform || modifiers.control || modifiers.shift)
                    {
                        cx.stop_propagation();
                        view.pick_repo(id, ix, modifiers.shift, cx);
                    } else {
                        view.request_tab(
                            id,
                            Some(group),
                            event.click_count() >= 2,
                            None,
                            window,
                            cx,
                        );
                    }
                },
            ))
            .on_aux_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    if event.is_right_click() {
                        cx.stop_propagation();
                        view.open_menu(
                            MenuKind::Repository {
                                id,
                                group,
                                nested_parent,
                            },
                            event.position(),
                            window,
                            cx,
                        );
                    }
                },
            ));

        let commit_pill = || {
            div()
                .flex_shrink_0()
                .px(px(5.))
                .py(px(0.5))
                .rounded(px(4.))
                .bg(rgb(theme().brand_bg))
                .border_1()
                .border_color(rgb(theme().brand_border))
                .text_size(rems(0.64))
                .line_height(rems(0.9))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme().brand_text))
                .child(tr!(SIDEBAR_COMMITTING_ACTION))
        };

        let status_dot = || {
            div()
                .size(px(5.5))
                .flex_shrink_0()
                .rounded(px(999.))
                .bg(rgb(if is_transient_status {
                    theme().brand
                } else {
                    theme().warning
                }))
        };

        if single_line {
            let pl = px(if nested_parent.is_some() {
                metrics.nested_row_pl
            } else {
                metrics.top_icon_x
            });
            let mut row_el = base_row
                .h(rems(if nested_parent.is_some() { 1.625 } else { 1.75 }))
                .pl(pl)
                .pr(px(4.))
                .flex()
                .items_center()
                .gap(px(SIDEBAR_ICON_GAP))
                .child(icon(
                    Icon::RepoBook,
                    if selected {
                        theme().brand_text
                    } else if nested_parent.is_some() {
                        theme().subtle
                    } else {
                        theme().muted
                    },
                ))
                .child(
                    elide(label)
                        .text_ellipsis_middle()
                        .text_size(rems(if nested_parent.is_some() {
                            0.78
                        } else {
                            0.8125
                        }))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else if nested_parent.is_some() {
                            FontWeight::NORMAL
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(rgb(theme().text)),
                )
                .child(
                    super::repository_note::with_inline_note(
                        elide(branch_label)
                            .text_size(rems(0.71))
                            .text_color(rgb(if selected {
                                theme().muted
                            } else {
                                theme().subtle
                            })),
                        inline_note,
                        sidebar_width,
                    )
                    .flex_1()
                    .min_w(rems(2.5)),
                )
                .when(committing, |row| row.child(commit_pill()))
                .when(status_label.is_some(), |r| r.child(status_dot()))
                .children(wt_badge)
                .children(local_changes_badge)
                .children(sync_badges)
                .child(more_btn);

            if nested_parent.is_some() {
                row_el = row_el.my(px(0.5));
                return nested_tree_row_shell(metrics, px(0.), row_el).into_any_element();
            }
            return div()
                .w_full()
                .min_w_0()
                .py(px(0.5))
                .child(row_el)
                .into_any_element();
        }

        // 含子仓库胶囊、历史缓存状态或筛选命中说明的仓库行
        let mut header = div()
            .flex()
            .min_w_0()
            .gap(px(SIDEBAR_ICON_GAP))
            .items_center();
        if let Some((expanded, _, _, _)) = &nested_summary {
            let arrow = if *expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            header = header.child(
                div()
                    .id(("toggle-nested", row_key))
                    .role(Role::Button)
                    .aria_label(tr!(SIDEBAR_TOGGLE_NESTED_REPOSITORIES))
                    .tab_index(0)
                    .size(px(18.))
                    .flex_shrink_0()
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .child(icon(arrow, theme().brand))
                    .on_click(window.listener_for(entity, move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.dispatch(Action::ToggleNested(id), cx);
                    })),
            );
        }
        let header = header
            .when(
                !stacked || (nested_summary.is_none() && nested_parent.is_none()),
                |row| {
                    row.child(icon(
                        if nested_summary.is_some() {
                            Icon::Stack
                        } else {
                            Icon::RepoBook
                        },
                        if selected {
                            theme().brand_text
                        } else if is_container_only {
                            theme().subtle
                        } else {
                            theme().muted
                        },
                    ))
                },
            )
            .child(
                super::repository_note::with_inline_note(
                    elide(label)
                        .text_ellipsis_middle()
                        .text_size(rems(if nested_parent.is_some() && stacked {
                            0.78
                        } else {
                            0.8125
                        }))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(rgb(if is_container_only && !selected {
                            theme().muted
                        } else {
                            theme().text
                        })),
                    inline_note,
                    sidebar_width,
                )
                .flex_1(),
            );

        let nested_pill = nested_summary
            .as_ref()
            .map(|(_, has_alert, dirty_only, badge_text)| {
                let (bg, border, fg) = if *dirty_only {
                    (theme().accent_bg, theme().accent_border, theme().link)
                } else if *has_alert {
                    (theme().warn_bg, theme().warn_border, theme().warning)
                } else {
                    (theme().card, theme().border_strong, theme().muted)
                };
                div()
                    .id(("nested-pill", row_key))
                    .flex_shrink_0()
                    .px(px(5.5))
                    .py(px(0.5))
                    .rounded(px(4.))
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(rgb(border))
                    .text_size(rems(0.66))
                    .line_height(rems(0.92))
                    .text_color(rgb(fg))
                    .on_hover(
                        window.listener_for(entity, move |view, hovered: &bool, _, cx| {
                            let tip = hovered.then(|| {
                                let mut segments = Vec::new();
                                if nested_diverged > 0 {
                                    segments.push(tr_format!(SidebarDiverged, nested_diverged));
                                }
                                if nested_dirty > 0 {
                                    segments.push(tr_format!(SidebarModified, nested_dirty));
                                }
                                if segments.is_empty() {
                                    tr_format!(SidebarSubReposTotal, nested_total)
                                } else {
                                    tr_format!(
                                        SidebarSubRepos,
                                        nested_total,
                                        value = segments.join(" · ")
                                    )
                                }
                            });
                            view.set_hovered_hint(tip, cx);
                        }),
                    )
                    .hover(|s| s.border_color(rgb(theme().brand)))
                    .child(badge_text.clone())
                    .on_click(window.listener_for(entity, move |view, _, _, cx| {
                        cx.stop_propagation();
                        view.dispatch(Action::ToggleNested(id), cx);
                    }))
            });

        let branch_indent = if nested_summary.is_some() {
            px(metrics.parent_branch_indent)
        } else if stacked && nested_parent.is_some() {
            px(0.)
        } else {
            px(metrics.leaf_branch_indent)
        };
        let badges = |row: Div| {
            row.when(committing, |row| row.child(commit_pill()))
                .children(wt_badge)
                .children(local_changes_badge)
                .children(sync_badges)
        };
        let branch = elide(branch_label)
            .text_size(rems(0.72))
            .text_color(rgb(if selected {
                theme().muted
            } else {
                theme().subtle
            }));
        let info = || {
            div()
                .flex()
                .ml(branch_indent)
                .items_center()
                .min_w_0()
                .overflow_hidden()
                .gap(px(5.))
        };
        let (first, branch_line, detail) = if stacked {
            // The title owns its line. Reuse the same interactive badges and
            // keep their right edge aligned, including for indented children.
            let first = header
                .h(rems(1.25))
                .when(nested_summary.is_none() && status_label.is_some(), |row| {
                    row.child(status_dot())
                })
                .child(more_btn);
            let line = badges(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .ml(branch_indent)
                    .min_w_0()
                    .h(rems(1.25))
                    .child(branch.flex_1().text_ellipsis_middle()),
            );
            let detail = nested_pill.map(|pill| info().h(rems(1.25)).child(pill));
            (first, Some(line), detail)
        } else {
            (
                badges(header.children(nested_pill)).child(more_btn),
                None,
                Some(info().child(branch)),
            )
        };
        let detail = detail.map(|detail| {
            // A stacked row already shows its own counts beside the branch.
            // Keep the summary for the children, including child-only matches.
            let filter_reason: Option<(String, u32, bool)> = if is_container_only {
                let text = match filter_mode {
                    RepoFilterMode::Dirty => {
                        tr_format!(SidebarModifiedSubRepo, filtered_child_matches)
                    }
                    RepoFilterMode::Diverged => {
                        tr_format!(SidebarSubRepoSync, filtered_child_matches)
                    }
                    RepoFilterMode::All => {
                        tr_format!(SidebarMatchingSubRepo, filtered_child_matches)
                    }
                };
                let fg = if filter_mode == RepoFilterMode::Dirty {
                    theme().link
                } else {
                    theme().brand_text
                };
                Some((text, fg, false))
            } else if stacked {
                None
            } else if filtering && filter_mode == RepoFilterMode::Dirty {
                repo.local_changes.filter(|c| c.files > 0).map(|changes| {
                    let text = if changes.has_conflicts {
                        tr_format!(SidebarFileChangedConflicts, files = changes.files)
                    } else {
                        tr_format!(SidebarFileChanged, files = changes.files)
                    };
                    let fg = if changes.has_conflicts {
                        theme().error
                    } else {
                        theme().link
                    };
                    (text, fg, true)
                })
            } else if filtering
                && filter_mode == RepoFilterMode::Diverged
                && repo_is_live_diverged(repo)
            {
                repo.repository_counts().map(|c| {
                    let text = match (c.behind > 0, c.ahead > 0) {
                        (true, true) => {
                            tr_format!(SidebarPullPush, behind = c.behind, ahead = c.ahead)
                        }
                        (true, false) => {
                            tr_format!(SidebarPull, behind = c.behind)
                        }
                        (false, true) => {
                            tr_format!(SidebarPush, ahead = c.ahead)
                        }
                        (false, false) => String::new(),
                    };
                    (text, theme().brand_text, false)
                })
            } else {
                None
            };
            let show_counts = filter_reason.is_none() && status_label.is_none();
            detail
                .when_some(nested_counts.filter(|_| show_counts), |row, label| {
                    row.child(div().flex_1()).child(
                        elide(label)
                            .text_size(rems(0.68))
                            .text_color(rgb(theme().muted))
                            .max_w(gpui::relative(0.76)),
                    )
                })
                .children(filter_reason.map(|(reason, fg, jump_commit)| {
                    if jump_commit {
                        div()
                            .id(("repo-reason-commit", row_key))
                            .flex_shrink_0()
                            .text_size(rems(0.68))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(fg))
                            .hover(|s| s.underline())
                            .on_click(window.listener_for(entity, move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.open_repo_panel(id, group, Panel::Commit, window, cx);
                            }))
                            .child(reason)
                            .into_any_element()
                    } else {
                        div()
                            .flex_shrink_0()
                            .text_size(rems(0.68))
                            .text_color(rgb(fg))
                            .child(reason)
                            .into_any_element()
                    }
                }))
                .children(status_label.map(|status| {
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(div().size(px(4.5)).rounded(px(2.5)).bg(rgb(
                            if is_transient_status {
                                theme().brand
                            } else {
                                theme().warning
                            },
                        )))
                        .child(
                            div()
                                .text_size(rems(0.68))
                                .text_color(rgb(if is_transient_status {
                                    theme().brand_text
                                } else {
                                    theme().warning
                                }))
                                .child(status),
                        )
                }))
        });

        let row_pl = if nested_summary.is_some() {
            px(SIDEBAR_PARENT_PL)
        } else if nested_parent.is_some() {
            px(metrics.nested_row_pl)
        } else {
            px(metrics.top_icon_x)
        };
        let row_el = base_row
            // Both lines have a fixed height. Give the list a definite size
            // without an intrinsic height pass for each visible repository.
            .when(stacked && !repo.historical, |row| {
                let lines = if nested_summary.is_some() { 3. } else { 2. };
                row.h(window.rem_size() * (1.25 * lines) + px(4.))
            })
            .pl(row_pl)
            .pr(px(4.))
            .py(px(if stacked { 2. } else { 4. }))
            .text_size(rems(0.8125))
            .line_height(rems(1.15))
            .child(first)
            .children(branch_line)
            .children(detail)
            .children(repo.historical_at.filter(|_| repo.historical).map(|time| {
                elide(format!(
                    "{} · {}",
                    tr!(SIDEBAR_CACHED),
                    format_fetch_time(time)
                ))
                .ml(branch_indent)
                .pr(px(5.))
                .text_size(rems(0.66))
                .text_color(rgb(theme().warning))
            }));
        if nested_parent.is_some() {
            return nested_tree_row_shell(metrics, px(0.), row_el.my(px(1.))).into_any_element();
        }
        div()
            .w_full()
            .min_w_0()
            .py(px(1.))
            .when_some(midpoint, |row, center| {
                row.on_children_prepainted(move |bounds, _, _| {
                    center.set(bounds.first().map(|b| b.center().y));
                })
            })
            .child(row_el)
            .into_any_element()
    }

    fn repo_metadata(&self, repo: &RepoRow, cx: &mut Context<Self>) -> AnyElement {
        let time = repo.last_fetch.map(format_fetch_time).unwrap_or_else(|| {
            if repo.upstream_is_local {
                tr!(COMMON_LOCAL).into()
            } else if repo.repository_counts().is_some() {
                tr!(SIDEBAR_UNKNOWN).into()
            } else {
                "—".into()
            }
        });

        let can_bind_upstream =
            repo.upstream.is_none() && !repo.branch.is_empty() && self.daily_can_write();
        let branch_name = repo.branch.clone();

        let upstream_view: AnyElement = if let Some(up) = &repo.upstream {
            elide(up.clone())
                .text_color(rgb(theme().muted))
                .font_weight(FontWeight::MEDIUM)
                .into_any_element()
        } else if can_bind_upstream {
            div()
                .id("footer-bind-upstream")
                .role(Role::Button)
                .tab_index(0)
                .text_color(rgb(theme().warning))
                .hover(|s| s.underline())
                .child(tr!(SIDEBAR_UNSET_BIND))
                .on_click(cx.listener(move |view, _, window, cx| {
                    if let Some(snap) = view.active_branch_snapshot() {
                        let ref_os = OsString::from(format!("refs/heads/{branch_name}"));
                        view.open_set_upstream_dialog(
                            snap,
                            ref_os,
                            branch_name.clone(),
                            None,
                            window,
                            cx,
                        );
                    } else {
                        view.dispatch_daily(DailyAction::LoadBranches, cx);
                    }
                }))
                .into_any_element()
        } else {
            div()
                .text_color(rgb(theme().subtle))
                .child("—")
                .into_any_element()
        };

        div()
            .id("selected-repo-metadata")
            .px(px(10.))
            .py(px(6.))
            .border_t_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().chrome))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .text_size(rems(0.7))
            .text_color(rgb(theme().subtle))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .flex_1()
                    .child(div().flex_shrink_0().child(tr!(COMMON_UPSTREAM)))
                    .child(upstream_view),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(tr!(SIDEBAR_FETCHED))
                    .child(div().text_color(rgb(theme().muted)).child(time)),
            )
            .into_any_element()
    }

    // Keep only the latest viewport while scrolling. Do no Git or filesystem work
    // here, and never walk all the entries of an expanded directory to decorate it.
    fn schedule_ignore_rows(
        &self,
        range: std::ops::Range<usize>,
        entity: &gpui::Entity<Self>,
        cx: &gpui::App,
    ) {
        if range.is_empty() || (range == (0..1) && self.workspace.tree.len() > 1) {
            return; // uniform_list also asks for row zero to measure its height.
        }
        let start = range.start.saturating_sub(48);
        let end = (range.end + 96).min(self.workspace.tree.len());
        self.workspace.remember_project_viewport(start..end);
        let mut cache = self.sidebar_board_cache.project_tree_cache.borrow_mut();
        if cache.pending_ignore_rows.is_some() {
            cache.tree_version = self.workspace.tree_version;
            cache.pending_ignore_rows = Some(start..end);
            return;
        }
        if !range.clone().any(|i| {
            self.workspace
                .tree
                .get(i)
                .is_some_and(|entry| self.workspace.needs_project_ignore(&entry.path))
        }) {
            return;
        }
        cache.tree_version = self.workspace.tree_version;
        cache.pending_ignore_rows = Some(start..end);
        let weak = entity.downgrade();
        let delay = cx
            .background_executor()
            .timer(std::time::Duration::from_millis(32));
        cx.spawn(async move |cx| {
            delay.await;
            let _ = weak.update(cx, |view, _| {
                let mut cache = view.sidebar_board_cache.project_tree_cache.borrow_mut();
                let Some(range) = cache.pending_ignore_rows.take() else {
                    return;
                };
                if cache.tree_version != view.workspace.tree_version
                    || view.workspace.panel != Panel::ProjectFiles
                {
                    return;
                }
                let rows: Vec<_> = range.take(256).collect();
                view.workspace.request_project_ignores(&rows);
            });
        })
        .detach();
    }

    fn project_files(&self, cx: &mut Context<Self>) -> Div {
        let Some(repo) = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
        else {
            return empty(tr!(SIDEBAR_SELECT_REPOSITORY_BROWSE_PROJECT_FILES));
        };
        let filtering = self.file_search_ui.active();
        let visible_empty = self.workspace.tree.is_empty();
        let selected_tree_path = self.file_viewer_ui.selected_tree_path.clone();
        let weak_view = cx.weak_entity();
        let tree = div()
            .id("project-tree")
            .role(Role::Tree)
            .aria_label(tr!(SIDEBAR_PROJECT_FILES_CURRENT_REPOSITORY))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                gpui::uniform_list(
                    "project-entries",
                    self.workspace.tree.len(),
                    move |range, window, cx| {
                        let Some(entity) = weak_view.upgrade() else {
                            return Vec::new();
                        };
                        let view = entity.read(cx);
                        view.schedule_ignore_rows(range.clone(), &entity, cx);
                        range
                            .filter_map(|source_idx| {
                                let entry = view.workspace.tree.get(source_idx)?;
                                let entry_path = entry.path.clone();
                                let name = entry.name.clone();
                                let folder = entry.is_dir;
                                let expanded = entry.expanded;
                                let is_selected = selected_tree_path.as_ref() == Some(&entry_path);
                                let (status, ignored) = if folder {
                                    (None, view.workspace.project_path_ignored(&entry_path))
                                } else {
                                    view.workspace.project_file_decoration(&entry_path)
                                };
                                let ignored_hint = ignored.then(|| {
                                    if folder {
                                        tr!(EDITOR_GIT_IGNORED_FOLDER)
                                    } else {
                                        tr!(EDITOR_GIT_IGNORED_FILE)
                                    }
                                });
                                let dimmed = ignored && !is_selected;
                                let status_color = match status {
                                    Some(FileGitStatus::Modified) => theme().link,
                                    Some(FileGitStatus::Added | FileGitStatus::Untracked) => {
                                        theme().success
                                    }
                                    Some(FileGitStatus::Conflicted) => theme().error,
                                    None if dimmed => theme().subtle,
                                    None => theme().text,
                                };
                                let click_path = entry_path.clone();
                                let menu_path = entry_path.clone();
                                let entry_icon = if folder {
                                    folder_type_icon(&name, expanded)
                                } else {
                                    file_type_icon(&entry_path)
                                }
                                .when(dimmed, |icon| {
                                    icon.text_color(rgb(theme().subtle)).opacity(0.72)
                                });
                                let row = div()
                                    .id(("project-entry", source_idx))
                                    .role(Role::TreeItem)
                                    .aria_label(name.clone())
                                    .when_some(ignored_hint, |el, hint| el.aria_description(hint))
                                    .on_hover(window.listener_for(
                                        &entity,
                                        move |view, hovered: &bool, _, cx| {
                                            view.hover_project_row(source_idx, *hovered, cx);
                                        },
                                    ))
                                    .aria_level(entry.depth + 1)
                                    .w_full()
                                    .aria_selected(is_selected)
                                    .tab_index(0)
                                    .relative()
                                    .flex()
                                    .items_center()
                                    .min_w_0()
                                    .h(rems(1.625))
                                    .mx(px(4.))
                                    .pl(px(6. + 14. * entry.depth.min(8) as f32))
                                    .pr(px(6.))
                                    .gap(px(5.))
                                    .rounded(px(5.))
                                    .text_size(rems(0.8125))
                                    .when(is_selected, |el| {
                                        el.bg(rgb(theme().active)).child(selection_bar())
                                    })
                                    .hover(move |s| {
                                        s.bg(rgb(if is_selected {
                                            theme().active
                                        } else {
                                            theme().hover
                                        }))
                                    })
                                    .focus_visible(|s| s.bg(rgb(theme().hover)))
                                    .child(optional_icon(
                                        folder.then_some(if expanded {
                                            Icon::ChevronDown
                                        } else {
                                            Icon::ChevronRight
                                        }),
                                        theme().subtle,
                                    ))
                                    .child(entry_icon)
                                    .child(
                                        elide(name)
                                            .text_ellipsis_middle()
                                            .flex_1()
                                            .text_color(rgb(status_color)),
                                    )
                                    .when_some(ignored_hint.filter(|_| is_selected), |row, hint| {
                                        row.child(
                                            div()
                                                .id("project-ignored-icon")
                                                .flex_shrink_0()
                                                .h_full()
                                                .flex()
                                                .items_center()
                                                .tooltip(tooltip(hint.to_owned()))
                                                .child(icon_sized(
                                                    Icon::EyeOff,
                                                    theme().muted,
                                                    14. * view.ui_scale as f32 / 100.,
                                                )),
                                        )
                                    })
                                    .when_some(status, |el, st| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(rems(0.7))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(status_color))
                                                .child(st.badge()),
                                        )
                                    })
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        window.listener_for(
                                            &entity,
                                            move |view,
                                                  event: &gpui::MouseDownEvent,
                                                  window,
                                                  cx| {
                                                view.file_viewer_ui.selected_tree_path =
                                                    Some(menu_path.clone());
                                                let menu_target = if folder {
                                                    ProjectEntryMenuTarget::Dir(menu_path.clone())
                                                } else {
                                                    ProjectEntryMenuTarget::File(menu_path.clone())
                                                };
                                                view.open_menu(
                                                    MenuKind::ProjectEntry(menu_target),
                                                    event.position,
                                                    window,
                                                    cx,
                                                );
                                                cx.stop_propagation();
                                            },
                                        ),
                                    );
                                Some(if folder {
                                    row.aria_expanded(expanded).on_click(window.listener_for(
                                        &entity,
                                        move |view, event: &gpui::ClickEvent, _, cx| {
                                            view.file_viewer_ui.selected_tree_path =
                                                Some(click_path.clone());
                                            if event.click_count() == 1 {
                                                view.dispatch(
                                                    Action::ToggleDir(click_path.clone()),
                                                    cx,
                                                );
                                            }
                                        },
                                    ))
                                } else {
                                    row.on_click(window.listener_for(
                                        &entity,
                                        move |view, event: &gpui::ClickEvent, window, cx| {
                                            if event.click_count() >= 2 || event.is_keyboard() {
                                                view.open_project_file_tab(
                                                    click_path.clone(),
                                                    true,
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                view.preview_project_file(
                                                    click_path.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        },
                                    ))
                                })
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.project_scroll)
                .flex_1()
                .min_h_0(),
            );
        div()
            .flex()
            .flex_1()
            .flex_col()
            .min_h_0()
            .child(
                div()
                    .id("project-root")
                    .flex()
                    .items_center()
                    .min_w_0()
                    .h(rems(2.375))
                    .flex_shrink_0()
                    .pl(px(10.))
                    .pr(px(6.))
                    .gap(px(5.))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(folder_type_icon(&repo.name, true))
                    .child(
                        elide(repo.name.clone())
                            .text_ellipsis_middle()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        icon_button("project-new-file", Icon::Add, tr!(COMMON_NEW_FILE_ACTION))
                            .size(px(23.))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_project_entry_form(
                                    ProjectEntryFormKind::NewFile,
                                    std::path::PathBuf::new(),
                                    None,
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        icon_button(
                            "project-reload-tree",
                            Icon::Reload,
                            tr!(SIDEBAR_REFRESH_PROJECT_FILES),
                        )
                        .size(px(23.))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.dispatch(Action::ReloadProjectTree, cx);
                        })),
                    )
                    .child(
                        icon_button(
                            "project-collapse-all",
                            Icon::CollapseAll,
                            tr!(SIDEBAR_COLLAPSE_ALL_FOLDERS),
                        )
                        .size(px(23.))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.dispatch(Action::CollapseAllProjectDirs, cx);
                        })),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|view, event: &gpui::MouseDownEvent, window, cx| {
                            view.open_menu(
                                MenuKind::ProjectEntry(ProjectEntryMenuTarget::Root),
                                event.position,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(
                div().px(px(8.)).py(px(6.)).flex_shrink_0().child(
                    div()
                        .h(px(26.))
                        .px(px(7.))
                        .gap(px(5.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .bg(rgb(theme().card))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .child(icon(Icon::Search, theme().subtle))
                        .child(
                            div()
                                .key_context("ProjectSearch")
                                .on_action(cx.listener(|view, _: &PaletteUp, _, cx| {
                                    view.step_file_search(false, cx)
                                }))
                                .on_action(cx.listener(|view, _: &PaletteDown, _, cx| {
                                    view.step_file_search(true, cx)
                                }))
                                .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                                    view.open_search_hit(window, cx)
                                }))
                                .flex_1()
                                .min_w_0()
                                .child(self.file_viewer_ui.tree_filter.clone()),
                        )
                        .when(filtering, |bar| {
                            bar.child(
                                icon_button(
                                    "clear-project-filter",
                                    Icon::Close,
                                    tr!(SIDEBAR_CLEAR_FILE_FILTER),
                                )
                                .size(px(17.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.file_viewer_ui
                                            .tree_filter
                                            .update(cx, |f, cx| f.clear(window, cx));
                                    },
                                )),
                            )
                        }),
                ),
            )
            .child(if filtering {
                self.file_search_panel(tree, cx).into_any_element()
            } else if visible_empty {
                empty(if self.workspace.tree_loading {
                    tr!(SIDEBAR_LOADING_PROJECT_FILES_ACTION)
                } else if self.workspace.message.is_some() {
                    tr!(SIDEBAR_PROJECT_FILES_UNAVAILABLE)
                } else {
                    tr!(SIDEBAR_NO_FILES_DISPLAY_REPOSITORY)
                })
                .into_any_element()
            } else {
                tree.into_any_element()
            })
            .when(
                !filtering && self.workspace.tree_loading && !self.workspace.tree.is_empty(),
                |panel| {
                    panel.child(
                        div()
                            .px(px(10.))
                            .pb(px(6.))
                            .text_color(rgb(theme().subtle))
                            .child(tr!(SIDEBAR_LOADING_DIRECTORY_ACTION)),
                    )
                },
            )
    }
}

fn sidebar_repo_uses_two_lines(
    nested_parent: Option<WorktreeId>,
    nested_total: usize,
    filtering: bool,
    filter_mode: RepoFilterMode,
    matched_self: bool,
    filtered_child_matches: usize,
) -> bool {
    nested_parent.is_none()
        && (nested_total > 0
            || (filtering
                && (filter_mode != RepoFilterMode::All
                    || (!matched_self && filtered_child_matches > 0))))
}

fn sidebar_row_same_slot(a: &SidebarRow, b: &SidebarRow) -> bool {
    match (a, b) {
        (
            SidebarRow::GroupHeader { group_id: ga, .. },
            SidebarRow::GroupHeader { group_id: gb, .. },
        ) => ga == gb,
        (
            SidebarRow::FolderHeader {
                group: ga,
                name: na,
                ..
            },
            SidebarRow::FolderHeader {
                group: gb,
                name: nb,
                ..
            },
        ) => ga == gb && na == nb,
        (
            SidebarRow::Repo {
                id: ia,
                detail: da,
                group: ga,
                nested_parent: pa,
                nested_total: ta,
                matched_self: msa,
                filtered_child_matches: fca,
                filter_mode: ma,
                filtering: fa,
                ..
            },
            SidebarRow::Repo {
                id: ib,
                detail: db,
                group: gb,
                nested_parent: pb,
                nested_total: tb,
                matched_self: msb,
                filtered_child_matches: fcb,
                filter_mode: mb,
                filtering: fb,
                ..
            },
        ) => {
            ia == ib
                && da.map(|d| d.inspection.extra_height())
                    == db.map(|d| d.inspection.extra_height())
                && ga == gb
                && pa == pb
                // In the narrow layout only parents have the child summary line.
                && (*ta > 0) == (*tb > 0)
                && sidebar_repo_uses_two_lines(*pa, *ta, *fa, *ma, *msa, *fca)
                    == sidebar_repo_uses_two_lines(*pb, *tb, *fb, *mb, *msb, *fcb)
        }
        (
            SidebarRow::ScanningNested {
                parent_id: pa,
                group: ga,
            },
            SidebarRow::ScanningNested {
                parent_id: pb,
                group: gb,
            },
        ) => pa == pb && ga == gb,
        (
            SidebarRow::DiscoveredNested {
                parent_id: pa,
                group: ga,
                ..
            },
            SidebarRow::DiscoveredNested {
                parent_id: pb,
                group: gb,
                ..
            },
        ) => pa == pb && ga == gb,
        (
            SidebarRow::NestedControls {
                parent_id: pa,
                group: ga,
                ..
            },
            SidebarRow::NestedControls {
                parent_id: pb,
                group: gb,
                ..
            },
        ) => pa == pb && ga == gb,
        (SidebarRow::BackgroundDirtyScanning, SidebarRow::BackgroundDirtyScanning) => true,
        _ => false,
    }
}

fn sidebar_row_shapes_match(old: &[SidebarRow], new: &[SidebarRow]) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new.iter())
            .all(|(a, b)| sidebar_row_same_slot(a, b))
}

fn repo_hover_summary(repo: &RepoRow, fetch_failed: bool) -> String {
    let branch = if repo.branch.is_empty() {
        "—"
    } else {
        &repo.branch
    };
    let comparison = match &repo.upstream {
        Some(upstream) => format!("{branch} → {upstream}"),
        None => branch.to_owned(),
    };
    let mut parts = vec![repo.name.clone(), comparison];
    if let Some(changes) = repo.local_changes
        && changes.files > 0
    {
        parts.push(if changes.has_conflicts {
            tr_format!(SidebarLocalChangeConflicts, files = changes.files)
        } else {
            tr_format!(SidebarLocalChange, files = changes.files)
        });
    }
    if let Some(counts) = repo.repository_counts()
        && (counts.behind > 0 || counts.ahead > 0)
    {
        parts.push(format!("↓{} ↑{}", counts.behind, counts.ahead));
    }
    if repo.summary_failed {
        parts.push(tr!(SYNC_COUNTS_STALE).to_owned());
    } else if repo.branch_summary.as_ref().is_some_and(|s| s.incomplete) {
        parts.push(tr!(SYNC_COUNTS_PARTIAL).to_owned());
    }
    if fetch_failed {
        parts.push(tr!(SIDEBAR_AUTO_FETCH_FAILED).to_owned());
    }
    if let Some(at) = repo.last_fetch {
        parts.push(tr_format!(
            SidebarAutoFetchLast,
            time = format_fetch_time(at)
        ));
    }
    if let Some(issue) = &repo.issue {
        parts.push(issue.clone());
    }
    if let Some(wsl) = githalo::wsl::parse_wsl_path(&repo.target.root) {
        parts.push(format!("WSL2 ({})", wsl.distro));
    }
    if let Some(proxy_summary) =
        githalo::proxy::effective_proxy_for(Some(&repo.target.root)).hover_summary()
    {
        parts.push(proxy_summary);
    }
    let display_root = githalo::platform::display_path(&repo.target.root);
    let root_str = display_root.to_string_lossy();
    parts.push(super::abbreviate_home_path(&root_str));
    parts.join("  ·  ")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use githalo::worktree::{SyncCounts, SyncStatus, WorktreeId, WorktreeTarget};

    use super::*;

    pub(super) fn fake_repo(
        id: i64,
        name: &str,
        branch: &str,
        counts: Option<SyncCounts>,
        issue: Option<&str>,
    ) -> RepoRow {
        let mut row = RepoRow::test_stub(WorktreeTarget {
            id: WorktreeId::new(id).unwrap(),
            root: PathBuf::from(format!("/work/projects/{name}")),
            path_revision: 1,
        });
        row.name = name.to_owned();
        row.name_lower = name.to_lowercase();
        row.path_lower = row.target.root.to_string_lossy().to_lowercase();
        row.branch = branch.to_owned();
        row.counts = counts;
        row.issue = issue.map(str::to_owned);
        row
    }

    #[test]
    fn nested_children_prioritize_diverged_then_blocking_issue_then_alphabetical() {
        let mut alpha_detached = RepoRow::test_with_status(
            WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root: "/work/projects/ab-test".into(),
                path_revision: 1,
            },
            SyncStatus::DetachedHead {
                head_oid: "84af1777".repeat(5),
            },
        );
        // Sorting depends on the snapshot, even if the wording changes.
        alpha_detached.issue = Some("HEAD is not on a branch".into());
        let beta_synced = fake_repo(
            2,
            "base-api",
            "main",
            Some(SyncCounts {
                ahead: 0,
                behind: 0,
            }),
            None,
        );
        let gamma_push = fake_repo(
            3,
            "z-push-only",
            "feat/a",
            Some(SyncCounts {
                ahead: 2,
                behind: 0,
            }),
            None,
        );
        let delta_both = fake_repo(
            4,
            "m-both-diverged",
            "release/1",
            Some(SyncCounts {
                ahead: 3,
                behind: 2,
            }),
            None,
        );
        let err_repo = fake_repo(
            5,
            "k-fetch-failed",
            "main",
            None,
            Some("Fetch 失败（timeout）"),
        );

        let mut list = vec![
            &beta_synced,
            &alpha_detached,
            &err_repo,
            &gamma_push,
            &delta_both,
        ];
        sort_nested_children(&mut list, None, None, true);
        let names: Vec<&str> = list.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "m-both-diverged",
                "z-push-only",
                "k-fetch-failed",
                "ab-test",
                "base-api",
            ]
        );
    }

    #[test]
    fn custom_nested_order_pins_favorite_children_while_keeping_diverged_first() {
        let a_synced = fake_repo(1, "ab-test", "main", None, None);
        let b_synced = fake_repo(2, "base-api", "main", None, None);
        let z_fav = fake_repo(3, "z-favorite", "main", None, None);
        let y_fav = fake_repo(4, "y-second-fav", "main", None, None);
        let m_diverged = fake_repo(
            5,
            "m-diverged",
            "main",
            Some(SyncCounts {
                ahead: 1,
                behind: 0,
            }),
            None,
        );
        let d_diverged_fav = fake_repo(
            6,
            "d-diverged-fav",
            "main",
            Some(SyncCounts {
                ahead: 1,
                behind: 0,
            }),
            None,
        );

        let mut list = vec![
            &a_synced,
            &b_synced,
            &z_fav,
            &y_fav,
            &m_diverged,
            &d_diverged_fav,
        ];
        // User pinned: z-favorite (3), y-second-fav (4), d-diverged-fav (6)
        sort_nested_children(&mut list, Some(&[3, 4, 6]), None, true);
        let names: Vec<&str> = list.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                // Tier 0: diverged repos always float first, and pinned diverged wins tie
                "d-diverged-fav",
                "m-diverged",
                // Tier 2 (custom): user-ordered synced repos come ahead of alphabetical synced
                "z-favorite",
                "y-second-fav",
                // Tier 2 (default): remaining synced repos in alphabetical order
                "ab-test",
                "base-api",
            ]
        );
    }

    #[test]
    fn group_repo_custom_order_reorders_known_ids_and_preserves_unranked_tail() {
        let mut members = vec![
            WorktreeId::new(1).unwrap(),
            WorktreeId::new(2).unwrap(),
            WorktreeId::new(3).unwrap(),
            WorktreeId::new(4).unwrap(),
        ];
        apply_group_repo_order(&mut members, Some(&[4, 999, 2]));
        let ids: Vec<i64> = members.into_iter().map(WorktreeId::get).collect();
        assert_eq!(ids, vec![4, 2, 1, 3]);
    }

    #[test]
    fn visible_nested_slice_keeps_selected_child_even_past_fold_limit() {
        let repos: Vec<RepoRow> = (1..=15)
            .map(|i| fake_repo(i, &format!("repo-{i:02}"), "main", None, None))
            .collect();
        let refs: Vec<&RepoRow> = repos.iter().collect();
        let selected_id = WorktreeId::new(14).unwrap();
        let visible = select_visible_nested_children(&refs, 10, Some(selected_id));
        assert_eq!(visible.len(), 10);
        assert!(visible.iter().any(|r| r.target.id == selected_id));
    }

    fn search_row(id: i64, matched_self: bool) -> SidebarRow {
        SidebarRow::Repo {
            detail: None,
            id: WorktreeId::new(id).unwrap(),
            group: None,
            nested_parent: None,
            selected: false,
            nested_total: 0,
            nested_diverged: 0,
            nested_dirty: 0,
            nested_expanded: false,
            matched_self,
            filtered_child_matches: 0,
            filter_mode: RepoFilterMode::All,
            filtering: true,
        }
    }

    #[test]
    fn batch_selection_uses_displayed_rows_even_without_a_search_query() {
        let mut plain = search_row(8, true);
        if let SidebarRow::Repo { filtering, .. } = &mut plain {
            *filtering = false;
        }
        let rows = [
            plain,
            SidebarRow::BackgroundDirtyScanning,
            search_row(2, false),
            search_row(4, true),
            search_row(1, true),
        ];
        let ids = |rows: &[SidebarRow]| {
            multi::batch_members(rows)
                .map(WorktreeId::get)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&rows), [8, 4, 1]);
        assert_eq!(ids(&rows[..=3]), [8, 4]);
        assert_eq!(ids(&rows[3..]), [4, 1]);
    }

    #[test]
    fn keyboard_search_skips_containers_wraps_and_preserves_target_on_refresh() {
        let row = search_row;
        let mut search = RepoSearch::default();
        assert!(search.step(true).is_none());
        let rows = [
            row(1, false),
            row(2, true),
            SidebarRow::BackgroundDirtyScanning,
            row(3, true),
        ];
        search.rebuild(&rows, true);
        assert_eq!(search.current().unwrap().0, 1);
        assert_eq!(search.step(false), Some(3));
        assert_eq!(search.step(true), Some(1));
        search.rebuild(&[row(3, true), row(2, true)], false);
        assert_eq!(search.current().unwrap().1, WorktreeId::new(2).unwrap());
        search.rebuild(&[row(3, true)], true);
        assert_eq!(search.current().unwrap().1, WorktreeId::new(3).unwrap());
        search.rebuild(&[row(1, false)], true);
        assert!(search.current().is_none());
    }

    #[test]
    fn repo_filter_supports_multi_token_and_diverged_mode() {
        let auth = fake_repo(
            1,
            "base-auth",
            "release/31.34",
            Some(SyncCounts {
                ahead: 1,
                behind: 0,
            }),
            None,
        );
        let skin = fake_repo(
            2,
            "base-skin",
            "release/31.34",
            Some(SyncCounts {
                ahead: 0,
                behind: 0,
            }),
            None,
        );

        let query = RepoFilter::new("projects base", RepoFilterMode::All);
        assert!(query.matches(&auth));
        assert!(query.matches(&skin));

        let branch_only = RepoFilter::new("31.34", RepoFilterMode::All);
        assert!(!branch_only.matches(&auth));

        let diverged_query = RepoFilter::new("base", RepoFilterMode::Diverged);
        assert!(diverged_query.matches(&auth));
        assert!(!diverged_query.matches(&skin));
    }

    #[test]
    fn outbound_repo_drag_payload_accepts_existing_dirs_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("README.md");
        std::fs::write(&file, "hello").expect("write file");
        let missing = dir.path().join("missing-repo");

        let payload = outbound_repo_drag_payload(dir.path(), dir.path().is_dir())
            .expect("existing dir payload");
        let ExternalDragPayload::Files(paths) = payload;
        assert_eq!(paths.entries(), &[(dir.path().to_path_buf(), true)]);
        assert!(outbound_repo_drag_payload(&file, file.is_dir()).is_none());
        assert!(outbound_repo_drag_payload(&missing, missing.is_dir()).is_none());
    }

    #[test]
    fn dirty_nested_children_float_to_top_alongside_diverged_and_match_active_filter() {
        let mut z_dirty = fake_repo(1, "z-local-edit", "main", None, None);
        z_dirty.local_changes = Some(githalo::git::LocalChangesCount {
            files: 3,
            has_conflicts: false,
        });
        let a_clean = fake_repo(2, "a-clean", "main", None, None);
        let b_pinned = fake_repo(3, "b-pinned", "main", None, None);
        let m_diverged = fake_repo(
            4,
            "m-diverged",
            "main",
            Some(SyncCounts {
                ahead: 1,
                behind: 0,
            }),
            None,
        );

        let mut list = vec![&a_clean, &b_pinned, &z_dirty, &m_diverged];
        // 用户将 b-pinned (3) 与 z-local-edit (1) 置顶
        sort_nested_children(&mut list, Some(&[3, 1]), None, true);
        let names: Vec<&str> = list.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["z-local-edit", "m-diverged", "b-pinned", "a-clean"]
        );

        let dirty_filter = RepoFilter::new("", RepoFilterMode::Dirty);
        assert!(dirty_filter.matches(&z_dirty));
        assert!(!dirty_filter.matches(&m_diverged));
        assert!(!dirty_filter.matches(&a_clean));

        let diverged_filter = RepoFilter::new("", RepoFilterMode::Diverged);
        assert!(!diverged_filter.matches(&z_dirty));
        assert!(diverged_filter.matches(&m_diverged));
        assert!(!diverged_filter.matches(&a_clean));
    }

    #[test]
    fn repo_filter_dirty_and_diverged_modes_stay_isolated_and_skip_historical() {
        let mut dirty_only = fake_repo(1, "dirty-only", "main", None, None);
        dirty_only.local_changes = Some(githalo::git::LocalChangesCount {
            files: 4,
            has_conflicts: false,
        });

        let live_diverged = fake_repo(
            2,
            "live-diverged",
            "main",
            Some(SyncCounts {
                ahead: 2,
                behind: 0,
            }),
            None,
        );

        let mut historical_diverged = fake_repo(
            3,
            "cached-diverged",
            "main",
            Some(SyncCounts {
                ahead: 1,
                behind: 1,
            }),
            None,
        );
        historical_diverged.historical = true;

        let mut both_historical_and_dirty = fake_repo(
            4,
            "dirty-with-cached-sync",
            "main",
            Some(SyncCounts {
                ahead: 1,
                behind: 0,
            }),
            None,
        );
        both_historical_and_dirty.historical = true;
        both_historical_and_dirty.local_changes = Some(githalo::git::LocalChangesCount {
            files: 1,
            has_conflicts: true,
        });

        let dirty_mode = RepoFilter::new("", RepoFilterMode::Dirty);
        assert!(dirty_mode.matches(&dirty_only));
        assert!(!dirty_mode.matches(&live_diverged));
        assert!(!dirty_mode.matches(&historical_diverged));
        assert!(dirty_mode.matches(&both_historical_and_dirty));

        let diverged_mode = RepoFilter::new("", RepoFilterMode::Diverged);
        assert!(!diverged_mode.matches(&dirty_only));
        assert!(diverged_mode.matches(&live_diverged));
        assert!(!diverged_mode.matches(&historical_diverged));
        assert!(!diverged_mode.matches(&both_historical_and_dirty));
    }

    #[test]
    fn sidebar_row_same_slot_detects_height_changes_for_filter_rows_and_footer() {
        let id = WorktreeId::new(10).unwrap();
        let parent_id = WorktreeId::new(1).unwrap();

        let top_all = SidebarRow::Repo {
            detail: None,
            id,
            group: None,
            nested_parent: None,
            selected: false,
            nested_total: 0,
            nested_diverged: 0,
            nested_dirty: 0,
            nested_expanded: false,
            matched_self: true,
            filtered_child_matches: 0,
            filter_mode: RepoFilterMode::All,
            filtering: false,
        };
        let top_dirty = SidebarRow::Repo {
            detail: None,
            id,
            group: None,
            nested_parent: None,
            selected: false,
            nested_total: 0,
            nested_diverged: 0,
            nested_dirty: 0,
            nested_expanded: false,
            matched_self: true,
            filtered_child_matches: 0,
            filter_mode: RepoFilterMode::Dirty,
            filtering: true,
        };
        assert!(!sidebar_row_same_slot(&top_all, &top_dirty));
        let mut parent = top_dirty.clone();
        if let SidebarRow::Repo { nested_total, .. } = &mut parent {
            *nested_total = 5;
        }
        assert!(!sidebar_row_same_slot(&top_dirty, &parent));
        let mut updated = parent.clone();
        if let SidebarRow::Repo {
            nested_dirty,
            nested_diverged,
            ..
        } = &mut updated
        {
            *nested_dirty = 1;
            *nested_diverged = 3;
        }
        assert!(sidebar_row_same_slot(&parent, &updated));

        let child_all = SidebarRow::Repo {
            detail: None,
            id,
            group: None,
            nested_parent: Some(parent_id),
            selected: false,
            nested_total: 0,
            nested_diverged: 0,
            nested_dirty: 0,
            nested_expanded: false,
            matched_self: true,
            filtered_child_matches: 0,
            filter_mode: RepoFilterMode::All,
            filtering: false,
        };
        let child_dirty = SidebarRow::Repo {
            detail: None,
            id,
            group: None,
            nested_parent: Some(parent_id),
            selected: false,
            nested_total: 0,
            nested_diverged: 0,
            nested_dirty: 0,
            nested_expanded: false,
            matched_self: true,
            filtered_child_matches: 0,
            filter_mode: RepoFilterMode::Dirty,
            filtering: true,
        };
        assert!(sidebar_row_same_slot(&child_all, &child_dirty));

        let bg_scanning = SidebarRow::BackgroundDirtyScanning;
        assert!(sidebar_row_same_slot(
            &bg_scanning,
            &SidebarRow::BackgroundDirtyScanning
        ));
        assert!(!sidebar_row_same_slot(&top_dirty, &bg_scanning));
    }

    #[test]
    fn fetch_header_reserves_the_counter_and_cancel_at_each_scale() {
        for scale in [0.8, 1., 1.25, 1.3] {
            let layout = |width: f32, extra, total| {
                batch_header_layout(px(width * scale), scale, extra, total)
            };
            assert_eq!(layout(385., false, 82), BatchHeaderLayout::Full);
            assert_eq!(
                layout(DEFAULT_SIDEBAR_MIN_WIDTH, false, 82),
                BatchHeaderLayout::Full
            );
            assert_eq!(layout(300., true, 82), BatchHeaderLayout::Compact);
            assert_eq!(layout(216., true, 500), BatchHeaderLayout::Counter);
            assert_eq!(layout(216., false, 7), BatchHeaderLayout::Counter);
        }
    }

    #[test]
    fn default_sidebar_width_shows_counts_on_all_four_tabs() {
        for zh in [true, false] {
            for scale in [1.0, 1.25] {
                let mode = sidebar_tab_layout_mode(DEFAULT_SIDEBAR_MIN_WIDTH * scale, scale, zh);
                assert!(!mode.tight);
                assert!([4, 1, 1, 1].into_iter().all(|count| mode.fits_count(count)));
            }
        }
    }

    #[test]
    fn tab_layout_keeps_space_for_badges_and_falls_back_individually() {
        for w in [270.0, 295.0, 310.0, 320.0] {
            let mode = sidebar_tab_layout_mode(w, 1.0, true);
            assert_eq!(mode.badge_slot_width(), TAB_BADGE_DOT_WIDTH);
            assert!(!mode.fits_count(1));
            assert!(!mode.tight, "width {w} must keep full tab labels");
        }

        let normal = sidebar_tab_layout_mode(336.0, 1.0, true);
        assert!(normal.fits_count(4));
        assert!(normal.fits_count(45));
        assert!(!normal.fits_count(120));
        assert!(normal.badge_slot_width() >= numeric_badge_width(45));

        let wide = sidebar_tab_layout_mode(365.0, 1.0, true);
        assert!(wide.fits_count(120));
        assert_eq!(wide.badge_slot_width(), TAB_BADGE_MAX_WIDTH);

        let narrow = sidebar_tab_layout_mode(220.0, 1.0, true);
        assert!(narrow.tight);
        assert_eq!(narrow.badge_slot_width(), TAB_BADGE_DOT_WIDTH);
    }

    #[test]
    fn narrow_rows_use_a_scale_aware_breakpoint_and_compact_child_indent() {
        for scale in [0.9, 1., 1.1, 1.2, 1.3] {
            let rem = px(16. * scale);
            assert!(stacked_repo_rows(px(216. * scale), rem));
            assert!(stacked_repo_rows(rem * 19. - px(1.), rem));
            assert!(!stacked_repo_rows(rem * 19., rem));
            assert!(!stacked_repo_rows(
                px(DEFAULT_SIDEBAR_MIN_WIDTH * scale),
                rem
            ));
            let m = sidebar_tree_metrics(f32::from(rem), true);
            let center = SIDEBAR_PARENT_PL + SIDEBAR_TOGGLE_BTN_W * 0.5;
            assert!((m.nested_guide_x + 0.5 - center).abs() <= 0.5);
            let child = m.nested_guide_x + 1. + SIDEBAR_NESTED_GUIDE_GAP + m.nested_row_pl;
            assert!(child > m.top_text_x && child < m.top_text_x + f32::from(rem));
            assert_eq!(m.top_text_x, SIDEBAR_PARENT_PL + m.parent_branch_indent);
        }
    }

    #[test]
    fn sidebar_tree_metrics_aligns_nested_children_under_parent_title() {
        for rem_px in [13.6_f32, 16.0, 20.0] {
            let m = sidebar_tree_metrics(rem_px, false);
            assert_eq!(m.top_icon_x, 30.0);
            assert!(
                (m.parent_branch_indent + SIDEBAR_PARENT_PL - m.top_text_x).abs() < 0.01,
                "parent branch indent misaligned at rem={rem_px}"
            );
            assert!(
                (m.leaf_branch_indent + m.top_icon_x - m.top_text_x).abs() < 0.01,
                "leaf branch indent misaligned at rem={rem_px}"
            );
            assert!(
                m.nested_guide_x > m.top_icon_x && m.nested_guide_x < m.top_icon_x + rem_px,
                "guide line should sit under parent icon at rem={rem_px}"
            );
            let child_icon_x = m.nested_guide_x + 1.0 + SIDEBAR_NESTED_GUIDE_GAP + m.nested_row_pl;
            assert!(
                (child_icon_x - m.top_text_x).abs() < 0.01,
                "child icon ({child_icon_x}) should align with parent title ({}) at rem={rem_px}",
                m.top_text_x
            );
            assert!(
                child_icon_x - m.top_icon_x >= 16.0,
                "child icon must clearly indent right of parent icon at rem={rem_px}"
            );
            assert!(m.nested_row_pl >= 4.0);
        }

        let default = sidebar_tree_metrics(16.0, false);
        assert_eq!(default.nested_guide_x, 37.0);
        assert_eq!(default.top_text_x, 50.0);
        assert_eq!(default.nested_row_pl, 6.0);
    }
}
