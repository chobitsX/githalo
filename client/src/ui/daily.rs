mod edit;
mod merge_review;
mod selection;
use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use selection::{CommitRows, FileSelection, SelectionTicket};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use githalo::branch_ops::RemoteOperation;
use githalo::diff_apply;
use githalo::diff_text::DiffEncoding;
use githalo::staging::{
    self, ChangeDiff, ChangeKind, ChangesSnapshot, CommitOptions, CommitScope, DiffSide, FileChange,
};
use githalo::workspace::{Action, DailyAction, Panel, RepoOpAction, ReviewKind, WorktreeId};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, ClipboardItem, Context, CursorStyle, Div, Entity, Focusable, FontWeight,
    ListHorizontalSizingBehavior, MouseButton, Pixels, Role, ScrollStrategy, Stateful, Toggled,
    UniformListScrollHandle, Window, div, prelude::*, px, rems, rgb, uniform_list,
};

use super::FullscreenDiffSource;
use super::components::*;
use super::file_icons::{file_type_icon, folder_type_icon};
use super::file_viewer::reveal_in_file_manager;
use super::history::{
    DiffActionTone, DiffBlockActions, DiffBlockKind, DiffRulerMode, ParsedPatch,
    SplitActionColumns, SplitDiffRow, UnifiedGutter, attach_diff_selection_handlers,
    attach_split_hscroll_handlers, diff_overview_ruler, split_column_header_with_center,
    split_horizontal_scrollbar_with_center,
};

const MAX_WORKING_UNDO_STEPS: usize = 20;
const MAX_WORKING_UNDO_BYTES: usize = 5 * 1024 * 1024;

fn working_unstaged_revert_tooltip(kind: DiffBlockKind) -> String {
    let mod_key = if cfg!(target_os = "macos") {
        "⌥"
    } else {
        "Ctrl"
    };
    match kind {
        DiffBlockKind::Modified => {
            tr_format!(CommitRevertBlockIndexHoldAppend, mod_key)
        }
        DiffBlockKind::Added => tr!(COMMIT_REVERT_ADDED_LINES_INDEX).to_owned(),
        DiffBlockKind::Removed => tr!(COMMIT_RESTORE_DELETED_LINES_INDEX).to_owned(),
    }
}

fn working_unstaged_stage_tooltip(_kind: DiffBlockKind) -> String {
    tr!(COMMIT_STAGE_DIFF_BLOCK).to_owned()
}

fn working_staged_unstage_tooltip(_kind: DiffBlockKind) -> String {
    tr!(COMMIT_UNSTAGE_DIFF_BLOCK_RESTORE_INDEX_HEAD).to_owned()
}

fn working_empty_tooltip(_kind: DiffBlockKind) -> String {
    String::new()
}
use super::operations::ReviewDialog;
use super::overlay::{Dialog, MenuKind, Overlay, menu_item, menu_rule};
use super::{CommitAndPushNow, CommitNow, DesktopView, TextField, text_field};

const DEFAULT_DRAFT_HEIGHT: f32 = 92.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CheckState {
    Unchecked,
    Partial,
    Checked,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum CommitGroupKind {
    Changes,
    Unversioned,
    Staged,
    Unstaged,
}

impl CommitGroupKind {
    fn key(self) -> &'static str {
        match self {
            Self::Changes => "g:changes",
            Self::Unversioned => "g:unversioned",
            Self::Staged => "g:staged",
            Self::Unstaged => "g:unstaged",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Changes => tr!(COMMIT_CHANGES),
            Self::Unversioned => tr!(COMMIT_UNVERSIONED_FILES),
            Self::Staged => tr!(COMMON_STAGED),
            Self::Unstaged => tr!(COMMON_UNSTAGED),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PathInclusion {
    IncludeAll,
    Exclude,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct CommitTreeStats {
    checked_count: usize,
    partial_count: usize,
    checked_non_conflicted_count: usize,
    tracked_unstaged: usize,
    untracked: usize,
}

fn commit_button_label(amend: bool, staged: bool, count: usize) -> String {
    if amend {
        return tr!(COMMIT_AMEND_COMMIT).to_owned();
    }
    let scope = if staged {
        tr!(COMMIT_STAGED)
    } else {
        tr!(COMMIT_CHECKED)
    };
    if count == 0 {
        scope.to_owned()
    } else {
        format!("{scope} ({count})")
    }
}

pub(super) fn skipped_checks_notice() -> Div {
    let label = tr!(COMMIT_SKIPPING_PRE_COMMIT_COMMIT_MSG_CHECKS);
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .min_w_0()
        .px(px(7.))
        .py(px(4.))
        .rounded(px(5.))
        .bg(rgb(theme().warn_bg))
        .text_color(rgb(theme().warning))
        .text_size(px(11.))
        .child(
            elide(label)
                .id("skipped-commit-checks")
                .flex_1()
                .tooltip(tooltip(label.to_owned())),
        )
}

// Checking a hunk targets the stage/unstage action. The main commit action
// remains scoped to the index or the file selection in the merged list.
fn hunk_scope_hint(side: DiffSide, staged: bool, inclusion: Option<PathInclusion>) -> &'static str {
    match (staged, inclusion, side) {
        (false, Some(PathInclusion::IncludeAll), _) => {
            tr!(COMMIT_WHOLE_FILE_INCLUDED)
        }
        (false, Some(PathInclusion::Exclude), _) => tr!(COMMIT_FILE_UNCHECKED_EXCLUDED_COMMIT),
        (_, _, DiffSide::Unstaged) => tr!(COMMIT_SELECTED_HUNKS_ARE_UNSTAGED_EXCLUDED),
        (_, _, DiffSide::Staged) => tr!(COMMIT_ALL_STAGED_HUNKS_FILE_ARE_INCLUDED),
    }
}

fn effective_merged_check_state(
    has_staged: bool,
    has_unstaged: bool,
    override_state: Option<PathInclusion>,
) -> CheckState {
    match override_state {
        Some(PathInclusion::IncludeAll) => CheckState::Checked,
        Some(PathInclusion::Exclude) => CheckState::Unchecked,
        None => match (has_staged, has_unstaged) {
            (true, false) => CheckState::Checked,
            (true, true) => CheckState::Partial,
            (false, _) => CheckState::Unchecked,
        },
    }
}

#[derive(Clone, Debug)]
struct MergedChange {
    path: PathBuf,
    previous_path: Option<PathBuf>,
    staged: Option<FileChange>,
    unstaged: Option<FileChange>,
    state: CheckState,
    display_kind: ChangeKind,
    is_untracked: bool,
    preferred_side: DiffSide,
}

impl MergedChange {
    fn from_pair(
        staged: Option<FileChange>,
        unstaged: Option<FileChange>,
        override_state: Option<PathInclusion>,
    ) -> Option<Self> {
        let primary = unstaged.as_ref().or(staged.as_ref())?;
        let path = primary.path.clone();
        let previous_path = staged
            .as_ref()
            .and_then(|f| f.previous_path.clone())
            .or_else(|| unstaged.as_ref().and_then(|f| f.previous_path.clone()));
        let is_untracked = staged.is_none()
            && unstaged
                .as_ref()
                .is_some_and(|f| matches!(f.kind, ChangeKind::Untracked));
        let is_conflicted = staged
            .as_ref()
            .is_some_and(|s| matches!(s.kind, ChangeKind::Conflicted(_)))
            || unstaged
                .as_ref()
                .is_some_and(|u| matches!(u.kind, ChangeKind::Conflicted(_)));
        let state = if is_conflicted {
            CheckState::Unchecked
        } else {
            effective_merged_check_state(staged.is_some(), unstaged.is_some(), override_state)
        };
        let display_kind = match (&staged, &unstaged) {
            (_, Some(u)) if matches!(u.kind, ChangeKind::Conflicted(_)) => u.kind.clone(),
            (Some(s), _) if matches!(s.kind, ChangeKind::Conflicted(_)) => s.kind.clone(),
            (Some(s), None) => s.kind.clone(),
            (_, Some(u)) => u.kind.clone(),
            (None, None) => return None,
        };
        let preferred_side = if unstaged.is_some() {
            DiffSide::Unstaged
        } else {
            DiffSide::Staged
        };
        Some(Self {
            path,
            previous_path,
            staged,
            unstaged,
            state,
            display_kind,
            is_untracked,
            preferred_side,
        })
    }

    fn from_single(side: DiffSide, file: FileChange) -> Self {
        let is_untracked = side == DiffSide::Unstaged && matches!(file.kind, ChangeKind::Untracked);
        let state = match side {
            DiffSide::Staged => CheckState::Checked,
            DiffSide::Unstaged => CheckState::Unchecked,
        };
        let display_kind = file.kind.clone();
        let path = file.path.clone();
        let previous_path = file.previous_path.clone();
        let (staged, unstaged) = match side {
            DiffSide::Staged => (Some(file), None),
            DiffSide::Unstaged => (None, Some(file)),
        };
        Self {
            path,
            previous_path,
            staged,
            unstaged,
            state,
            display_kind,
            is_untracked,
            preferred_side: side,
        }
    }
}

#[derive(Clone, Debug)]
enum CommitTreeRow {
    Group {
        kind: CommitGroupKind,
        collapse_key: String,
        expanded: bool,
        file_count: usize,
        state: CheckState,
    },
    Directory {
        group: CommitGroupKind,
        collapse_key: String,
        dir_prefix: String,
        display_name: String,
        depth: usize,
        expanded: bool,
        file_count: usize,
        state: CheckState,
    },
    File {
        depth: usize,
        entry: MergedChange,
        show_parent_hint: bool,
    },
}

#[derive(Default)]
struct DirNode {
    stats: (usize, usize, usize),
    dirs: BTreeMap<String, DirNode>,
    files: Vec<MergedChange>,
}

impl DirNode {
    fn insert(&mut self, components: &[String], entry: MergedChange) {
        // Accumulate subtree counts on insertion. Expanding a group never
        // rescans all descendants just to draw each ancestor's checkbox.
        let mut node = self;
        for (level, name) in components.iter().enumerate() {
            let (total, checked, partial) = &mut node.stats;
            *total += 1;
            *checked += usize::from(entry.state == CheckState::Checked);
            *partial += usize::from(entry.state == CheckState::Partial);
            if level == 64 {
                node = node.dirs.entry(components[level..].join("/")).or_default();
                break;
            }
            node = node.dirs.entry(name.clone()).or_default();
        }
        node.stats.0 += 1;
        node.stats.1 += usize::from(entry.state == CheckState::Checked);
        node.stats.2 += usize::from(entry.state == CheckState::Partial);
        node.files.push(entry);
    }

    fn flatten(
        &self,
        group: CommitGroupKind,
        prefix: &str,
        depth: usize,
        collapsed: &HashSet<String>,
        rows: &mut Vec<CommitTreeRow>,
    ) {
        for (name, child) in &self.dirs {
            // Compact middle single-child directories (e.g. `部署运维/测试环境/releases`)
            let mut label = name.clone();
            let mut current = child;
            while current.files.is_empty() && current.dirs.len() == 1 {
                let (sub_name, sub_node) = current.dirs.iter().next().unwrap();
                label.push('/');
                label.push_str(sub_name);
                current = sub_node;
            }
            let full_path = if prefix.is_empty() {
                label.clone()
            } else {
                format!("{prefix}/{label}")
            };
            let collapse_key = format!("d:{}:{full_path}", group.key());
            let expanded = !collapsed.contains(&collapse_key);
            let (total, checked, partial) = current.stats;
            let state = combine_check_state(total, checked, partial);
            rows.push(CommitTreeRow::Directory {
                group,
                collapse_key,
                dir_prefix: full_path.clone(),
                display_name: label,
                depth,
                expanded,
                file_count: total,
                state,
            });
            if expanded {
                current.flatten(group, &full_path, depth + 1, collapsed, rows);
            }
        }
        for file in &self.files {
            rows.push(CommitTreeRow::File {
                depth,
                entry: file.clone(),
                show_parent_hint: false,
            });
        }
    }
}

/// 按需从当前快照收集指定分组（或目录前缀）下的文件路径，避免在树构建与每帧渲染中复制全量路径。
fn collect_group_paths(
    snapshot: &ChangesSnapshot,
    staging_view: bool,
    group: CommitGroupKind,
    dir_prefix: Option<&str>,
) -> Vec<PathBuf> {
    let matches_dir = |path: &Path| -> bool {
        let Some(prefix) = dir_prefix else {
            return true;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        let parent_str = parent.to_string_lossy();
        let norm = parent_str.replace('\\', "/");
        norm == prefix || norm.starts_with(&format!("{prefix}/"))
    };
    if staging_view {
        let list = match group {
            CommitGroupKind::Staged => &snapshot.staged,
            CommitGroupKind::Unstaged => &snapshot.unstaged,
            _ => return Vec::new(),
        };
        return list
            .iter()
            .filter(|f| matches_dir(&f.path))
            .map(|f| f.path.clone())
            .collect();
    }
    let mut staged_paths: HashSet<&Path> = HashSet::with_capacity(snapshot.staged.len());
    let mut out = Vec::new();
    match group {
        CommitGroupKind::Changes => {
            for f in &snapshot.staged {
                if matches_dir(&f.path) && staged_paths.insert(f.path.as_path()) {
                    out.push(f.path.clone());
                }
            }
            for f in &snapshot.unstaged {
                if !matches!(f.kind, ChangeKind::Untracked)
                    && matches_dir(&f.path)
                    && staged_paths.insert(f.path.as_path())
                {
                    out.push(f.path.clone());
                }
            }
        }
        CommitGroupKind::Unversioned => {
            for f in &snapshot.staged {
                staged_paths.insert(f.path.as_path());
            }
            for f in &snapshot.unstaged {
                if matches!(f.kind, ChangeKind::Untracked)
                    && !staged_paths.contains(f.path.as_path())
                    && matches_dir(&f.path)
                {
                    out.push(f.path.clone());
                }
            }
        }
        _ => {}
    }
    out
}

fn combine_check_state(total: usize, checked: usize, partial: usize) -> CheckState {
    if total == 0 || (checked == 0 && partial == 0) {
        CheckState::Unchecked
    } else if checked == total && partial == 0 {
        CheckState::Checked
    } else {
        CheckState::Partial
    }
}

fn build_commit_tree_rows(
    snapshot: &ChangesSnapshot,
    staging_view: bool,
    group_by_dir: bool,
    collapsed: &HashSet<String>,
    overrides: Option<&BTreeMap<PathBuf, PathInclusion>>,
) -> (Vec<CommitTreeRow>, CommitTreeStats) {
    let mut rows = Vec::new();
    let mut stats = CommitTreeStats::default();
    for file in &snapshot.unstaged {
        match file.kind {
            ChangeKind::Conflicted(_) => {}
            ChangeKind::Untracked => stats.untracked += 1,
            _ => stats.tracked_unstaged += 1,
        }
    }
    let groups: Vec<(CommitGroupKind, Vec<MergedChange>)> = if staging_view {
        let staged: Vec<MergedChange> = snapshot
            .staged
            .iter()
            .cloned()
            .map(|f| MergedChange::from_single(DiffSide::Staged, f))
            .collect();
        let unstaged: Vec<MergedChange> = snapshot
            .unstaged
            .iter()
            .cloned()
            .map(|f| MergedChange::from_single(DiffSide::Unstaged, f))
            .collect();
        stats.checked_count = snapshot.staged.len();
        stats.checked_non_conflicted_count = snapshot
            .staged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .count();
        vec![
            (CommitGroupKind::Staged, staged),
            (CommitGroupKind::Unstaged, unstaged),
        ]
    } else {
        let mut by_path: BTreeMap<PathBuf, (Option<FileChange>, Option<FileChange>)> =
            BTreeMap::new();
        for f in &snapshot.staged {
            by_path.entry(f.path.clone()).or_default().0 = Some(f.clone());
        }
        for f in &snapshot.unstaged {
            by_path.entry(f.path.clone()).or_default().1 = Some(f.clone());
        }
        let mut changes = Vec::new();
        let mut unversioned = Vec::new();
        for (path, (staged, unstaged)) in by_path {
            let ov = overrides.and_then(|map| map.get(&path).copied());
            if let Some(entry) = MergedChange::from_pair(staged, unstaged, ov) {
                if matches!(entry.state, CheckState::Checked | CheckState::Partial) {
                    stats.checked_count += 1;
                    if entry.state == CheckState::Partial {
                        stats.partial_count += 1;
                    }
                    if !matches!(entry.display_kind, ChangeKind::Conflicted(_)) {
                        stats.checked_non_conflicted_count += 1;
                    }
                }
                if entry.is_untracked {
                    unversioned.push(entry);
                } else {
                    changes.push(entry);
                }
            }
        }
        let mut out = Vec::new();
        if !changes.is_empty() {
            out.push((CommitGroupKind::Changes, changes));
        }
        if !unversioned.is_empty() {
            out.push((CommitGroupKind::Unversioned, unversioned));
        }
        out
    };

    for (kind, entries) in groups {
        let total = entries.len();
        let checked = entries
            .iter()
            .filter(|e| e.state == CheckState::Checked)
            .count();
        let partial = entries
            .iter()
            .filter(|e| e.state == CheckState::Partial)
            .count();
        let state = combine_check_state(total, checked, partial);
        let group_key = kind.key().to_owned();
        let group_expanded = !collapsed.contains(&group_key);

        rows.push(CommitTreeRow::Group {
            kind,
            collapse_key: group_key.clone(),
            expanded: group_expanded,
            file_count: total,
            state,
        });
        if !group_expanded || entries.is_empty() {
            continue;
        }

        let base_depth = 1;

        if group_by_dir {
            let mut root = DirNode::default();
            for entry in entries {
                let parts: Vec<String> = entry
                    .path
                    .parent()
                    .map(|p| {
                        p.components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned())
                            .filter(|s| !s.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                root.insert(&parts, entry);
            }
            root.flatten(kind, "", base_depth, collapsed, &mut rows);
        } else {
            for entry in entries {
                rows.push(CommitTreeRow::File {
                    depth: base_depth,
                    entry,
                    show_parent_hint: true,
                });
            }
        }
    }

    (rows, stats)
}

fn collect_all_collapsible_keys(
    snapshot: &ChangesSnapshot,
    staging_view: bool,
    group_by_dir: bool,
) -> HashSet<String> {
    let empty = HashSet::new();
    let (rows, _) = build_commit_tree_rows(snapshot, staging_view, group_by_dir, &empty, None);
    rows.into_iter()
        .filter_map(|row| match row {
            CommitTreeRow::Directory { collapse_key, .. } => Some(collapse_key),
            _ => None,
        })
        .collect()
}

#[derive(Clone)]
pub(super) enum WorkingChangeMenuTarget {
    Selection {
        snapshot: Arc<ChangesSnapshot>,
        stage: bool,
        count: usize,
        ticket: SelectionTicket,
    },
    File {
        side: DiffSide,
        file: FileChange,
        is_staged: bool,
        is_unstaged: bool,
        is_untracked: bool,
        check_state: CheckState,
    },
    Group {
        title: String,
        paths: Vec<PathBuf>,
        state: CheckState,
        all_untracked: bool,
    },
}

/// Format the shared button and context menu label for a batch of at least two files.
fn selection_label(stage: bool, count: usize) -> String {
    if stage {
        tr_format!(CommitStageSelection, count)
    } else {
        tr_format!(CommitUnstageSelection, count)
    }
}

#[derive(Default)]
struct CommitTreeCache {
    selection: Option<FileSelection>,
    ticket: SelectionTicket,
    preparing: Option<gpui::Task<()>>,
    displayed: Option<Arc<ChangesSnapshot>>,
    build: Option<gpui::Task<()>>,
    snapshot: Option<Weak<ChangesSnapshot>>,
    staging_view: bool,
    group_by_dir: bool,
    collapsed_version: u64,
    inclusion_version: u64,
    rows: Option<Arc<CommitRows>>,
    stats: CommitTreeStats,
}

const MAX_WORKING_UNDO_TOTAL_BYTES: usize = 16 * 1024 * 1024;

struct WorkingViewport {
    worktree: WorktreeTarget,
    side: DiffSide,
    path: PathBuf,
    split: bool,
    scroll: UniformListScrollHandle,
}

pub(super) struct DailyUi {
    edit: Option<edit::WorkingEdit>,
    opening: Option<(Arc<ChangeDiff>, gpui::Task<()>)>,
    before_fullscreen: Option<WorkingViewport>,
    worktree: Option<WorktreeTarget>,
    drafts: BTreeMap<(WorktreeId, u64), Entity<TextField>>,
    merge_drafts: BTreeMap<(WorktreeId, u64), merge_review::Draft>,
    recent_messages: Vec<String>,
    last_commit: Option<u64>,
    amend: bool,
    selected_hunks: BTreeSet<usize>,
    collapsed: HashSet<String>,
    collapsed_version: u64,
    inclusion_overrides: BTreeMap<(WorktreeId, u64), BTreeMap<PathBuf, PathInclusion>>,
    inclusion_version: u64,
    last_pruned_snapshot: Option<Weak<ChangesSnapshot>>,
    tree_cache: std::cell::RefCell<CommitTreeCache>,
    files_scroll: UniformListScrollHandle,
    patch_scroll: UniformListScrollHandle,
    patch: Option<WorkingPatch>,
    encoding_override: Option<(PathBuf, DiffEncoding)>,
    patch_loader: super::history::PatchLoader,
    pub(super) review_loader: super::history::PatchLoader,
    hold: Option<(u64, gpui::Task<()>)>,
    diff_block_idx: usize,
    applying_block: bool,
    local_undo_target: Option<(WorktreeTarget, PathBuf)>,
    local_undo_stack: Vec<Option<Vec<u8>>>,
    pub(super) draft_height: Pixels,
    pub(super) compact_composer_open: bool,
    pub(super) draft_drag: Option<(Pixels, Pixels)>,
    pub(super) review_patch: Option<(u64, super::history::ReadOnlyDiff)>,
}

impl DailyUi {
    pub(super) fn working_patch_ref(&self) -> Option<&ParsedPatch> {
        self.patch.as_ref().map(|p| p.patch.as_ref())
    }

    pub(super) fn working_patch_rc(&self) -> Option<Rc<ParsedPatch>> {
        self.patch.as_ref().map(|p| p.patch.clone())
    }
}

impl Default for DailyUi {
    fn default() -> Self {
        Self {
            worktree: None,
            drafts: BTreeMap::new(),
            merge_drafts: BTreeMap::new(),
            recent_messages: Vec::new(),
            last_commit: None,
            amend: false,
            selected_hunks: BTreeSet::new(),
            collapsed: HashSet::new(),
            collapsed_version: 0,
            inclusion_overrides: BTreeMap::new(),
            inclusion_version: 0,
            last_pruned_snapshot: None,
            tree_cache: std::cell::RefCell::new(CommitTreeCache::default()),
            files_scroll: UniformListScrollHandle::new(),
            patch_scroll: UniformListScrollHandle::new(),
            before_fullscreen: None,
            edit: None,
            opening: None,
            patch: None,
            encoding_override: None,
            patch_loader: Default::default(),
            review_loader: Default::default(),
            hold: None,
            diff_block_idx: 0,
            applying_block: false,
            local_undo_target: None,
            local_undo_stack: Vec::new(),
            draft_height: px(DEFAULT_DRAFT_HEIGHT),
            compact_composer_open: false,
            draft_drag: None,
            review_patch: None,
        }
    }
}

fn working_encoding_label(encoding: DiffEncoding) -> &'static str {
    match encoding {
        DiffEncoding::Auto => tr!(DIFF_DISPLAY_ENCODING_AUTO),
        DiffEncoding::Utf8 => tr!(EDITOR_ENCODING_UTF8),
        DiffEncoding::Gbk => tr!(EDITOR_ENCODING_GBK),
        DiffEncoding::Gb18030 => tr!(EDITOR_ENCODING_GB18030),
    }
}

struct WorkingPatch {
    diff: Arc<ChangeDiff>,
    encoding: DiffEncoding,
    patch: Rc<ParsedPatch>,
    headers: BTreeMap<usize, usize>,
    split_headers: BTreeMap<usize, usize>,
}

impl WorkingPatch {
    fn from_prepared(
        diff: Arc<ChangeDiff>,
        encoding: DiffEncoding,
        data: super::history::PatchData,
    ) -> (Self, Option<super::history::DiffSyntaxJob>) {
        let (patch, job) = data.finish();
        let mut hunks = diff.hunks.iter();
        let mut headers = BTreeMap::new();
        for (index, line) in patch.lines.iter().enumerate() {
            if line.text.starts_with("@@ ")
                && let Some(hunk) = hunks.next()
            {
                headers.insert(index, hunk.id);
            }
        }
        let mut split_headers = BTreeMap::new();
        for (index, row) in patch.split_rows.iter().enumerate() {
            if let SplitDiffRow::Banner {
                hunk_order: Some(order),
                ..
            } = row
                && let Some(hunk) = diff.hunks.get(*order)
            {
                split_headers.insert(index, hunk.id);
            }
        }
        (
            Self {
                diff,
                encoding,
                patch: Rc::new(patch),
                headers,
                split_headers,
            },
            job,
        )
    }
}

impl DesktopView {
    fn working_ignore_whitespace_banner(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let t = theme();
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(rems(1.))
            .py(px(5.))
            .bg(rgb(t.diff_hunk_bg))
            .border_b_1()
            .border_color(rgb(t.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .flex_1()
                    .child(icon_sized(Icon::Compare, t.warning, 13.))
                    .child(
                        elide(tr!(COMMIT_IGNORE_WHITESPACE_ACTIVE_ONLY_WHOLE_FILE_STAGE))
                            .text_size(px(11.5))
                            .text_color(rgb(t.text)),
                    ),
            )
            .child(
                command_button(
                    if id == "fs-working-ignore-ws-banner" {
                        "fs-working-disable-ignore-ws"
                    } else {
                        "working-disable-ignore-ws"
                    },
                    tr!(COMMIT_SHOW_WHITESPACE_DIFFS),
                    false,
                    true,
                )
                .h(px(22.))
                .text_size(px(11.))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.set_diff_ignore_whitespace(false, cx);
                })),
            )
    }

    pub(super) fn commit_options(&self) -> CommitOptions {
        CommitOptions {
            sign_off: self.commit_sign_off,
            no_verify: self.commit_no_verify,
        }
    }

    pub(super) fn sync_commit_draft_height(&mut self, cx: &mut Context<Self>) {
        let height = Some(self.daily_ui.draft_height);
        for draft in self.daily_ui.drafts.values() {
            draft.update(cx, |field, cx| field.set_height(height, cx));
        }
    }

    pub(super) fn active_worktree(&self) -> Option<&WorktreeTarget> {
        self.workspace.active_target()
    }

    pub(super) fn daily_can_write(&self) -> bool {
        !self.workspace.active_repo_unavailable()
            && self
                .workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .is_some_and(|repo| {
                    !repo.fetching
                        && !self.workspace.writing(repo.target.id)
                        && !self.workspace.daily.preparing
                })
    }

    pub(super) fn dispatch_daily(&mut self, action: DailyAction, cx: &mut Context<Self>) {
        // A preview opened outside the tree (context menu, fullscreen
        // navigation) must not leave an unrelated selection behind.
        let cache = self.daily_ui.tree_cache.get_mut();
        let reset = match &action {
            DailyAction::CloseChange => true,
            DailyAction::OpenChange { side, path, .. } => {
                cache.selection.as_ref().is_some_and(|s| {
                    *side != s.side
                        || cache.rows.as_ref().and_then(|r| s.preview(r)) != Some(path.as_path())
                })
            }
            _ => false,
        };
        if reset {
            cache.selection = None;
            cache.invalidate_selection();
        }
        self.dispatch(Action::Daily(action), cx);
    }

    pub(super) fn sync_daily_view(&mut self, cx: &mut Context<Self>) {
        self.sync_direct_action(cx);
        self.sync_merge_draft(cx);
        if self.workspace.daily.display_changes().is_none() {
            *self.daily_ui.tree_cache.get_mut() = CommitTreeCache::default();
        }
        let worktree = self.active_worktree().cloned();
        if self.daily_ui.worktree != worktree {
            *self.daily_ui.tree_cache.get_mut() = CommitTreeCache::default();
            self.daily_ui.worktree = worktree;
            self.daily_ui.encoding_override = None;
            self.daily_ui.amend = false;
            self.pending_push_commit = None;
            self.daily_ui.collapsed.clear();
            self.daily_ui.files_scroll = UniformListScrollHandle::new();
            self.daily_ui.local_undo_target = None;
            self.daily_ui.local_undo_stack.clear();
            self.daily_ui.applying_block = false;
        }
        let workspace = &self.workspace;
        self.daily_ui
            .drafts
            .retain(|(id, revision), _| is_valid_daily_key(workspace, *id, *revision));
        self.daily_ui
            .inclusion_overrides
            .retain(|(id, revision), _| is_valid_daily_key(workspace, *id, *revision));
        if !self.daily_ui.merge_drafts.is_empty() {
            self.daily_ui
                .merge_drafts
                .retain(|(id, revision), _| is_valid_daily_key(workspace, *id, *revision));
        }
        if let Some(receipt) = &self.workspace.last_commit
            && self.daily_ui.last_commit != Some(receipt.id)
        {
            self.daily_ui.last_commit = Some(receipt.id);
            if self.active_worktree() == Some(&receipt.worktree) {
                // A rejected hook leaves the draft and Amend mode intact for retry.
                self.daily_ui.amend = false;
            }
            let receipt_key = draft_key(&receipt.worktree);
            if let Some(map) = self.daily_ui.inclusion_overrides.get_mut(&receipt_key) {
                let before = map.len();
                map.retain(|_, inclusion| *inclusion == PathInclusion::Exclude);
                let changed = map.len() != before;
                if map.is_empty() {
                    self.daily_ui.inclusion_overrides.remove(&receipt_key);
                }
                if changed {
                    self.daily_ui.inclusion_version =
                        self.daily_ui.inclusion_version.wrapping_add(1);
                }
            }
            let committed_msg = receipt.message.trim().to_owned();
            if !committed_msg.is_empty() {
                self.daily_ui
                    .recent_messages
                    .retain(|m| m != &committed_msg);
                self.daily_ui.recent_messages.insert(0, committed_msg);
                self.daily_ui.recent_messages.truncate(15);
            }
            if let Some(draft) = self.daily_ui.drafts.get(&draft_key(&receipt.worktree))
                && draft.read(cx).text() == receipt.message
            {
                draft.update(cx, TextField::reset);
            }
            if let Some(pending_target) = self.pending_push_commit.take()
                && pending_target == receipt.worktree
                && self.active_worktree() == Some(&pending_target)
            {
                self.overlay = Some(Overlay::Dialog(Dialog::GitReview {
                    picker: None,
                    remote: Some(super::operations::RemoteReviewState::new(cx)),
                    kind: ReviewDialog::Push {
                        force_with_lease: false,
                        up_to: None,
                        branch_ref: None,
                    },
                    target: pending_target.clone(),
                }));
                self.workspace
                    .dispatch(Action::Daily(DailyAction::PrepareRemote {
                        target: pending_target,
                        kind: RemoteOperation::Push,
                        branch_ref: None,
                    }));
            }
        }
        if let Some(target) = &self.pending_push_commit
            && !self.workspace.writing(target.id)
            && self.workspace.daily.error.is_some()
        {
            self.pending_push_commit = None;
        }
        if let Some((pending_target, expected_ref)) = self.pending_pull_after_switch.clone() {
            let stale_or_failed = self.active_worktree() != Some(&pending_target)
                || self.workspace.daily.error.is_some();
            if stale_or_failed {
                self.pending_pull_after_switch = None;
            } else if !self.workspace.writing(pending_target.id)
                && let Some(snap) = self.active_branch_snapshot()
            {
                self.pending_pull_after_switch = None;
                if self.overlay.is_none() && snap.branch_ref() == Some(expected_ref.as_os_str()) {
                    self.overlay = Some(Overlay::Dialog(Dialog::GitReview {
                        picker: None,
                        remote: Some(super::operations::RemoteReviewState::new(cx)),
                        kind: ReviewDialog::Pull {
                            strategy: self.default_pull_strategy,
                            branch_ref: None,
                        },
                        target: pending_target.clone(),
                    }));
                    self.workspace
                        .dispatch(Action::Daily(DailyAction::PrepareRemote {
                            target: pending_target,
                            kind: RemoteOperation::Pull,
                            branch_ref: None,
                        }));
                }
            }
        }
        if self.workspace.panel == Panel::Commit
            && self.active_merge().is_none()
            && let Some(worktree) = &self.daily_ui.worktree
        {
            let draft_height = self.daily_ui.draft_height;
            let draft = self
                .daily_ui
                .drafts
                .entry(draft_key(worktree))
                .or_insert_with(|| {
                    let draft = cx.new(|cx| {
                        let mut field = TextField::multiline(msg::COMMIT_MESSAGE_PLACEHOLDER, cx);
                        field.set_height(Some(draft_height), cx);
                        field
                    });
                    cx.subscribe(&draft, |view, field, _: &text_field::Changed, cx| {
                        if view.draft() == Some(&field) && !field.read(cx).text().is_empty() {
                            view.retain_active_tab();
                        }
                        cx.notify();
                    })
                    .detach();
                    draft
                });
            if self.daily_ui.amend
                && let Some((msg_target, head_msg)) = self.workspace.repo_ops.head_message.take()
                && &msg_target == worktree
                && draft.read(cx).text().trim().is_empty()
            {
                draft.update(cx, |field, cx| field.set_text(head_msg, cx));
            }
        }
        let request = self.workspace.daily.preview_request();
        let diff = self.workspace.daily.display_diff();
        let holding = self.workspace.daily.diff_loading
            && diff.is_none()
            && self
                .daily_ui
                .patch
                .as_ref()
                .is_some_and(|p| Some(&p.diff.worktree) == self.active_worktree());
        if !holding {
            self.daily_ui.hold = None;
        } else if self
            .daily_ui
            .hold
            .as_ref()
            .is_none_or(|(id, _)| *id != request)
        {
            // The previous patch and its own header stay paired for a short
            // transition. The model has already invalidated its write token.
            self.daily_ui.hold = Some((
                request,
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(160))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        if view.workspace.daily.preview_request() == request
                            && view.workspace.daily.diff_loading
                        {
                            view.daily_ui.patch = None;
                            view.sync_daily_view(cx);
                            cx.notify();
                        }
                    });
                }),
            ));
        }
        if diff.is_none() {
            self.daily_ui.patch_loader.cancel();
        }
        if let Some((path, _)) = &self.daily_ui.encoding_override
            && self
                .workspace
                .daily
                .selection
                .as_ref()
                .is_none_or(|(_, selected)| selected != path)
        {
            self.daily_ui.encoding_override = None;
            self.daily_ui.patch_loader.cancel();
        }
        let encoding = self.working_diff_encoding();
        let previous = self.daily_ui.patch.as_ref().map(|patch| &patch.diff);
        let encoding_stale = self
            .daily_ui
            .patch
            .as_ref()
            .is_some_and(|patch| patch.encoding != encoding);
        let current_tab = githalo::code_style::tab_size();
        let tab_stale = self
            .daily_ui
            .patch
            .as_ref()
            .is_some_and(|patch| patch.patch.tab_size != current_tab);
        let changed = !same_arc(previous, diff);
        if !holding && (changed || tab_stale || encoding_stale) {
            let same_file_and_side = match (previous, diff) {
                (Some(prev), Some(next)) => {
                    prev.worktree == next.worktree
                        && prev.side == next.side
                        && prev.file.path == next.file.path
                }
                _ => false,
            };
            if let Some(diff) = diff.cloned() {
                let data = self.daily_ui.patch_loader.prepare_with(
                    request,
                    &diff,
                    |d| encoding != DiffEncoding::Auto || super::history::large_patch(&d.text),
                    move |d, tab| {
                        super::history::PatchData::parse(
                            &d.display_text(encoding),
                            Some(&d.file.path),
                            tab,
                        )
                    },
                    DesktopView::sync_daily_view,
                    cx,
                );
                if let Some(data) = data {
                    let (working, job) = WorkingPatch::from_prepared(diff, encoding, data);
                    self.schedule_patch_highlight(&working.patch, job, cx);
                    self.daily_ui.patch = Some(working);
                } else if changed {
                    self.daily_ui.patch = None;
                }
            } else {
                self.daily_ui.patch = None;
            }
            if changed {
                self.daily_ui.selected_hunks.clear();
            }
            if !same_file_and_side && !tab_stale {
                self.daily_ui.diff_block_idx = 0;
                self.daily_ui.patch_scroll = UniformListScrollHandle::new();
            }
            // Clear undo stack when switching to a different file or repository.
            if let Some((undo_wt, undo_path)) = &self.daily_ui.local_undo_target {
                let matches_current = self
                    .workspace
                    .daily
                    .selection
                    .as_ref()
                    .is_some_and(|(_, sel_path)| sel_path == undo_path)
                    && self.active_worktree() == Some(undo_wt);
                if !matches_current {
                    self.daily_ui.local_undo_target = None;
                    self.daily_ui.local_undo_stack.clear();
                }
            }
        }
        let review = self.workspace.daily.review.as_ref();
        if !matches!(review.map(|r| &r.kind), Some(ReviewKind::Commit { .. })) {
            self.daily_ui.review_loader.cancel();
        }
        let review_stale = match (self.daily_ui.review_patch.as_ref(), review) {
            (Some((id, patch)), Some(rev)) => *id != rev.id || patch.patch.tab_size != current_tab,
            (None, Some(rev)) => matches!(rev.kind, ReviewKind::Commit { .. }),
            (Some(_), None) => true,
            (None, None) => false,
        };
        if review_stale {
            self.daily_ui.review_patch = review.cloned().and_then(|review| match &review.kind {
                ReviewKind::Commit { preview, .. } => {
                    let data = self.daily_ui.review_loader.prepare(
                        review.id,
                        preview,
                        |p| &p.text,
                        None,
                        DesktopView::sync_daily_view,
                        cx,
                    )?;
                    Some((review.id, super::history::ReadOnlyDiff::new(data, cx)))
                }
                ReviewKind::Remote(_) => None,
            });
        }
        if let Some(snapshot) = self.workspace.daily.changes.clone() {
            let already_pruned = self
                .daily_ui
                .last_pruned_snapshot
                .as_ref()
                .is_some_and(|prev| prev.ptr_eq(&Arc::downgrade(&snapshot)));
            if !already_pruned {
                self.daily_ui.last_pruned_snapshot = Some(Arc::downgrade(&snapshot));
                self.prune_inclusion_overrides(&snapshot);
            }
        } else {
            self.daily_ui.last_pruned_snapshot = None;
        }
        self.restore_working_viewport();
        self.apply_pending_fullscreen_scroll(FullscreenDiffSource::Working);
    }

    pub(super) fn capture_working_viewport(&mut self) -> Option<usize> {
        let current = self.daily_ui.patch.as_ref()?;
        if self.workspace.daily.diff_loading
            || !same_arc(self.workspace.daily.diff.as_ref(), Some(&current.diff))
        {
            return None;
        }
        let scroll = std::mem::take(&mut self.daily_ui.patch_scroll);
        let top = super::history::first_visible_diff_row(&scroll);
        self.daily_ui.before_fullscreen = Some(WorkingViewport {
            worktree: current.diff.worktree.clone(),
            side: current.diff.side,
            path: current.diff.file.path.clone(),
            split: self.diff_side_by_side,
            scroll,
        });
        current.patch.change_line_at(top, self.diff_side_by_side)
    }

    fn restore_working_viewport(&mut self) {
        let Some(saved) = &self.daily_ui.before_fullscreen else {
            return;
        };
        if self.active_worktree() != Some(&saved.worktree)
            || !self
                .workspace
                .daily
                .selection
                .as_ref()
                .is_some_and(|(side, path)| *side == saved.side && path == &saved.path)
        {
            self.daily_ui.before_fullscreen = None;
            return;
        }
        if self.fullscreen_diff.is_none()
            && !self.workspace.daily.diff_loading
            && !self.daily_ui.patch_loader.pending()
            && let Some(saved) = self.daily_ui.before_fullscreen.take()
            && saved.split == self.diff_side_by_side
            && !self.workspace.daily.diff_full_context
        {
            self.daily_ui.patch_scroll = saved.scroll;
        }
    }

    pub(super) fn scroll_fullscreen_working_diff_to_line(&mut self, target_line: usize) {
        if self.workspace.daily.diff_loading {
            return;
        }
        if let Some(patch) = self.daily_ui.patch.as_ref()
            && let Some(row) = patch.patch.row_for_new_line(
                target_line,
                self.diff_side_by_side,
                self.workspace.daily.diff_full_context,
            )
        {
            self.daily_ui
                .patch_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
            self.fullscreen_pending_line = None;
        }
    }

    fn prune_inclusion_overrides(&mut self, snapshot: &ChangesSnapshot) {
        let key = draft_key(&snapshot.worktree);
        let Some(map) = self.daily_ui.inclusion_overrides.get_mut(&key) else {
            return;
        };
        let staged_clean: HashSet<&Path> = snapshot
            .staged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let unstaged_clean: HashSet<&Path> = snapshot
            .unstaged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let conflicted: HashSet<&Path> = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .filter(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let before = map.len();
        map.retain(|path, inclusion| {
            let p = path.as_path();
            if conflicted.contains(p) {
                return false;
            }
            let in_staged = staged_clean.contains(p);
            let in_unstaged = unstaged_clean.contains(p);
            if !in_staged && !in_unstaged {
                return false;
            }
            match inclusion {
                // 已完全进入真实 Index，覆盖已无必要
                PathInclusion::IncludeAll => !(in_staged && !in_unstaged),
                // 已不在 Index 中，恢复默认未勾选即可
                PathInclusion::Exclude => in_staged,
            }
        });
        let changed = map.len() != before;
        if map.is_empty() {
            self.daily_ui.inclusion_overrides.remove(&key);
        }
        if changed {
            self.daily_ui.inclusion_version = self.daily_ui.inclusion_version.wrapping_add(1);
        }
    }

    fn clear_inclusion_overrides(&mut self, key: (WorktreeId, u64), paths: &[PathBuf]) {
        let Some(map) = self.daily_ui.inclusion_overrides.get_mut(&key) else {
            return;
        };
        let mut changed = false;
        for path in paths {
            if map.remove(path).is_some() {
                changed = true;
            }
        }
        if map.is_empty() {
            self.daily_ui.inclusion_overrides.remove(&key);
        }
        if changed {
            self.daily_ui.inclusion_version = self.daily_ui.inclusion_version.wrapping_add(1);
        }
    }

    /// 0 ms 纯 UI 切换合并列表下的提交勾选状态，不立即改写 Git Index。
    fn toggle_merged_inclusion(
        &mut self,
        snapshot: &ChangesSnapshot,
        paths: &[PathBuf],
        current_state: CheckState,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.retain_active_tab();
        let key = draft_key(&snapshot.worktree);
        let staged_set: HashSet<&Path> = snapshot
            .staged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let unstaged_set: HashSet<&Path> = snapshot
            .unstaged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let conflicted_set: HashSet<&Path> = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .filter(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();

        let map = self.daily_ui.inclusion_overrides.entry(key).or_default();
        let mut changed = false;
        let check_target = current_state != CheckState::Checked;
        for path in paths {
            let p = path.as_path();
            if conflicted_set.contains(p) {
                continue;
            }
            let in_staged = staged_set.contains(p);
            let in_unstaged = unstaged_set.contains(p);
            if !in_staged && !in_unstaged {
                continue;
            }
            let desired = if check_target {
                if in_staged && !in_unstaged {
                    None
                } else {
                    Some(PathInclusion::IncludeAll)
                }
            } else if in_staged {
                Some(PathInclusion::Exclude)
            } else {
                None
            };
            match desired {
                Some(val) => {
                    if map.insert(path.clone(), val) != Some(val) {
                        changed = true;
                    }
                }
                None => {
                    if map.remove(path).is_some() {
                        changed = true;
                    }
                }
            }
        }
        if map.is_empty() {
            self.daily_ui.inclusion_overrides.remove(&key);
        }
        if changed {
            self.daily_ui.inclusion_version = self.daily_ui.inclusion_version.wrapping_add(1);
            cx.notify();
        }
    }

    fn dispatch_stage_action(
        &mut self,
        snapshot: Arc<ChangesSnapshot>,
        paths: Vec<PathBuf>,
        stage: bool,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.daily.awaiting_validation()
            || self.workspace.daily.changes_loading
            || !same_arc(self.workspace.daily.changes.as_ref(), Some(&snapshot))
            || self.active_worktree() != Some(&snapshot.worktree)
            || !self.daily_can_write()
            || paths.is_empty()
        {
            return;
        }
        self.retain_active_tab();
        if paths.iter().any(|p| self.file_viewer_ui.is_dirty(p, cx)) {
            self.notice = Some(tr!(WORKING_EDIT_REQUIRED).into());
            cx.notify();
            return;
        }
        self.clear_inclusion_overrides(draft_key(&snapshot.worktree), &paths);
        let action = if stage {
            DailyAction::BatchStage { snapshot, paths }
        } else {
            DailyAction::BatchUnstage { snapshot, paths }
        };
        self.dispatch_daily(action, cx);
    }

    fn collect_checked_commit_scope(
        &self,
        snapshot: &ChangesSnapshot,
    ) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let mut by_path: BTreeMap<&Path, (bool, bool)> = BTreeMap::new();
        for f in &snapshot.staged {
            if !matches!(f.kind, ChangeKind::Conflicted(_)) {
                by_path.entry(f.path.as_path()).or_default().0 = true;
            }
        }
        for f in &snapshot.unstaged {
            if !matches!(f.kind, ChangeKind::Conflicted(_)) {
                by_path.entry(f.path.as_path()).or_default().1 = true;
            }
        }
        let conflicted: HashSet<&Path> = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .filter(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
            .map(|f| f.path.as_path())
            .collect();
        let overrides = self
            .daily_ui
            .inclusion_overrides
            .get(&draft_key(&snapshot.worktree));
        let mut include_full = Vec::new();
        let mut include_staged_only = Vec::new();
        for (path, (has_staged, has_unstaged)) in by_path {
            if conflicted.contains(path) {
                continue;
            }
            let ov = overrides.and_then(|map| map.get(path).copied());
            match effective_merged_check_state(has_staged, has_unstaged, ov) {
                CheckState::Checked => include_full.push(path.to_path_buf()),
                CheckState::Partial => include_staged_only.push(path.to_path_buf()),
                CheckState::Unchecked => {}
            }
        }
        (include_full, include_staged_only)
    }

    pub(super) fn has_unsaved_commit(&self, cx: &gpui::App) -> bool {
        self.daily_ui.edit.is_some()
            || self
                .daily_ui
                .drafts
                .values()
                .any(|draft| !draft.read(cx).text().is_empty())
            || self
                .daily_ui
                .merge_drafts
                .values()
                .any(|draft| draft.edited(cx))
    }

    pub(super) fn has_repo_draft(&self, target: &WorktreeTarget, cx: &gpui::App) -> bool {
        self.daily_ui
            .drafts
            .get(&draft_key(target))
            .is_some_and(|d| !d.read(cx).text().is_empty())
    }

    fn draft(&self) -> Option<&Entity<TextField>> {
        self.active_worktree()
            .and_then(|worktree| self.daily_ui.drafts.get(&draft_key(worktree)))
    }

    fn draft_ready(&self, cx: &Context<Self>) -> bool {
        self.draft().is_some_and(|draft| {
            let draft = draft.read(cx);
            !draft.is_composing() && !draft.text().trim().is_empty()
        })
    }

    fn trigger_primary_commit(
        &mut self,
        push_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write()
            || self.workspace.daily.changes_loading
            || self.daily_ui.tree_cache.borrow().build.is_some()
            || self.has_ongoing_operation()
            || !self.draft_ready(cx)
        {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        let no_conflicts = snapshot
            .staged
            .iter()
            .chain(snapshot.unstaged.iter())
            .all(|file| !matches!(file.kind, ChangeKind::Conflicted(_)));
        if !no_conflicts {
            return;
        }
        if self.daily_ui.amend {
            if let Some(head_oid) = snapshot.head.oid.clone()
                && let Some(message) = self.draft().map(|d| d.read(cx).text().to_owned())
            {
                if push_after {
                    self.pending_push_commit = Some(snapshot.worktree.clone());
                } else {
                    self.pending_push_commit = None;
                }
                let head = snapshot.head.clone();
                let options = self.commit_options();
                let (scope, scope_summary) = if self.uses_staging_view() {
                    let n = snapshot.staged.len();
                    let summary = if n == 0 {
                        tr!(COMMIT_NO_STAGED_FILES_EDIT_LAST_COMMIT_MESSAGE_ONLY).to_owned()
                    } else {
                        tr_format!(CommitStagedFile, n)
                    };
                    (CommitScope::AllStaged, summary)
                } else {
                    let (include_full, include_staged_only) =
                        self.collect_checked_commit_scope(&snapshot);
                    if include_full
                        .iter()
                        .any(|p| self.file_viewer_ui.is_dirty(p, cx))
                    {
                        self.notice = Some(tr!(WORKING_EDIT_REQUIRED).into());
                        cx.notify();
                        return;
                    }
                    let total = include_full.len() + include_staged_only.len();
                    let summary = if total == 0 {
                        tr!(COMMIT_NO_ADDITIONAL_FILES_EDIT_LAST_COMMIT_MESSAGE_ONLY).to_owned()
                    } else if include_staged_only.is_empty() {
                        tr_format!(CommitCheckedFile, total)
                    } else {
                        tr_format!(
                            CommitCheckedFilePartial,
                            total,
                            count = include_staged_only.len()
                        )
                    };
                    (
                        CommitScope::CheckedPaths {
                            include_full,
                            include_staged_only,
                        },
                        summary,
                    )
                };
                self.open_amend_dialog(
                    snapshot,
                    head,
                    head_oid,
                    scope,
                    scope_summary,
                    message,
                    options,
                    window,
                    cx,
                );
            }
            return;
        }
        let Some(message) = self.draft().map(|d| d.read(cx).text().to_owned()) else {
            return;
        };
        let options = self.commit_options();
        if self.uses_staging_view() {
            if snapshot.staged.is_empty() {
                return;
            }
            if self.commit_review_before {
                self.prepare_commit(None, push_after, window, cx);
            } else {
                if push_after {
                    self.pending_push_commit = Some(snapshot.worktree.clone());
                } else {
                    self.pending_push_commit = None;
                }
                self.dispatch_daily(
                    DailyAction::QuickCommit {
                        snapshot,
                        scope: CommitScope::AllStaged,
                        message,
                        options,
                    },
                    cx,
                );
            }
            return;
        }

        let (include_full, include_staged_only) = self.collect_checked_commit_scope(&snapshot);
        if include_full
            .iter()
            .any(|p| self.file_viewer_ui.is_dirty(p, cx))
        {
            self.notice = Some(tr!(WORKING_EDIT_REQUIRED).into());
            cx.notify();
            return;
        }
        if include_full.is_empty() && include_staged_only.is_empty() {
            return;
        }
        if self.commit_review_before {
            let target = snapshot.worktree.clone();
            self.open_git_review(
                ReviewDialog::Commit { push_after },
                target,
                DailyAction::PrepareCheckedCommit {
                    snapshot,
                    include_full,
                    include_staged_only,
                    message,
                },
                window,
                cx,
            );
        } else {
            if push_after {
                self.pending_push_commit = Some(snapshot.worktree.clone());
            } else {
                self.pending_push_commit = None;
            }
            self.dispatch_daily(
                DailyAction::QuickCommit {
                    snapshot,
                    scope: CommitScope::CheckedPaths {
                        include_full,
                        include_staged_only,
                    },
                    message,
                    options,
                },
                cx,
            );
        }
    }

    fn apply_conventional_prefix(&mut self, prefix: &str, cx: &mut Context<Self>) {
        let Some(draft) = self.draft().cloned() else {
            return;
        };
        let current = draft.read(cx).text().to_owned();
        let trimmed = current.trim_start();
        let stripped = [
            "feat:",
            "fix:",
            "docs:",
            "refactor:",
            "perf:",
            "test:",
            "chore:",
            "style:",
            "build:",
            "ci:",
        ]
        .iter()
        .find_map(|known| trimmed.strip_prefix(known).map(|s| s.trim_start()))
        .unwrap_or(trimmed);
        let next = format!("{prefix}: {stripped}");
        draft.update(cx, |field, cx| field.set_text(next, cx));
        cx.notify();
    }

    pub(super) fn commit_panel(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.daily;
        let has_selected_file = state.selection.is_some() && state.changes.is_some();
        let stats = state
            .changes
            .as_ref()
            .map(|snap| self.cached_commit_tree(snap, cx).1)
            .unwrap_or_default();
        // Priority for Commit toolbar Rollback button (uses cached stats during render; collects targets on click):
        let (has_rollback_targets, rollback_tooltip): (bool, String) = state
            .changes
            .as_ref()
            .map(|_| {
                let checked_n = stats.checked_non_conflicted_count;
                if checked_n > 0 {
                    let tip = if self.uses_staging_view() {
                        tr_format!(CommitRollbackStagedFiles, checked_n)
                    } else {
                        tr_format!(CommitRollbackCheckedFiles, checked_n)
                    };
                    return (true, tip);
                }
                if has_selected_file
                    && state
                        .display_diff()
                        .is_none_or(|d| !matches!(d.file.kind, ChangeKind::Conflicted(_)))
                {
                    return (true, tr!(COMMIT_ROLLBACK_SELECTED_FILE_ACTION).to_owned());
                }
                let tracked_n = stats.tracked_unstaged;
                if tracked_n > 0 {
                    let tip = tr_format!(CommitRollbackAllModifiedFiles, tracked_n);
                    return (true, tip);
                }
                let untracked_n = stats.untracked;
                if untracked_n > 0 {
                    let tip = tr_format!(CommitDeleteAllUntrackedFiles, untracked_n);
                    return (true, tip);
                }
                (false, tr!(COMMIT_ROLLBACK_CHANGES).to_owned())
            })
            .unwrap_or_else(|| (false, tr!(COMMIT_ROLLBACK_CHANGES).to_owned()));
        let can_rollback = !self.preview_only() && self.daily_can_write() && has_rollback_targets;
        let can_shelve = !self.preview_only()
            && self.daily_can_write()
            && state
                .changes
                .as_ref()
                .is_some_and(|_| stats.checked_non_conflicted_count > 0 || has_selected_file);
        let has_changes = state
            .changes
            .as_ref()
            .is_some_and(|s| !s.staged.is_empty() || !s.unstaged.is_empty());

        // Top 7-button Rebased-style Commit toolbar
        let toolbar = div()
            .h(px(32.))
            .flex_shrink_0()
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(2.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                icon_button(
                    "reload-working-changes",
                    Icon::Reload,
                    tr!(COMMIT_REFRESH_WORKING_CHANGES),
                )
                .size(px(24.))
                .on_click(
                    cx.listener(|view, _, _, cx| {
                        view.dispatch_daily(DailyAction::ReloadChanges, cx)
                    }),
                ),
            )
            .child(
                available_icon_button(
                    "commit-toolbar-rollback",
                    Icon::Rollback,
                    &rollback_tooltip,
                    can_rollback,
                )
                .size(px(24.))
                .when(can_rollback, |b| {
                    b.on_click(cx.listener(|view, _, window, cx| {
                        if let Some((head, targets)) = view.collect_toolbar_rollback_targets() {
                            view.open_rollback_files_dialog(head, targets, window, cx);
                        }
                    }))
                }),
            )
            .child(
                available_icon_button(
                    "commit-toolbar-diff",
                    Icon::Compare,
                    tr!(COMMIT_SHOW_DIFF_SELECTED_FILE),
                    has_selected_file,
                )
                .size(px(24.))
                .selected(has_selected_file && self.working_patch_open())
                .when(has_selected_file, |b| {
                    b.on_click(cx.listener(|view, _, _, cx| {
                        let next = !view.working_patch_open();
                        view.show_working_patch(next, cx);
                    }))
                }),
            )
            .child(
                available_icon_button(
                    "commit-toolbar-shelve",
                    Icon::Shelve,
                    tr!(COMMIT_SHELVE_CHECKED_SELECTED_CHANGES),
                    can_shelve,
                )
                .size(px(24.))
                .when(can_shelve, |b| {
                    b.on_click(cx.listener(|view, _, window, cx| {
                        let paths = view.collect_toolbar_shelve_paths();
                        if !paths.is_empty() {
                            view.open_shelve_dialog(paths, window, cx);
                        }
                    }))
                }),
            )
            .child(
                icon_button(
                    "commit-toolbar-view-options",
                    Icon::Eye,
                    tr!(COMMIT_VIEW_OPTIONS),
                )
                .size(px(24.))
                .menu_trigger(self.menu_open(&MenuKind::CommitViewOptions))
                .on_click(cx.listener(
                    |view, event: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        view.open_menu(MenuKind::CommitViewOptions, event.position(), window, cx)
                    },
                )),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx(px(3.))
                    .bg(rgb(theme().border)),
            )
            .child(
                available_icon_button(
                    "commit-toolbar-expand-all",
                    Icon::ExpandAll,
                    tr!(COMMIT_EXPAND_ALL),
                    has_changes,
                )
                .size(px(24.))
                .when(has_changes, |b| {
                    b.on_click(cx.listener(|view, _, _, cx| {
                        view.daily_ui.collapsed.clear();
                        view.daily_ui.collapsed_version =
                            view.daily_ui.collapsed_version.wrapping_add(1);
                        cx.notify();
                    }))
                }),
            )
            .child(
                available_icon_button(
                    "commit-toolbar-collapse-all",
                    Icon::CollapseAll,
                    tr!(COMMIT_COLLAPSE_ALL_DIRECTORIES),
                    has_changes,
                )
                .size(px(24.))
                .when(has_changes, |b| {
                    b.on_click(cx.listener(|view, _, _, cx| {
                        if let Some(snap) = view.workspace.daily.changes.as_ref() {
                            view.daily_ui.collapsed = collect_all_collapsible_keys(
                                snap,
                                view.uses_staging_view(),
                                view.commit_group_by_dir,
                            );
                            view.daily_ui.collapsed_version =
                                view.daily_ui.collapsed_version.wrapping_add(1);
                            cx.notify();
                        }
                    }))
                }),
            )
            .child(div().flex_1())
            .when(
                state.changes_loading && state.display_changes().is_none(),
                |bar| {
                    bar.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(theme().subtle))
                            .child(tr!(COMMIT_LOADING_ACTION)),
                    )
                },
            );

        let changes = match state.display_changes() {
            Some(snapshot)
                if self.active_merge().is_some()
                    && state.changes_loading
                    && snapshot.staged.is_empty()
                    && snapshot.unstaged.is_empty() =>
            {
                empty(tr!(MERGE_REVIEW_LOADING)).into_any_element()
            }
            Some(snapshot) => self.working_files(snapshot, cx),
            None if state.changes_loading => {
                empty(tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION)).into_any_element()
            }
            None => empty(tr!(COMMIT_NO_WORKING_CHANGES_LOADED)).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(tr!(COMMON_CHANGED_FILES))
                    .when(self.active_merge().is_none(), |header| {
                        header.child(
                            text_button(
                                "commit-group-mode",
                                if self.uses_staging_view() {
                                    tr!(COMMIT_STAGE)
                                } else {
                                    tr!(COMMIT_COMBINED_LIST)
                                },
                                false,
                            )
                            .h(px(22.))
                            .text_size(px(11.))
                            .tooltip(tooltip(
                                tr!(COMMIT_SWITCH_BETWEEN_STAGED_UNSTAGED_COMBINED_LIST).to_owned(),
                            ))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.commit_staging_view = !v.commit_staging_view;
                                v.save_preferences();
                                cx.notify();
                            })),
                        )
                    }),
            )
            .child(self.selection_toolbar(cx).unwrap_or(toolbar))
            .children(self.commit_panel_ongoing_banner(cx))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(changes)
                    .when(
                        state.awaiting_validation()
                            || self.daily_ui.tree_cache.borrow().build.is_some(),
                        |area| area.child(div().absolute().inset_0().occlude()),
                    ),
            )
    }

    pub(super) fn focus_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.daily_ui.compact_composer_open =
            window.viewport_size().height < px(600. * self.ui_scale as f32 / 100.);
        if let Some(draft) = self.merge_draft().or_else(|| self.draft()) {
            draft.focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    fn selected_hunk_hint(&self) -> Option<&'static str> {
        let state = &self.workspace.daily;
        state
            .diff
            .as_ref()
            .filter(|diff| {
                !state.diff_loading
                    && !diff.ignore_whitespace
                    && !state.diff_ignore_whitespace
                    && !self.daily_ui.selected_hunks.is_empty()
            })
            .map(|diff| {
                let inclusion = self
                    .daily_ui
                    .inclusion_overrides
                    .get(&draft_key(&diff.worktree))
                    .and_then(|paths| paths.get(&diff.file.path))
                    .copied();
                hunk_scope_hint(diff.side, self.uses_staging_view(), inclusion)
            })
    }

    pub(super) fn changes_workspace(
        &self,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.daily_ui.edit.is_some() {
            return self.render_working_edit(width, false, cx);
        }
        let compact = height < px(600. * self.ui_scale as f32 / 100.);
        let state = &self.workspace.daily;
        let count = state
            .changes
            .as_ref()
            .map_or(0, |s| self.cached_commit_tree(s, cx).1.checked_count);
        let scope = if self.active_merge().is_some()
            && (state.changes_loading || state.changes.is_none())
        {
            tr!(MERGE_REVIEW_LOADING).to_owned()
        } else if self.uses_staging_view() {
            tr_format!(CommitStagedCount, count)
        } else {
            tr_format!(CommitCheckedCount, count)
        };
        let pane = div().flex().flex_col().flex_1().min_h_0().min_w_0();
        if compact && self.daily_ui.compact_composer_open {
            return pane
                .child(workspace_header(tr!(COMMIT_COMPOSE_COMMIT), scope).child(
                    text_button("back-to-working-diff", tr!(COMMIT_BACK_DIFF), false).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.daily_ui.compact_composer_open = false;
                            v.focus.focus(w, cx);
                            cx.notify();
                        }),
                    ),
                ))
                .child(
                    div()
                        .id("compact-compose-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(self.commit_composer(cx)),
                );
        }
        let pane = pane.child(self.working_patch(width, cx));
        if compact {
            pane.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .child(if let Some(hint) = self.selected_hunk_hint() {
                        elide(hint)
                            .id("compact-scope-hint")
                            .tooltip(tooltip(hint.to_owned()))
                            .text_color(rgb(theme().warning))
                    } else {
                        elide(scope)
                            .id("compact-scope-hint")
                            .text_color(rgb(theme().muted))
                    })
                    .child(
                        text_button(
                            "compose-commit",
                            if self.active_merge().is_some() {
                                tr!(MERGE_REVIEW_ACTION)
                            } else {
                                tr!(COMMIT_COMPOSE_COMMIT_ACTION)
                            },
                            true,
                        )
                        .on_click(cx.listener(|v, _, w, cx| v.focus_commit_message(w, cx))),
                    ),
            )
        } else {
            pane.child(self.commit_composer(cx))
        }
    }

    fn commit_composer(&self, cx: &mut Context<Self>) -> Div {
        if let Some(status) = self.active_merge() {
            return self.merge_composer(status, cx);
        }
        let Some(draft) = self.draft() else {
            return div();
        };
        let state = &self.workspace.daily;
        let amend = self.daily_ui.amend;
        let head_oid = state
            .changes
            .as_ref()
            .and_then(|s| s.head.oid.as_ref())
            .cloned();
        let has_head = head_oid.is_some();
        let head_subject = head_oid.as_deref().filter(|_| amend).and_then(|oid| {
            self.workspace
                .commit_position(oid)
                .and_then(|i| self.workspace.commits.get(i))
                .map(|c| c.subject.clone())
        });
        let stats = state
            .changes
            .as_ref()
            .map(|s| self.cached_commit_tree(s, cx).1)
            .unwrap_or_default();
        let target_count = stats.checked_count;
        let partial_count = stats.partial_count;
        let no_conflicts = state.changes.is_some() && !state.changes_summary.has_conflicts;
        let commit_enabled = self.daily_can_write()
            && self.daily_ui.tree_cache.borrow().build.is_none()
            && !state.changes_loading
            && !self.has_ongoing_operation()
            && self.draft_ready(cx)
            && no_conflicts
            && if amend { has_head } else { target_count > 0 };

        let draft_text = draft.read(cx).text();
        let first_line_chars = draft_text
            .lines()
            .next()
            .map_or(0, |line| line.chars().count());

        let commit_btn_label = commit_button_label(amend, self.uses_staging_view(), target_count);
        let scope_hint = self.selected_hunk_hint();
        let status = if state.changes_loading && state.changes.is_none() {
            tr!(COMMIT_READING_CHANGES_ACTION).to_owned()
        } else if !self.daily_can_write() || self.has_ongoing_operation() {
            tr!(COMMIT_WAITING_CURRENT_REPOSITORY_OPERATION).to_owned()
        } else if !no_conflicts {
            tr!(COMMIT_RESOLVE_CONFLICTS_BEFORE_COMMITTING).to_owned()
        } else if let Some(hint) = scope_hint {
            if !self.draft_ready(cx) {
                format!("{} · {}", hint, tr!(COMMIT_ENTER_MESSAGE))
            } else {
                hint.to_owned()
            }
        } else if target_count == 0 && !amend {
            if self.uses_staging_view() {
                tr!(COMMIT_STAGE_FILE_OR_HUNK_COMMIT).to_owned()
            } else {
                tr!(COMMIT_CHECK_FILES_COMMIT).to_owned()
            }
        } else if !self.draft_ready(cx) {
            tr!(COMMIT_ENTER_COMMIT_MESSAGE).to_owned()
        } else if amend {
            if target_count > 0 {
                if self.uses_staging_view() {
                    tr_format!(CommitWillAmendStagedFile, target_count)
                } else {
                    tr_format!(CommitWillAmendCheckedFile, target_count)
                }
            } else {
                tr!(COMMIT_WILL_UPDATE_LAST_COMMIT_MESSAGE_ONLY).to_owned()
            }
        } else if self.uses_staging_view() {
            tr_format!(CommitStagedTargetCount, target_count)
        } else if partial_count > 0 {
            tr_format!(CommitCheckedPartial, target_count, partial_count)
        } else {
            tr_format!(CommitCheckedTargetCount, target_count)
        };
        // Resizable horizontal splitter between change tree and commit message box
        let splitter = div()
            .id("commit-draft-splitter")
            .h(px(7.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::ResizeUpDown)
            .border_t_1()
            .border_color(rgb(theme().border))
            .hover(|s| s.bg(rgb(theme().hover)))
            .child(
                div()
                    .w(px(28.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(rgb(theme().drag_handle)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        view.daily_ui.draft_height = px(DEFAULT_DRAFT_HEIGHT);
                        view.sync_commit_draft_height(cx);
                        cx.notify();
                    } else {
                        view.daily_ui.draft_drag =
                            Some((event.position.y, view.daily_ui.draft_height));
                    }
                }),
            );

        let commit_box = div()
            .key_context("CommitMessageInput")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(6.))
            .px(rems(1.))
            .pt(px(4.))
            .pb(px(10.))
            .bg(rgb(theme().panel))
            .on_action(cx.listener(|view, _: &CommitNow, window, cx| {
                view.trigger_primary_commit(false, window, cx);
            }))
            .on_action(cx.listener(|view, _: &CommitAndPushNow, window, cx| {
                view.trigger_primary_commit(true, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tr!(COMMON_COMMIT_MESSAGE)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("toggle-amend")
                            .role(Role::CheckBox)
                            .aria_label(tr!(COMMIT_AMEND_LAST_COMMIT))
                            .aria_toggled(if amend { Toggled::True } else { Toggled::False })
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .min_w_0()
                            .rounded(px(4.))
                            .px(px(3.))
                            .py(px(2.))
                            .text_size(px(11.5))
                            .text_color(rgb(if has_head {
                                theme().muted
                            } else {
                                theme().subtle
                            }))
                            .map(|b| Control::row(b, false, has_head))
                            .when(has_head, |row| {
                                row.on_click(cx.listener(|view, _, _, cx| {
                                    view.daily_ui.amend = !view.daily_ui.amend;
                                    if view.daily_ui.amend
                                        && let Some(target) = view.active_worktree().cloned()
                                    {
                                        view.dispatch_repo_op(
                                            RepoOpAction::LoadHeadMessage { target },
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                }))
                            })
                            .child(check_indicator(amend && has_head))
                            .child(tr!(COMMIT_AMEND_LAST_COMMIT_COMMIT))
                            .when(amend, |row| {
                                row.when_some(head_oid.as_deref(), |r, oid| {
                                    let short = oid.get(..7).unwrap_or(oid).to_owned();
                                    let tip = head_subject.clone().unwrap_or_else(|| short.clone());
                                    r.child(
                                        div()
                                            .id("amend-head-pill")
                                            .px(px(4.))
                                            .rounded(px(3.))
                                            .bg(rgb(theme().accent_bg))
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme().link))
                                            .tooltip(tooltip(tip))
                                            .child(short),
                                    )
                                })
                            }),
                    )
                    .when(first_line_chars > 0, |row| {
                        row.child(
                            div()
                                .id("commit-subject-len")
                                .px(px(4.))
                                .text_size(px(10.5))
                                .text_color(rgb(if first_line_chars > 72 {
                                    theme().warning
                                } else {
                                    theme().subtle
                                }))
                                .child(format!("{first_line_chars}")),
                        )
                    })
                    .child(
                        icon_button(
                            "commit-message-history",
                            Icon::HistoryClock,
                            tr!(COMMIT_MESSAGE_HISTORY),
                        )
                        .size(px(22.))
                        .menu_trigger(self.menu_open(&MenuKind::CommitHistory))
                        .on_click(cx.listener(
                            |view, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.open_menu(
                                    MenuKind::CommitHistory,
                                    event.position(),
                                    window,
                                    cx,
                                )
                            },
                        )),
                    ),
            )
            .when(self.commit_show_conventional, |box_div| {
                const TYPES: [&str; 6] = ["feat", "fix", "docs", "refactor", "perf", "chore"];
                box_div.child(div().flex().flex_wrap().gap(px(4.)).children(
                    TYPES.iter().enumerate().map(|(idx, kind)| {
                        let kind_str = *kind;
                        div()
                            .id(("conv-prefix", idx))
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(3.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(10.5))
                            .text_color(rgb(theme().muted))
                            .map(Control::tool)
                            .child(kind_str)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.apply_conventional_prefix(kind_str, cx);
                            }))
                    }),
                ))
            })
            .child(draft.clone())
            .when(self.commit_no_verify, |composer| {
                composer.child(
                    skipped_checks_notice().child(
                        text_button("restore-commit-checks", tr!(COMMIT_ENABLE_CHECKS), false)
                            .h(px(20.))
                            .px(px(6.))
                            .text_size(px(11.))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.commit_no_verify = false;
                                view.save_preferences();
                                cx.notify();
                            })),
                    ),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        elide(status.clone())
                            .id("commit-scope-hint")
                            .tooltip(tooltip(status.clone()))
                            .min_w_0()
                            .flex_1()
                            .text_color(rgb(if scope_hint.is_some() {
                                theme().warning
                            } else {
                                theme().muted
                            }))
                            .text_size(rems(0.76)),
                    )
                    .child(
                        command_button("commit-staged", commit_btn_label, true, commit_enabled)
                            .aria_description(status.clone())
                            .tooltip(tooltip(status))
                            .px(px(12.))
                            .when(commit_enabled, |button| {
                                button.on_click(cx.listener(|view, _, window, cx| {
                                    view.trigger_primary_commit(false, window, cx);
                                }))
                            }),
                    )
                    .child(
                        icon_button(
                            "commit-options-gear",
                            Icon::More,
                            tr!(COMMIT_MORE_COMMIT_ACTIONS_OPTIONS),
                        )
                        .size(px(26.))
                        .when(
                            self.commit_sign_off
                                || self.commit_no_verify
                                || self.commit_review_before,
                            |btn| btn.bg(rgb(theme().accent_bg)),
                        )
                        .menu_trigger(self.menu_open(&MenuKind::CommitOptions))
                        .on_click(cx.listener(
                            |view, event: &gpui::ClickEvent, window, cx| {
                                cx.stop_propagation();
                                view.open_menu(
                                    MenuKind::CommitOptions,
                                    event.position(),
                                    window,
                                    cx,
                                )
                            },
                        )),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .child(splitter)
            .child(commit_box)
    }

    fn collect_toolbar_rollback_targets(
        &self,
    ) -> Option<(githalo::staging::ChangesHead, Vec<(DiffSide, FileChange)>)> {
        if self.preview_only() {
            return None;
        }
        let state = &self.workspace.daily;
        let snap = state.changes.as_ref()?;
        if !self.uses_staging_view() {
            let (include_full, include_staged_only) = self.collect_checked_commit_scope(snap);
            if !include_full.is_empty() || !include_staged_only.is_empty() {
                let staged_map: BTreeMap<&Path, &FileChange> = snap
                    .staged
                    .iter()
                    .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                    .map(|f| (f.path.as_path(), f))
                    .collect();
                let unstaged_map: BTreeMap<&Path, &FileChange> = snap
                    .unstaged
                    .iter()
                    .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                    .map(|f| (f.path.as_path(), f))
                    .collect();
                let mut targets = Vec::new();
                for path in include_full.iter().chain(include_staged_only.iter()) {
                    if let Some(f) = staged_map.get(path.as_path()) {
                        targets.push((DiffSide::Staged, (*f).clone()));
                    } else if let Some(f) = unstaged_map.get(path.as_path()) {
                        targets.push((DiffSide::Unstaged, (*f).clone()));
                    }
                }
                if !targets.is_empty() {
                    return Some((snap.head.clone(), targets));
                }
            }
        } else {
            let staged: Vec<(DiffSide, FileChange)> = snap
                .staged
                .iter()
                .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_)))
                .cloned()
                .map(|f| (DiffSide::Staged, f))
                .collect();
            if !staged.is_empty() {
                return Some((snap.head.clone(), staged));
            }
        }
        if let Some((side, path)) = state.selection.as_ref() {
            let list = match side {
                DiffSide::Staged => &snap.staged,
                DiffSide::Unstaged => &snap.unstaged,
            };
            if let Some(file) = list.iter().find(|f| &f.path == path)
                && !matches!(file.kind, ChangeKind::Conflicted(_))
            {
                return Some((snap.head.clone(), vec![(*side, file.clone())]));
            }
        }
        let tracked_unstaged: Vec<(DiffSide, FileChange)> = snap
            .unstaged
            .iter()
            .filter(|f| !matches!(f.kind, ChangeKind::Conflicted(_) | ChangeKind::Untracked))
            .cloned()
            .map(|f| (DiffSide::Unstaged, f))
            .collect();
        if !tracked_unstaged.is_empty() {
            return Some((snap.head.clone(), tracked_unstaged));
        }
        let untracked: Vec<(DiffSide, FileChange)> = snap
            .unstaged
            .iter()
            .filter(|f| matches!(f.kind, ChangeKind::Untracked))
            .cloned()
            .map(|f| (DiffSide::Unstaged, f))
            .collect();
        if !untracked.is_empty() {
            return Some((snap.head.clone(), untracked));
        }
        None
    }

    fn collect_toolbar_shelve_paths(&self) -> Vec<PathBuf> {
        if self.preview_only() {
            return Vec::new();
        }
        let state = &self.workspace.daily;
        let Some(snap) = state.changes.as_ref() else {
            return Vec::new();
        };
        if !self.uses_staging_view() {
            let (mut include_full, include_staged_only) = self.collect_checked_commit_scope(snap);
            include_full.extend(include_staged_only);
            if !include_full.is_empty() {
                return include_full;
            }
        } else if !snap.staged.is_empty() {
            return snap.staged.iter().map(|f| f.path.clone()).collect();
        }
        if let Some((side, path)) = state.selection.as_ref() {
            let list = match side {
                DiffSide::Staged => &snap.staged,
                DiffSide::Unstaged => &snap.unstaged,
            };
            if let Some(file) = list.iter().find(|f| &f.path == path) {
                return vec![file.path.clone()];
            }
        }
        Vec::new()
    }

    /// Return visible rows and counts for this snapshot, scheduling large rebuilds via `cx`.
    /// Reset the selection when the snapshot, view or visible row order changes.
    fn cached_commit_tree(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        cx: &mut Context<Self>,
    ) -> (Arc<CommitRows>, CommitTreeStats) {
        let weak = Arc::downgrade(snapshot);
        let mut cache = self.daily_ui.tree_cache.borrow_mut();
        let staging_view = self.uses_staging_view();
        let group_by_dir = self.commit_group_by_dir;
        let collapsed_version = self.daily_ui.collapsed_version;
        let inclusion_version = self.daily_ui.inclusion_version;
        let same = cache.snapshot.as_ref().is_some_and(|p| p.ptr_eq(&weak))
            && cache.staging_view == staging_view;
        if same
            && cache.group_by_dir == group_by_dir
            && cache.collapsed_version == collapsed_version
            && cache.inclusion_version == inclusion_version
        {
            return (cache.rows.clone().unwrap_or_default(), cache.stats);
        }
        let overrides = if staging_view {
            None
        } else {
            self.daily_ui
                .inclusion_overrides
                .get(&draft_key(&snapshot.worktree))
        };
        // Invalidate old callbacks immediately. Keep a same-worktree tree
        // visible while its replacement is built, with actions occluded.
        cache.invalidate_selection();
        let compatible = cache.staging_view == staging_view
            && cache
                .displayed
                .as_ref()
                .is_some_and(|old| old.worktree == snapshot.worktree);
        if !compatible {
            cache.rows = None;
            cache.selection = None;
            cache.displayed = None;
            cache.stats = CommitTreeStats::default();
        }
        let previous = cache.selection.clone().zip(cache.rows.clone());
        let rebuild = move |rows| {
            let tree = Arc::new(CommitRows::new(rows, staging_view));
            let selection = previous.and_then(|(selected, old)| {
                let next = selected.remap(&old, &tree);
                (same || next.len() > 0 || selected.len() == 0).then_some(next)
            });
            (tree, selection)
        };
        cache.build = None;
        cache.snapshot = Some(weak);
        cache.staging_view = staging_view;
        cache.group_by_dir = group_by_dir;
        cache.collapsed_version = collapsed_version;
        cache.inclusion_version = inclusion_version;
        if snapshot.staged.len() + snapshot.unstaged.len() > 512 {
            let input = snapshot.clone();
            let collapsed = self.daily_ui.collapsed.clone();
            let overrides = overrides.cloned();
            let job = cx.background_executor().spawn(async move {
                let rows = build_commit_tree_rows(
                    &input,
                    staging_view,
                    group_by_dir,
                    &collapsed,
                    overrides.as_ref(),
                );
                (input, rebuild(rows.0), rows.1)
            });
            cache.build = Some(cx.spawn(async move |view, cx| {
                let (input, (rows, selection), stats) = job.await;
                let _ = view.update(cx, |view, cx| {
                    if !same_arc(view.workspace.daily.display_changes(), Some(&input))
                        || view.daily_ui.collapsed_version != collapsed_version
                        || view.daily_ui.inclusion_version != inclusion_version
                        || view.uses_staging_view() != staging_view
                        || view.commit_group_by_dir != group_by_dir
                    {
                        return;
                    }
                    let cache = view.daily_ui.tree_cache.get_mut();
                    cache.displayed = Some(input);
                    cache.rows = Some(rows);
                    cache.stats = stats;
                    cache.build = None;
                    cache.selection = selection;
                    cache.invalidate_selection();
                    view.sync_file_preview(cx);
                    cx.notify();
                });
            }));
        } else {
            let (rows, stats) = build_commit_tree_rows(
                snapshot,
                staging_view,
                group_by_dir,
                &self.daily_ui.collapsed,
                overrides,
            );
            let (tree, selection) = rebuild(rows);
            cache.displayed = Some(snapshot.clone());
            cache.rows = Some(tree);
            cache.stats = stats;
            cache.selection = selection;
            if cache.selection.is_some() {
                let ticket = cache.ticket.clone();
                let view = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = view.update(cx, |view, cx| {
                        if view.daily_ui.tree_cache.borrow().accepts(&ticket) {
                            view.sync_file_preview(cx);
                        }
                    });
                });
            }
        }
        (cache.rows.clone().unwrap_or_default(), cache.stats)
    }

    /// Render the snapshot's tree and scope select-all to the focused staging list.
    fn working_files(&self, snapshot: &Arc<ChangesSnapshot>, cx: &mut Context<Self>) -> AnyElement {
        let (tree, _) = self.cached_commit_tree(snapshot, cx);
        let cache = self.daily_ui.tree_cache.borrow();
        if tree.rows.is_empty() && cache.build.is_some() {
            return empty(tr!(COMMIT_LOADING_WORKING_CHANGES_ACTION)).into_any_element();
        }
        if tree.rows.is_empty() {
            return empty(tr!(COMMIT_WORKING_TREE_CLEAN)).into_any_element();
        }
        let count = tree.rows.len();
        let snapshot = cache.displayed.clone().unwrap_or_else(|| snapshot.clone());
        div()
            .id("commit-changes")
            .when(self.uses_staging_view(), |tree| {
                self.file_list_actions(tree, cx)
            })
            .role(Role::Tree)
            .aria_label(tr!(COMMIT_WORKING_CHANGES_TREE))
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "working-files",
                    count,
                    cx.processor(move |view, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|index| {
                                let row = tree.rows.get(index)?;
                                Some(view.render_commit_tree_row(&snapshot, index, row, cx))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .min_h_0()
                .px(px(4.))
                .py(px(4.))
                .track_scroll(&self.daily_ui.files_scroll),
            )
            .into_any_element()
    }

    fn render_commit_tree_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        row: &CommitTreeRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match row {
            CommitTreeRow::Group {
                kind,
                collapse_key,
                expanded,
                file_count,
                state,
            } => self.render_commit_group_row(
                snapshot,
                row_idx,
                *kind,
                collapse_key,
                *expanded,
                *file_count,
                *state,
                cx,
            ),
            CommitTreeRow::Directory {
                group,
                collapse_key,
                dir_prefix,
                display_name,
                depth,
                expanded,
                file_count,
                state,
            } => self.render_commit_dir_row(
                snapshot,
                row_idx,
                *group,
                collapse_key,
                dir_prefix,
                display_name,
                *depth,
                *expanded,
                *file_count,
                *state,
                cx,
            ),
            CommitTreeRow::File {
                depth,
                entry,
                show_parent_hint,
            } => {
                self.render_commit_file_row(snapshot, row_idx, *depth, entry, *show_parent_hint, cx)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_commit_group_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        kind: CommitGroupKind,
        collapse_key: &str,
        expanded: bool,
        file_count: usize,
        state: CheckState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let staging_view = self.uses_staging_view();
        let key = collapse_key.to_owned();
        let snap_chk = snapshot.clone();
        let snap_ctx = snapshot.clone();
        let all_untracked = kind == CommitGroupKind::Unversioned;
        let title = kind.title();
        let ticket = self.daily_ui.tree_cache.borrow().ticket.clone();
        let show_stage_btn = staging_view
            && !self.batch_selected()
            && file_count > 0
            && matches!(kind, CommitGroupKind::Staged | CommitGroupKind::Unstaged);
        let is_stage = kind == CommitGroupKind::Unstaged;

        div()
            .id(("commit-group", row_idx))
            .h(rems(1.625))
            .w_full()
            .min_w_0()
            .px(px(4.))
            .gap(px(5.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .map(|b| Control::row(b, false, true))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ))
            .when(!staging_view, |row| {
                let snap_chk = snap_chk.clone();
                row.child(
                    div()
                        .id(("commit-group-chk", row_idx))
                        .p(px(2.))
                        .child(tri_check_indicator(state))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            let paths = collect_group_paths(&snap_chk, false, kind, None);
                            view.toggle_merged_inclusion(&snap_chk, &paths, state, cx);
                        })),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(rems(0.8125))
                    .text_color(rgb(theme().text))
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(theme().subtle))
                    .child(commit_file_count_suffix(file_count)),
            )
            .child(div().flex_1())
            .when(show_stage_btn, |row| {
                let tip = if is_stage {
                    tr!(COMMIT_STAGE_ALL)
                } else {
                    tr!(COMMIT_UNSTAGE_ALL)
                };
                row.child(
                    stage_action_button(
                        ("commit-group-stage-btn", row_idx),
                        is_stage,
                        tip,
                        0,
                        true,
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        cx.stop_propagation();
                        if !view.selection_current(&ticket) {
                            view.selection_expired(cx);
                            return;
                        }
                        let paths = collect_group_paths(&snap_chk, true, kind, None);
                        view.dispatch_stage_action(snap_chk.clone(), paths, is_stage, cx);
                    })),
                )
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.daily_ui.collapsed.remove(&key) {
                    view.daily_ui.collapsed.insert(key.clone());
                }
                view.tooltip_scope.invalidate();
                view.daily_ui.collapsed_version = view.daily_ui.collapsed_version.wrapping_add(1);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    let paths =
                        collect_group_paths(&snap_ctx, view.uses_staging_view(), kind, None);
                    if !paths.is_empty() {
                        view.open_menu(
                            MenuKind::WorkingChange(WorkingChangeMenuTarget::Group {
                                title: title.to_owned(),
                                paths,
                                state,
                                all_untracked,
                            }),
                            event.position,
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                    }
                }),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_commit_dir_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        group: CommitGroupKind,
        collapse_key: &str,
        dir_prefix: &str,
        display_name: &str,
        depth: usize,
        expanded: bool,
        file_count: usize,
        state: CheckState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let staging_view = self.uses_staging_view();
        let key = collapse_key.to_owned();
        let snap_chk = snapshot.clone();
        let snap_ctx = snapshot.clone();
        let prefix_chk = dir_prefix.to_owned();
        let prefix_ctx = dir_prefix.to_owned();
        let dir_title = display_name.to_owned();
        let all_untracked = group == CommitGroupKind::Unversioned;
        let indent = if staging_view { 4. } else { 6. } + (depth as f32 * 14.);
        let ticket = self.daily_ui.tree_cache.borrow().ticket.clone();
        let show_stage_btn = staging_view
            && !self.batch_selected()
            && matches!(group, CommitGroupKind::Staged | CommitGroupKind::Unstaged);
        let is_stage = group == CommitGroupKind::Unstaged;

        div()
            .id(("commit-dir", row_idx))
            .h(rems(1.625))
            .w_full()
            .min_w_0()
            .pl(px(indent))
            .pr(px(4.))
            .gap(px(4.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .map(|b| Control::row(b, false, true))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ))
            .when(!staging_view, |row| {
                let snap_chk = snap_chk.clone();
                let prefix_chk = prefix_chk.clone();
                row.child(
                    div()
                        .id(("commit-dir-chk", row_idx))
                        .p(px(2.))
                        .child(tri_check_indicator(state))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            let paths =
                                collect_group_paths(&snap_chk, false, group, Some(&prefix_chk));
                            view.toggle_merged_inclusion(&snap_chk, &paths, state, cx);
                        })),
                )
            })
            .child(folder_type_icon(display_name, expanded))
            .child(
                elide(display_name.to_owned())
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(0.8125))
                    .text_color(rgb(theme().text)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().subtle))
                    .child(commit_file_count_suffix(file_count)),
            )
            .when(show_stage_btn, |row| {
                let tip = if is_stage {
                    tr!(COMMIT_STAGE_DIRECTORY)
                } else {
                    tr!(COMMIT_UNSTAGE_DIRECTORY)
                };
                row.child(
                    stage_action_button(("commit-dir-stage-btn", row_idx), is_stage, tip, 0, true)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            if !view.selection_current(&ticket) {
                                view.selection_expired(cx);
                                return;
                            }
                            let paths =
                                collect_group_paths(&snap_chk, true, group, Some(&prefix_chk));
                            view.dispatch_stage_action(snap_chk.clone(), paths, is_stage, cx);
                        })),
                )
            })
            .on_click(cx.listener(move |view, _, _, cx| {
                if !view.daily_ui.collapsed.remove(&key) {
                    view.daily_ui.collapsed.insert(key.clone());
                }
                view.tooltip_scope.invalidate();
                view.daily_ui.collapsed_version = view.daily_ui.collapsed_version.wrapping_add(1);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    let paths = collect_group_paths(
                        &snap_ctx,
                        view.uses_staging_view(),
                        group,
                        Some(&prefix_ctx),
                    );
                    view.open_menu(
                        MenuKind::WorkingChange(WorkingChangeMenuTarget::Group {
                            title: dir_title.clone(),
                            paths,
                            state,
                            all_untracked,
                        }),
                        event.position,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }

    /// Render one visible file at its tree index and indentation. Use the current
    /// snapshot and selection for staging, keeping diff and editor actions single-file.
    fn render_commit_file_row(
        &self,
        snapshot: &Arc<ChangesSnapshot>,
        row_idx: usize,
        depth: usize,
        entry: &MergedChange,
        show_parent_hint: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let staging_view = self.uses_staging_view();
        let (mark, description, color) = change_status(&entry.display_kind);
        let file_name_str = entry
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| entry.path.display().to_string());
        let display_title = if let Some(prev) = &entry.previous_path {
            let prev_name = prev
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            format!("{prev_name} → {file_name_str}")
        } else {
            file_name_str
        };
        let parent_hint = show_parent_hint
            .then(|| {
                entry
                    .path
                    .parent()
                    .map(|p| p.display().to_string())
                    .filter(|s| !s.is_empty())
            })
            .flatten();
        let side = entry.preferred_side;
        let file_path = entry.path.clone();
        let cache = self.daily_ui.tree_cache.borrow();
        let selection = cache.selection.as_ref().filter(|_| staging_view);
        let selected = match selection {
            Some(s) => cache
                .rows
                .as_ref()
                .and_then(|tree| tree.position(side, &file_path))
                .is_some_and(|i| s.includes(side, i)),
            None => self
                .workspace
                .daily
                .selection
                .as_ref()
                .is_some_and(|(cur_side, cur_path)| {
                    *cur_path == file_path && (!staging_view || *cur_side == side)
                }),
        };
        let count = selection.filter(|_| selected).map_or(0, FileSelection::len);
        let preview = staging_view
            && selected
            && self
                .workspace
                .daily
                .selection
                .as_ref()
                .is_some_and(|(cur, p)| *cur == side && p == &file_path);
        let menu_ticket = cache.ticket.clone();
        let ticket = cache.ticket.clone();
        let enabled = self.daily_can_write()
            && !self.workspace.daily.changes_loading
            && cache.accepts(&ticket)
            && !self.workspace.daily.awaiting_validation();
        let menu_snapshot = snapshot.clone();
        let snap_click = snapshot.clone();
        let path_click = file_path.clone();
        let state = entry.state;
        let is_deleted = matches!(entry.display_kind, ChangeKind::Deleted);
        let is_conflicted = matches!(entry.display_kind, ChangeKind::Conflicted(_));
        let ctx_file = entry
            .unstaged
            .clone()
            .or_else(|| entry.staged.clone())
            .unwrap_or(FileChange {
                path: file_path.clone(),
                previous_path: entry.previous_path.clone(),
                kind: entry.display_kind.clone(),
            });
        let ctx_is_staged = entry.staged.is_some();
        let ctx_is_unstaged = entry.unstaged.is_some();
        let ctx_is_untracked = entry.is_untracked;
        let indent = if staging_view { 10. } else { 16. } + (depth as f32 * 14.);

        div()
            .id(("commit-file", row_idx))
            .relative()
            .when(preview, |row| row.child(selection_bar()))
            .role(Role::TreeItem)
            .aria_label(format!("{} {}", entry.path.display(), description))
            .aria_selected(selected)
            .tab_index(0)
            .h(rems(1.625))
            .w_full()
            .min_w_0()
            .pl(px(indent))
            .pr(px(4.))
            .gap(px(5.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .when(selected, |r| r.bg(rgb(theme().active)))
            .map(|b| Control::row(b, selected, true))
            .when(!staging_view, |row| {
                let snap_chk = snapshot.clone();
                let path_chk = file_path.clone();
                row.child(
                    div()
                        .id(("commit-file-chk", row_idx))
                        .role(Role::CheckBox)
                        .tab_index(0)
                        .aria_label(format!(
                            "{} {}",
                            tr!(COMMIT_INCLUDE_COMMIT),
                            path_chk.display()
                        ))
                        .aria_toggled(match state {
                            CheckState::Checked => Toggled::True,
                            CheckState::Partial => Toggled::Mixed,
                            CheckState::Unchecked => Toggled::False,
                        })
                        .p(px(2.))
                        .when(is_conflicted, |chk| chk.opacity(0.35))
                        .child(tri_check_indicator(state))
                        .when(!is_conflicted, |chk| {
                            chk.on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                view.toggle_merged_inclusion(
                                    &snap_chk,
                                    std::slice::from_ref(&path_chk),
                                    state,
                                    cx,
                                );
                            }))
                        }),
                )
            })
            .child(file_type_icon(&file_path))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        elide(display_title)
                            .text_size(rems(0.8125))
                            .text_color(rgb(if preview { theme().brand_text } else { color }))
                            .when(preview, |label| label.font_weight(FontWeight::SEMIBOLD))
                            .when(is_deleted, |t| t.line_through()),
                    )
                    .when_some(parent_hint, |r, dir| {
                        r.child(
                            elide(dir)
                                .text_size(rems(0.72))
                                .text_color(rgb(theme().subtle)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(color))
                    .child(mark),
            )
            .when(staging_view, |row| {
                if self.file_viewer_ui.is_dirty(&file_path, cx) {
                    row.child(
                        div()
                            .id(("working-draft-status", row_idx))
                            .w(px(20.))
                            .flex()
                            .justify_center()
                            .tooltip(tooltip(tr!(WORKING_EDIT_REQUIRED).into()))
                            .child(div().size(px(7.)).rounded(px(4.)).bg(rgb(theme().warning))),
                    )
                } else if is_conflicted {
                    row.child(div().w(px(20.)).flex_shrink_0())
                } else {
                    let is_stage = entry.staged.is_none();
                    let tip = if count > 1 {
                        selection_label(is_stage, count)
                    } else if is_stage {
                        tr!(COMMIT_STAGE_FILE).to_owned()
                    } else {
                        tr!(COMMIT_UNSTAGE_FILE).to_owned()
                    };
                    let snap_btn = snapshot.clone();
                    let path_btn = file_path.clone();
                    row.child(
                        stage_action_button(
                            ("commit-file-stage-btn", row_idx),
                            is_stage,
                            &tip,
                            count,
                            enabled,
                        )
                        .when(enabled, |b| {
                            b.on_click(cx.listener(move |view, _, _, cx| {
                                cx.stop_propagation();
                                if !view.selection_current(&ticket) {
                                    view.selection_expired(cx);
                                } else if count > 1 {
                                    view.dispatch_selection(&ticket, cx);
                                } else {
                                    view.dispatch_stage_action(
                                        snap_btn.clone(),
                                        vec![path_btn.clone()],
                                        is_stage,
                                        cx,
                                    );
                                }
                            }))
                        }),
                    )
                }
            })
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    let mods = event.modifiers();
                    if staging_view {
                        view.commit_files_focus.focus(window, cx);
                        view.select_change(&snap_click, row_idx, side, &path_click, mods, cx);
                    }
                    if event.click_count() >= 2
                        && !is_deleted
                        && !(staging_view && (mods.shift || mods.secondary()))
                    {
                        view.open_project_file_tab(path_click.clone(), true, window, cx);
                        return;
                    }
                    if staging_view {
                        return;
                    }
                    view.dispatch_daily(
                        DailyAction::OpenChange {
                            snapshot: snap_click.clone(),
                            side,
                            path: path_click.clone(),
                        },
                        cx,
                    );
                    view.show_working_patch(true, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                    if staging_view && !view.selection_current(&menu_ticket) {
                        cx.stop_propagation();
                        view.selection_expired(cx);
                        return;
                    }
                    let target = if count > 1 {
                        WorkingChangeMenuTarget::Selection {
                            snapshot: menu_snapshot.clone(),
                            stage: side == DiffSide::Unstaged,
                            count,
                            ticket: menu_ticket.clone(),
                        }
                    } else {
                        WorkingChangeMenuTarget::File {
                            side,
                            file: ctx_file.clone(),
                            is_staged: ctx_is_staged,
                            is_unstaged: ctx_is_unstaged,
                            is_untracked: ctx_is_untracked,
                            check_state: state,
                        }
                    };
                    view.open_menu(MenuKind::WorkingChange(target), event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }

    /// A batch menu expires with either its snapshot or its selection.
    pub(super) fn working_change_menu_items(
        &self,
        target: &WorkingChangeMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return Vec::new();
        };
        let repo_root = snapshot.worktree.root.clone();
        let mut items = Vec::new();

        match target {
            WorkingChangeMenuTarget::Selection {
                snapshot: original,
                stage,
                count,
                ticket,
            } => {
                if !Arc::ptr_eq(original, &snapshot) || !self.selection_current(ticket) {
                    return items;
                }
                let ticket = ticket.clone();
                items.push(menu_item(
                    "wc-stage-selection",
                    selection_label(*stage, *count),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        view.dispatch_selection(&ticket, cx);
                    },
                ));
            }
            WorkingChangeMenuTarget::File {
                side,
                file,
                is_staged,
                is_unstaged,
                is_untracked,
                check_state,
            } => {
                let path = file.path.clone();
                let is_deleted = matches!(file.kind, ChangeKind::Deleted);
                let is_conflicted = matches!(file.kind, ChangeKind::Conflicted(_));

                if !self.uses_staging_view() {
                    if !is_conflicted {
                        let s = snapshot.clone();
                        let p = path.clone();
                        let st = *check_state;
                        let label = if st == CheckState::Checked {
                            tr!(COMMIT_EXCLUDE_COMMIT)
                        } else {
                            tr!(COMMIT_INCLUDE_COMMIT_COMMIT)
                        };
                        items.push(menu_item(
                            "wc-toggle-check",
                            label,
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.toggle_merged_inclusion(&s, std::slice::from_ref(&p), st, cx);
                            },
                        ));
                    }
                    if *is_unstaged && !is_conflicted {
                        let s = snapshot.clone();
                        let p = path.clone();
                        items.push(menu_item(
                            "wc-stage",
                            tr!(COMMIT_STAGE_GIT_INDEX),
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), vec![p.clone()], true, cx);
                            },
                        ));
                    }
                    if *is_staged && !is_conflicted {
                        let s = snapshot.clone();
                        let p = path.clone();
                        items.push(menu_item(
                            "wc-unstage",
                            tr!(COMMIT_UNSTAGE_GIT_INDEX),
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), vec![p.clone()], false, cx);
                            },
                        ));
                    }
                } else {
                    if *is_unstaged && !is_conflicted {
                        let s = snapshot.clone();
                        let p = path.clone();
                        items.push(menu_item(
                            "wc-stage",
                            tr!(COMMIT_STAGE_FILE_COMMIT),
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), vec![p.clone()], true, cx);
                            },
                        ));
                    }
                    if *is_staged && !is_conflicted {
                        let s = snapshot.clone();
                        let p = path.clone();
                        items.push(menu_item(
                            "wc-unstage",
                            tr!(COMMIT_UNSTAGE_FILE_COMMIT),
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), vec![p.clone()], false, cx);
                            },
                        ));
                    }
                }

                items.push(menu_rule());
                {
                    let s = snapshot.clone();
                    let p = path.clone();
                    let open_side = *side;
                    items.push(menu_item(
                        "wc-diff",
                        tr!(COMMIT_SHOW_DIFF),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch_daily(
                                DailyAction::OpenChange {
                                    snapshot: s.clone(),
                                    side: open_side,
                                    path: p.clone(),
                                },
                                cx,
                            );
                            view.show_working_patch(true, cx);
                        },
                    ));
                }
                if !is_deleted {
                    let p = path.clone();
                    items.push(menu_item(
                        "wc-edit",
                        tr!(COMMIT_OPEN_EDITOR),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_project_file_tab(p.clone(), true, window, cx);
                        },
                    ));
                }

                items.push(menu_rule());
                {
                    let head = snapshot.head.clone();
                    let rb_side = *side;
                    let rb_file = file.clone();
                    items.push(menu_item(
                        "wc-rollback",
                        tr!(COMMIT_ROLLBACK_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_rollback_dialog(
                                head.clone(),
                                rb_side,
                                rb_file.clone(),
                                window,
                                cx,
                            );
                        },
                    ));
                }
                {
                    let p = path.clone();
                    items.push(menu_item(
                        "wc-shelve",
                        tr!(COMMIT_SHELVE_FILE_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_shelve_dialog(vec![p.clone()], window, cx);
                        },
                    ));
                }

                if *is_untracked {
                    let target_wt = snapshot.worktree.clone();
                    let p_ignore = path.clone();
                    let p_delete = path.clone();
                    items.push(menu_rule());
                    items.push(menu_item(
                        "wc-gitignore",
                        tr!(COMMIT_ADD_GITIGNORE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch_daily(
                                DailyAction::AddToGitignore {
                                    target: target_wt.clone(),
                                    paths: vec![p_ignore.clone()],
                                },
                                cx,
                            );
                        },
                    ));
                    items.push(menu_item(
                        "wc-delete-untracked",
                        tr!(COMMIT_DELETE_DISK_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_delete_project_entry_dialog(
                                p_delete.clone(),
                                false,
                                window,
                                cx,
                            );
                        },
                    ));
                }

                let rel_str = path.to_string_lossy().into_owned();
                let abs_path = repo_root.join(&path);
                let abs_str = abs_path.to_string_lossy().into_owned();
                items.push(menu_rule());
                items.push(menu_item(
                    "wc-copy-rel",
                    tr!(COMMON_COPY_RELATIVE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(rel_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "wc-copy-abs",
                    tr!(COMMON_COPY_ABSOLUTE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "wc-reveal",
                    if cfg!(target_os = "macos") {
                        tr!(COMMON_REVEAL_FINDER)
                    } else {
                        tr!(COMMON_REVEAL_FILE_MANAGER)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_path, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
            WorkingChangeMenuTarget::Group {
                title,
                paths,
                state,
                all_untracked,
            } => {
                let path_set: HashSet<&PathBuf> = paths.iter().collect();
                let has_unstaged = snapshot.unstaged.iter().any(|f| {
                    !matches!(f.kind, ChangeKind::Conflicted(_)) && path_set.contains(&f.path)
                });
                let has_staged = snapshot.staged.iter().any(|f| {
                    !matches!(f.kind, ChangeKind::Conflicted(_)) && path_set.contains(&f.path)
                });
                if !self.uses_staging_view() {
                    if *state != CheckState::Checked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        let st = *state;
                        items.push(menu_item(
                            "wcg-include-all",
                            tr!(COMMIT_INCLUDE_ALL_COMMIT),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.toggle_merged_inclusion(&s, &ps, st, cx);
                            },
                        ));
                    }
                    if *state != CheckState::Unchecked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(menu_item(
                            "wcg-exclude-all",
                            tr!(COMMIT_EXCLUDE_ALL_COMMIT),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.toggle_merged_inclusion(&s, &ps, CheckState::Checked, cx);
                            },
                        ));
                    }
                    if has_unstaged {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(menu_item(
                            "wcg-stage-all",
                            tr!(COMMIT_STAGE_ALL_GIT_INDEX),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), ps.clone(), true, cx);
                            },
                        ));
                    }
                    if has_staged && !*all_untracked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(menu_item(
                            "wcg-unstage-all",
                            tr!(COMMIT_UNSTAGE_ALL_GIT_INDEX),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), ps.clone(), false, cx);
                            },
                        ));
                    }
                } else {
                    if has_unstaged && *state != CheckState::Checked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(menu_item(
                            "wcg-stage-all",
                            tr!(COMMIT_STAGE_ALL),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), ps.clone(), true, cx);
                            },
                        ));
                    }
                    if has_staged && *state != CheckState::Unchecked {
                        let s = snapshot.clone();
                        let ps = paths.clone();
                        items.push(menu_item(
                            "wcg-unstage-all",
                            tr!(COMMIT_UNSTAGE_ALL),
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_stage_action(s.clone(), ps.clone(), false, cx);
                            },
                        ));
                    }
                }
                items.push(menu_rule());
                {
                    let mut group_rollback: Vec<(DiffSide, FileChange)> = Vec::new();
                    let mut seen: HashSet<PathBuf> = HashSet::new();
                    for f in &snapshot.staged {
                        if path_set.contains(&f.path)
                            && !matches!(f.kind, ChangeKind::Conflicted(_))
                            && seen.insert(f.path.clone())
                        {
                            group_rollback.push((DiffSide::Staged, f.clone()));
                        }
                    }
                    for f in &snapshot.unstaged {
                        if path_set.contains(&f.path)
                            && !matches!(f.kind, ChangeKind::Conflicted(_))
                            && seen.insert(f.path.clone())
                        {
                            group_rollback.push((DiffSide::Unstaged, f.clone()));
                        }
                    }
                    if !group_rollback.is_empty() {
                        let head = snapshot.head.clone();
                        let count = group_rollback.len();
                        let label = tr_format!(CommitRollbackFiles, count);
                        items.push(menu_item(
                            "wcg-rollback-all",
                            label,
                            Some(title.clone()),
                            cx,
                            move |view, _, window, cx| {
                                view.open_rollback_files_dialog(
                                    head.clone(),
                                    group_rollback.clone(),
                                    window,
                                    cx,
                                );
                            },
                        ));
                    }
                }
                {
                    let ps = paths.clone();
                    items.push(menu_item(
                        "wcg-shelve-all",
                        tr!(COMMIT_SHELVE_ALL_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_shelve_dialog(ps.clone(), window, cx);
                        },
                    ));
                }
                if *all_untracked {
                    let wt = snapshot.worktree.clone();
                    let ps = paths.clone();
                    items.push(menu_item(
                        "wcg-gitignore-all",
                        tr!(COMMIT_ADD_ALL_GITIGNORE),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch_daily(
                                DailyAction::AddToGitignore {
                                    target: wt.clone(),
                                    paths: ps.clone(),
                                },
                                cx,
                            );
                        },
                    ));
                }
            }
        }
        items
    }

    pub(super) fn commit_view_options_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let group_by_dir = self.commit_group_by_dir;
        let staging_view = self.uses_staging_view();
        let mut items = vec![menu_item(
            "cv-group-dir",
            if group_by_dir {
                tr!(COMMIT_GROUP_DIRECTORY)
            } else {
                tr!(COMMIT_GROUP_DIRECTORY_COMMIT)
            },
            None,
            cx,
            move |view, _, window, cx| {
                view.commit_group_by_dir = !group_by_dir;
                view.save_preferences();
                view.close_overlay(window, cx);
            },
        )];
        if self.active_merge().is_some() {
            return items;
        }
        items.extend([
            menu_rule(),
            menu_item(
                "cv-mode-changes",
                if !staging_view {
                    tr!(COMMIT_CHANGES_UNVERSIONED_TREE)
                } else {
                    tr!(COMMIT_CHANGES_UNVERSIONED_TREE_COMMIT)
                },
                None,
                cx,
                |view, _, window, cx| {
                    view.commit_staging_view = false;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_item(
                "cv-mode-staging",
                if staging_view {
                    tr!(COMMIT_STAGED_UNSTAGED_VIEW)
                } else {
                    tr!(COMMIT_STAGED_UNSTAGED_VIEW_COMMIT)
                },
                None,
                cx,
                |view, _, window, cx| {
                    view.commit_staging_view = true;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
        ]);
        items
    }

    pub(super) fn commit_history_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut messages: Vec<(String, Option<String>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for msg in &self.daily_ui.recent_messages {
            let trimmed = msg.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                messages.push((trimmed.to_owned(), Some(tr!(COMMIT_SESSION).to_owned())));
            }
        }
        for commit in self.workspace.commits.iter().take(20) {
            let subj = commit.subject.trim();
            if !subj.is_empty() && seen.insert(subj.to_owned()) {
                let meta = format!(
                    "{} · {}",
                    commit.oid.get(..7).unwrap_or(&commit.oid),
                    githalo::history::format_commit_short_datetime(commit)
                );
                messages.push((subj.to_owned(), Some(meta)));
            }
            if messages.len() >= 15 {
                break;
            }
        }
        if messages.is_empty() {
            return vec![super::overlay::menu_label(
                tr!(COMMIT_NO_COMMIT_MESSAGE_HISTORY_YET),
                None,
            )];
        }
        messages
            .into_iter()
            .enumerate()
            .map(|(idx, (msg, meta))| {
                let first_line = msg.lines().next().unwrap_or(&msg).to_owned();
                let full_msg = msg.clone();
                menu_item(
                    ("commit-hist-msg", idx),
                    first_line,
                    meta,
                    cx,
                    move |view, _, window, cx| {
                        if let Some(draft) = view.draft().cloned() {
                            draft.update(cx, |field, cx| field.set_text(full_msg.clone(), cx));
                        }
                        view.close_overlay(window, cx);
                    },
                )
            })
            .collect()
    }

    pub(super) fn commit_options_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let review = self.commit_review_before;
        let sign_off = self.commit_sign_off;
        let no_verify = self.commit_no_verify;
        let conv = self.commit_show_conventional;
        vec![
            menu_item(
                "commit-and-push",
                tr!(COMMIT_PUSH_ACTION),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.trigger_primary_commit(true, window, cx);
                },
            ),
            menu_rule(),
            menu_item(
                "co-review",
                if review {
                    tr!(COMMIT_REVIEW_DIFF_BEFORE_COMMIT)
                } else {
                    tr!(COMMIT_REVIEW_DIFF_BEFORE_COMMIT_COMMIT)
                },
                Some(tr!(COMMIT_WHEN_OFF_COMMIT_OR_ENTER_COMMITS_IMMEDIATELY).to_owned()),
                cx,
                move |view, _, window, cx| {
                    view.commit_review_before = !review;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            menu_item(
                "co-signoff",
                if sign_off {
                    tr!(COMMIT_ADD_SIGNED_OFF)
                } else {
                    tr!(COMMIT_ADD_SIGNED_OFF_COMMIT)
                },
                None,
                cx,
                move |view, _, window, cx| {
                    view.commit_sign_off = !sign_off;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_item(
                "co-no-verify",
                if no_verify {
                    tr!(COMMIT_SKIP_CHECKS_NO_VERIFY)
                } else {
                    tr!(COMMIT_SKIP_CHECKS_NO_VERIFY_COMMIT)
                },
                None,
                cx,
                move |view, _, window, cx| {
                    view.commit_no_verify = !no_verify;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
            menu_rule(),
            menu_item(
                "co-conventional",
                if conv {
                    tr!(COMMIT_SHOW_CONVENTIONAL_COMMIT_PREFIXES)
                } else {
                    tr!(COMMIT_SHOW_CONVENTIONAL_COMMIT_PREFIXES_COMMIT)
                },
                None,
                cx,
                move |view, _, window, cx| {
                    view.commit_show_conventional = !conv;
                    view.save_preferences();
                    view.close_overlay(window, cx);
                },
            ),
        ]
    }

    pub(super) fn working_patch_available(&self) -> bool {
        self.workspace.panel == Panel::Commit
    }

    pub(super) fn working_patch_open(&self) -> bool {
        self.task_workspace_active && self.working_patch_available()
    }

    pub(super) fn show_working_patch(&mut self, active: bool, cx: &mut Context<Self>) {
        self.task_workspace_active = active && self.working_patch_available();
        cx.notify();
    }

    fn working_diff_encoding(&self) -> DiffEncoding {
        self.daily_ui
            .encoding_override
            .as_ref()
            .map_or(DiffEncoding::Auto, |(_, encoding)| *encoding)
    }

    pub(super) fn working_encoding_options(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = vec![super::overlay::menu_label(
            tr!(DIFF_DISPLAY_ENCODING),
            Some(tr!(DIFF_DISPLAY_ENCODING_HINT).to_owned()),
        )];
        let current = self.working_diff_encoding();
        let Some(diff) = self.workspace.daily.display_diff() else {
            return items;
        };
        for (id, encoding) in [
            ("working-encoding-auto", DiffEncoding::Auto),
            ("working-encoding-utf8", DiffEncoding::Utf8),
            ("working-encoding-gbk", DiffEncoding::Gbk),
            ("working-encoding-gb18030", DiffEncoding::Gb18030),
        ] {
            let source = diff.clone();
            items.push(menu_item(
                id,
                super::checked_option(current == encoding, working_encoding_label(encoding)),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if !same_arc(Some(&source), view.workspace.daily.display_diff())
                        || view.working_diff_encoding() == encoding
                    {
                        return;
                    }
                    view.daily_ui.encoding_override = (encoding != DiffEncoding::Auto)
                        .then(|| (source.file.path.clone(), encoding));
                    view.daily_ui.patch_loader.cancel();
                    view.sync_daily_view(cx);
                    cx.notify();
                },
            ));
        }
        items
    }

    pub(super) fn working_view_options(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = Vec::from(self.whitespace_options(cx));
        items.push(menu_item(
            "working-view-context",
            super::checked_option(
                self.workspace.daily.diff_full_context,
                tr!(COMMON_SHOW_FULL_FILE),
            ),
            None,
            cx,
            |view, _, window, cx| {
                view.close_overlay(window, cx);
                view.dispatch_daily(
                    DailyAction::SetDiffFullContext(!view.workspace.daily.diff_full_context),
                    cx,
                );
            },
        ));
        if self.workspace.daily.display_diff().is_some() {
            items.push(menu_rule());
            items.extend(self.working_encoding_options(cx));
        }
        items
    }

    fn working_view_controls(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let controls = div().flex().flex_shrink_0().items_center().gap(px(6.));
        if compact {
            let split = self.diff_side_by_side;
            return controls
                .child(
                    command_button(
                        "working-layout",
                        if split {
                            tr!(COMMON_SPLIT)
                        } else {
                            tr!(COMMON_UNIFIED_CHANGE)
                        },
                        false,
                        true,
                    )
                    .h(px(23.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .tooltip(tooltip(
                        if split {
                            tr!(COMMON_SWITCH_UNIFIED_DIFF)
                        } else {
                            tr!(COMMON_SWITCH_SPLIT_DIFF)
                        }
                        .to_owned(),
                    ))
                    .on_click(
                        cx.listener(move |view, _, _, cx| view.set_diff_side_by_side(!split, cx)),
                    ),
                )
                .child(
                    icon_button(
                        "working-view-menu",
                        Icon::Settings,
                        tr!(COMMIT_DIFF_VIEW_OPTIONS),
                    )
                    .size(px(24.))
                    .when(
                        self.diff_ignore_whitespace
                            || self.diff_show_whitespace
                            || self.workspace.daily.diff_full_context
                            || self.working_diff_encoding() != DiffEncoding::Auto,
                        |b| b.bg(rgb(theme().brand_bg)),
                    )
                    .menu_trigger(self.menu_open(&MenuKind::WorkingDiffView))
                    .on_click(cx.listener(
                        |view, e: &gpui::ClickEvent, window, cx| {
                            view.open_menu(MenuKind::WorkingDiffView, e.position(), window, cx)
                        },
                    )),
                );
        }
        let encoding = self.working_diff_encoding();
        controls
            .when(self.workspace.daily.display_diff().is_some(), |bar| {
                bar.child(
                    command_button(
                        "working-diff-encoding",
                        working_encoding_label(encoding),
                        false,
                        true,
                    )
                    .h(px(23.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .tooltip(tooltip(tr!(DIFF_DISPLAY_ENCODING).to_owned()))
                    .menu_trigger(self.menu_open(&MenuKind::WorkingDiffEncoding))
                    .on_click(cx.listener(
                        |view, e: &gpui::ClickEvent, window, cx| {
                            view.open_menu(MenuKind::WorkingDiffEncoding, e.position(), window, cx)
                        },
                    )),
                )
            })
            .child(self.diff_whitespace_controls("working-diff-ws", true, cx))
            .child(self.diff_context_toggle(
                "working-diff-context",
                self.workspace.daily.diff_full_context,
                true,
                None,
                |view, full, cx| view.dispatch_daily(DailyAction::SetDiffFullContext(full), cx),
                cx,
            ))
            .child(self.diff_mode_toggle("working-diff-mode", cx))
    }

    pub(super) fn working_patch(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let Some((side, path)) = &self.workspace.daily.selection else {
            let state = &self.workspace.daily;
            return if state.changes_loading {
                workspace_empty(
                    Icon::Refresh,
                    tr!(COMMIT_READING_WORKING_TREE),
                    tr!(COMMIT_CHECKING_INDEX_LOCAL_FILES),
                )
            } else if let Some(error) = &state.error {
                workspace_empty(Icon::File, tr!(COMMIT_FAILED_LOAD_CHANGES), error.clone()).child(
                    text_button("commit-retry", tr!(COMMON_RETRY), true).on_click(
                        cx.listener(|v, _, _, cx| v.dispatch_daily(DailyAction::ReloadChanges, cx)),
                    ),
                )
            } else {
                workspace_empty(
                    Icon::File,
                    tr!(COMMIT_NO_CHANGES_PREVIEW),
                    tr!(COMMIT_EDIT_PROJECT_FILE_REVIEW_STAGE_ITS_CHANGES_HERE),
                )
                .child(
                    text_button("commit-show-log", tr!(LOG_HISTORY), false).on_click(
                        cx.listener(|v, _, _, cx| v.show_repo_view(Panel::Repositories, cx)),
                    ),
                )
            };
        };
        let path = path.to_string_lossy().into_owned();
        let state = &self.workspace.daily;
        let patch = self.daily_ui.patch.as_ref();
        let image = patch.and_then(|p| self.images.working(&p.diff));
        let picture = image.is_some();
        let side = patch.map_or(*side, |p| p.diff.side);
        let path_display = patch.map_or_else(|| path.clone(), |patch| path_label(&patch.diff.file));
        let diff_count = patch.map_or(0, |p| {
            if self.diff_side_by_side {
                p.patch.diff_blocks.len()
            } else {
                p.patch.unified_block_rows.len()
            }
        });
        let diff_count_label = (diff_count > 0).then(|| tr_format!(DiffCount, diff_count));
        let undo_count = self
            .daily_ui
            .local_undo_target
            .as_ref()
            .filter(|(wt, p)| {
                self.active_worktree() == Some(wt)
                    && self
                        .workspace
                        .daily
                        .selection
                        .as_ref()
                        .is_some_and(|(_, sel)| sel == p)
            })
            .map_or(0, |_| self.daily_ui.local_undo_stack.len());
        let undo_enabled = !self.preview_only()
            && undo_count > 0
            && self.daily_can_write()
            && !self.daily_ui.applying_block
            && !state.diff_loading;

        let toolbar = div()
            .flex()
            .h(rems(2.35))
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .px(rems(1.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                command_button("working-diff-prev", "↑", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .aria_label(tr!(COMMON_PREVIOUS_DIFFERENCE))
                    .tooltip(tooltip(tr!(COMMON_PREVIOUS_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(-1, cx);
                        }))
                    }),
            )
            .child(
                command_button("working-diff-next", "↓", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .aria_label(tr!(COMMON_NEXT_DIFFERENCE))
                    .tooltip(tooltip(tr!(COMMON_NEXT_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(1, cx);
                        }))
                    }),
            )
            .children(
                diff_count_label
                    .filter(|_| width >= px(435.) || undo_count == 0)
                    .map(|lbl| {
                        div()
                            .flex_shrink_0()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(11.))
                            .text_color(rgb(theme().muted))
                            .child(lbl)
                    }),
            )
            .when(undo_count > 0, |bar| {
                let undo_label = tr_format!(CommonUndo, undo_count);
                bar.child(
                    command_button("working-diff-undo", undo_label, false, undo_enabled)
                        .h(px(23.))
                        .tooltip(tooltip(
                            tr!(COMMIT_UNDO_LAST_REVERTED_LOCAL_DIFF_BLOCK).to_owned(),
                        ))
                        .when(undo_enabled, |btn| {
                            btn.on_click(cx.listener(|view, _, _, cx| {
                                view.undo_working_diff_block(cx);
                            }))
                        }),
                )
            })
            .child(div().flex_1())
            .children(patch.map(|patch| self.working_patch_commands(patch, width, cx)));
        let show_ws_banner = !picture
            && patch.is_some_and(|p| p.diff.ignore_whitespace && !p.patch.lines.is_empty());
        let content = match patch {
            _ if picture => self.image_preview(image.as_ref().unwrap(), width < px(580.), cx),
            _ if (state.diff_loading || self.daily_ui.patch_loader.pending())
                && patch.is_none() =>
            {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            Some(patch) if !patch.patch.lines.is_empty() => self.working_patch_list(patch, cx),
            Some(patch) if patch.diff.ignore_whitespace || state.diff_ignore_whitespace => {
                self.diff_ignored_whitespace_empty("working-diff-ws-empty", cx)
            }
            Some(_) => empty(tr!(COMMIT_NO_DISPLAYABLE_TEXT_DIFF_FILE)).into_any_element(),
            _ if state.diff_loading => {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            None => empty(tr!(COMMIT_DIFF_UNAVAILABLE)).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap(px(8.))
                    .px(px(12.))
                    .h(rems(2.55))
                    .flex_shrink_0()
                    .bg(rgb(theme().card))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(pill(
                        side_label(side),
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    ))
                    .child(
                        elide(path_display.clone())
                            .id("working-file-name")
                            .min_w_0()
                            .flex_1()
                            .text_ellipsis_middle()
                            .font_weight(FontWeight::MEDIUM)
                            .tooltip(tooltip(path_display)),
                    )
                    .when(!picture, |d| {
                        d.child(self.working_view_controls(
                            width < px(850. * self.ui_scale as f32 / 100.),
                            cx,
                        ))
                    })
                    .child(
                        icon_button(
                            "fullscreen-working-diff",
                            Icon::Maximize,
                            tr!(COMMON_FULLSCREEN_FULL_FILE_DIFF),
                        )
                        .size(px(24.))
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.enter_fullscreen_diff(
                                    FullscreenDiffSource::Working,
                                    !picture || view.workspace.daily.diff_full_context,
                                    None,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    ),
            )
            .child(toolbar)
            .when(show_ws_banner, |panel| {
                panel.child(self.working_ignore_whitespace_banner("working-ignore-ws-banner", cx))
            })
            .child(content)
    }

    pub(super) fn render_fullscreen_working_diff(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.daily_ui.edit.is_some() {
            return self.render_working_edit(width, true, cx);
        }
        let Some((side, path)) = self.workspace.daily.selection.clone() else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(theme().panel))
                .child(
                    self.fullscreen_header_shell(cx).child(
                        self.fullscreen_drag_region().child(
                            elide(tr!(COMMIT_WORKING_TREE_DIFF_COMMIT))
                                .flex_1()
                                .min_w_0(),
                        ),
                    ),
                )
                .child(empty(tr!(COMMIT_NO_WORKING_TREE_FILE_SELECTED)));
        };
        let state = &self.workspace.daily;
        let patch = self.daily_ui.patch.as_ref();
        let image = patch.and_then(|p| self.images.working(&p.diff));
        let picture = image.is_some();
        let path_display = patch.map_or_else(
            || path.to_string_lossy().into_owned(),
            |p| path_label(&p.diff.file),
        );
        let side_files = state.changes.as_ref().map(|snap| match side {
            DiffSide::Staged => &snap.staged,
            DiffSide::Unstaged => &snap.unstaged,
        });
        let current_idx = side_files.and_then(|files| files.iter().position(|f| f.path == path));
        let prev_path = current_idx
            .filter(|&i| i > 0)
            .and_then(|i| side_files.and_then(|files| files.get(i - 1)))
            .map(|f| f.path.clone());
        let next_path = current_idx
            .and_then(|i| side_files.and_then(|files| files.get(i + 1)))
            .map(|f| f.path.clone());
        let counter =
            current_idx.and_then(|i| side_files.map(|f| format!("{} / {}", i + 1, f.len())));
        let nav_snapshot = state.changes.clone();

        let diff_count = patch.map_or(0, |p| {
            if self.diff_side_by_side {
                if self.workspace.daily.diff_full_context {
                    p.patch.visible_diff_blocks.len()
                } else {
                    p.patch.diff_blocks.len()
                }
            } else {
                p.patch.unified_block_rows.len()
            }
        });
        let diff_count_label = (diff_count > 0).then(|| tr_format!(DiffCount, diff_count));
        let undo_count = self
            .daily_ui
            .local_undo_target
            .as_ref()
            .filter(|(wt, p)| {
                self.active_worktree() == Some(wt)
                    && self
                        .workspace
                        .daily
                        .selection
                        .as_ref()
                        .is_some_and(|(_, sel)| sel == p)
            })
            .map_or(0, |_| self.daily_ui.local_undo_stack.len());
        let undo_enabled = !self.preview_only()
            && undo_count > 0
            && self.daily_can_write()
            && !self.daily_ui.applying_block
            && !state.diff_loading;

        let header = self
            .fullscreen_header_shell(cx)
            .child(
                command_button("fs-working-prev-diff", "↑", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .tooltip(tooltip(tr!(COMMON_PREVIOUS_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(-1, cx);
                        }))
                    }),
            )
            .child(
                command_button("fs-working-next-diff", "↓", false, diff_count > 0)
                    .when(picture, |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .tooltip(tooltip(tr!(COMMON_NEXT_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(|view, _, _, cx| {
                            view.jump_working_diff_block(1, cx);
                        }))
                    }),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(14.))
                    .mx(px(2.))
                    .bg(rgb(theme().border)),
            )
            .child(
                command_button(
                    "fs-working-prev-file",
                    "←",
                    false,
                    prev_path.is_some() && nav_snapshot.is_some(),
                )
                .h(px(23.))
                .px(px(7.))
                .tooltip(tooltip(tr!(COMMON_PREVIOUS_FILE).to_owned()))
                .when_some(
                    prev_path.zip(nav_snapshot.clone()),
                    |btn, (prev, snap)| {
                        btn.on_click(cx.listener(move |view, _, _, cx| {
                            view.dispatch_daily(
                                DailyAction::OpenChange {
                                    snapshot: snap.clone(),
                                    side,
                                    path: prev.clone(),
                                },
                                cx,
                            );
                        }))
                    },
                ),
            )
            .when_some(counter, |bar, text| {
                bar.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(text),
                )
            })
            .child(
                command_button(
                    "fs-working-next-file",
                    "→",
                    false,
                    next_path.is_some() && nav_snapshot.is_some(),
                )
                .h(px(23.))
                .px(px(7.))
                .tooltip(tooltip(tr!(COMMON_NEXT_FILE).to_owned()))
                .when_some(next_path.zip(nav_snapshot), |btn, (next, snap)| {
                    btn.on_click(cx.listener(move |view, _, _, cx| {
                        view.dispatch_daily(
                            DailyAction::OpenChange {
                                snapshot: snap.clone(),
                                side,
                                path: next.clone(),
                            },
                            cx,
                        );
                    }))
                }),
            )
            .child(
                self.fullscreen_drag_region()
                    .child(pill(
                        side_label(side),
                        if side == DiffSide::Staged {
                            theme().brand_bg
                        } else {
                            theme().accent_bg
                        },
                        if side == DiffSide::Staged {
                            theme().brand_border
                        } else {
                            theme().accent_border
                        },
                        if side == DiffSide::Staged {
                            theme().brand_text
                        } else {
                            theme().link
                        },
                    ))
                    .child(
                        elide(path_display)
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .when(state.diff_loading && patch.is_none(), |bar| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr!(COMMON_LOADING_ACTION)),
                        )
                    })
                    .when_some(diff_count_label, |bar, lbl| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(lbl),
                        )
                    }),
            )
            .when(undo_count > 0, |bar| {
                let undo_label = tr_format!(CommonUndo, undo_count);
                bar.child(
                    command_button("fs-working-diff-undo", undo_label, false, undo_enabled)
                        .h(px(23.))
                        .tooltip(tooltip(
                            tr!(COMMIT_UNDO_LAST_REVERTED_LOCAL_DIFF_BLOCK).to_owned(),
                        ))
                        .when(undo_enabled, |btn| {
                            btn.on_click(cx.listener(|view, _, _, cx| {
                                view.undo_working_diff_block(cx);
                            }))
                        }),
                )
            })
            .when(!picture, |d| {
                d.child(
                    self.working_view_controls(width < px(1180. * self.ui_scale as f32 / 100.), cx),
                )
            })
            .children(patch.map(|p| self.working_patch_commands(p, width, cx)));

        let show_ws_banner = !picture
            && patch.is_some_and(|p| p.diff.ignore_whitespace && !p.patch.lines.is_empty());
        let content = match patch {
            _ if picture => self.image_preview(image.as_ref().unwrap(), width < px(580.), cx),
            _ if (state.diff_loading || self.daily_ui.patch_loader.pending())
                && patch.is_none() =>
            {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            Some(patch) if !patch.patch.lines.is_empty() => self.working_patch_list(patch, cx),
            Some(patch) if patch.diff.ignore_whitespace || state.diff_ignore_whitespace => {
                self.diff_ignored_whitespace_empty("fs-working-diff-ws-empty", cx)
            }
            Some(_) => empty(tr!(COMMIT_NO_DISPLAYABLE_TEXT_DIFF_FILE)).into_any_element(),
            _ if state.diff_loading => {
                empty(tr!(COMMIT_LOADING_WORKING_DIFF_ACTION)).into_any_element()
            }
            None => empty(tr!(COMMIT_DIFF_UNAVAILABLE)).into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme().panel))
            .child(header)
            .when(show_ws_banner, |panel| {
                panel
                    .child(self.working_ignore_whitespace_banner("fs-working-ignore-ws-banner", cx))
            })
            .child(content)
    }

    fn working_patch_commands(
        &self,
        patch: &WorkingPatch,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.preview_only() {
            return div()
                .flex()
                .items_center()
                .text_size(rems(0.73))
                .text_color(rgb(theme().muted))
                .child(elide(tr!(COMMIT_SELECTION_PREVIEW_ONLY)));
        }
        let saved = !self.file_viewer_ui.is_dirty(&patch.diff.file.path, cx);
        let writable = saved
            && self.daily_can_write()
            && !self.workspace.daily.diff_loading
            && !self.workspace.daily.changes_loading;
        let diff = &patch.diff;
        let ignore_ws = diff.ignore_whitespace || self.workspace.daily.diff_ignore_whitespace;
        let hunks = if ignore_ws {
            0
        } else {
            self.daily_ui.selected_hunks.len()
        };
        let update = if diff.side == DiffSide::Staged {
            tr!(COMMIT_UNSTAGE)
        } else {
            tr!(COMMIT_STAGE_COMMIT)
        };
        let index_label = if hunks == 0 {
            tr_format!(CommitFile, update)
        } else {
            tr_format!(CommitHunks, update, hunks)
        };
        let conflicted = matches!(diff.file.kind, ChangeKind::Conflicted(_));
        if conflicted {
            let resolve_path = diff.file.path.clone();
            return div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .child(
                    command_button(
                        "working-resolve-conflict",
                        tr!(COMMON_RESOLVE_CONFLICT_ACTION),
                        true,
                        writable,
                    )
                    .when(writable, |button| {
                        button.on_click(cx.listener(move |view, _, window, cx| {
                            view.open_resolve_conflict_dialog(resolve_path.clone(), window, cx);
                        }))
                    }),
                );
        }
        let update_diff = diff.clone();
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .child(self.working_edit_button(
                patch,
                width < px(520. * self.ui_scale as f32 / 100.),
                cx,
            ))
            .child(
                command_button("update-index", index_label, true, writable).when(
                    writable,
                    |button| {
                        button.on_click(cx.listener(move |view, _, _, cx| {
                            if !view.preview_only()
                                && view.daily_can_write()
                                && !view.file_viewer_ui.is_dirty(&update_diff.file.path, cx)
                                && same_arc(view.workspace.daily.diff.as_ref(), Some(&update_diff))
                            {
                                view.clear_inclusion_overrides(
                                    draft_key(&update_diff.worktree),
                                    std::slice::from_ref(&update_diff.file.path),
                                );
                                let hunks = if update_diff.ignore_whitespace
                                    || view.workspace.daily.diff_ignore_whitespace
                                {
                                    Vec::new()
                                } else {
                                    view.daily_ui.selected_hunks.iter().copied().collect()
                                };
                                view.dispatch_daily(
                                    DailyAction::UpdateIndex {
                                        diff: update_diff.clone(),
                                        hunks,
                                    },
                                    cx,
                                );
                            }
                        }))
                    },
                ),
            )
            .child(
                icon_button(
                    "working-file-more",
                    Icon::More,
                    tr!(COMMON_MORE_FILE_ACTIONS),
                )
                .menu_trigger(self.menu_open(&MenuKind::WorkingDiffActions))
                .on_click(cx.listener(
                    |view, ev: &gpui::ClickEvent, window, cx| {
                        view.open_menu(MenuKind::WorkingDiffActions, ev.position(), window, cx)
                    },
                )),
            )
    }

    pub(super) fn working_diff_menu_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.preview_only()
            || self.workspace.daily.diff_loading
            || self.workspace.daily.changes_loading
        {
            return Vec::new();
        }
        let Some(patch) = &self.daily_ui.patch else {
            return Vec::new();
        };
        let diff = patch.diff.clone();
        if diff.side == DiffSide::Unstaged && self.file_viewer_ui.is_dirty(&diff.file.path, cx) {
            return vec![menu_item(
                "working-edit-draft",
                tr!(WORKING_EDIT_RESUME),
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    v.start_working_edit(diff.clone(), None, w, cx);
                },
            )];
        }
        let hunks = self.daily_ui.selected_hunks.len();
        let label = if hunks == 0 {
            tr!(COMMIT_ONLY_FILE_ACTION).to_owned()
        } else {
            tr_format!(CommitSelectedHunksAction, hunks)
        };
        let mut items = Vec::new();
        if self.draft_ready(cx) && !self.has_ongoing_operation() && self.daily_can_write() {
            let commit = diff.clone();
            items.push(menu_item(
                "commit-selection",
                label,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if same_arc(view.workspace.daily.diff.as_ref(), Some(&commit)) {
                        view.prepare_commit(Some(commit.clone()), false, window, cx);
                    }
                },
            ));
        }
        let shelf = diff.clone();
        items.push(menu_item(
            "shelve-working-file",
            tr!(COMMIT_SHELVE_FILE_ACTION_COMMIT),
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                if same_arc(view.workspace.daily.diff.as_ref(), Some(&shelf)) {
                    view.open_shelve_dialog(vec![shelf.file.path.clone()], window, cx);
                }
            },
        ));
        items.push(menu_rule());
        items.push(menu_item(
            "rollback-working-file",
            tr!(COMMIT_DISCARD_CHANGES_FILE_ACTION),
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                if same_arc(view.workspace.daily.diff.as_ref(), Some(&diff))
                    && view.daily_can_write()
                {
                    view.open_rollback_dialog(
                        diff.head.clone(),
                        diff.side,
                        diff.file.clone(),
                        window,
                        cx,
                    );
                }
            },
        ));
        items
    }

    fn working_diff_block_actions(
        &self,
        patch: &WorkingPatch,
        cx: &mut Context<Self>,
    ) -> Option<DiffBlockActions> {
        let diff = &patch.diff;
        if matches!(
            diff.file.kind,
            ChangeKind::Conflicted(_) | ChangeKind::TypeChanged | ChangeKind::Untracked
        ) {
            return None;
        }
        if self.preview_only()
            || !diff.block_applicable
            || diff.ignore_whitespace
            || self.workspace.daily.diff_ignore_whitespace
        {
            return None;
        }
        if self.file_viewer_ui.is_dirty(&diff.file.path, cx) {
            return None;
        }
        let disabled = !self.daily_can_write()
            || self.daily_ui.applying_block
            || self.workspace.daily.diff_loading
            || self.workspace.daily.changes_loading;

        match diff.side {
            DiffSide::Unstaged => {
                let weak_revert = cx.entity().downgrade();
                let revert_diff = diff.clone();
                let on_revert = Rc::new(
                    move |block_idx: usize,
                          append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak_revert.update(cx, |view, cx| {
                            view.revert_working_diff_block(
                                revert_diff.clone(),
                                block_idx,
                                append,
                                cx,
                            );
                        });
                    },
                );
                let weak_stage = cx.entity().downgrade();
                let stage_diff = diff.clone();
                let on_stage = Rc::new(
                    move |block_idx: usize,
                          _append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak_stage.update(cx, |view, cx| {
                            view.apply_working_diff_block_to_index(
                                stage_diff.clone(),
                                block_idx,
                                false,
                                cx,
                            );
                        });
                    },
                );
                Some(DiffBlockActions {
                    id_prefix: "work-unstaged-blk",
                    disabled,
                    left_to_right: Some(on_revert),
                    left_icon: Icon::DiffRevert,
                    left_tone: DiffActionTone::Revert,
                    left_tooltip: working_unstaged_revert_tooltip,
                    right_to_left: Some(on_stage),
                    right_icon: Icon::DiffApplyLeft,
                    right_tone: DiffActionTone::Stage,
                    right_tooltip: working_unstaged_stage_tooltip,
                })
            }
            DiffSide::Staged => {
                let weak_unstage = cx.entity().downgrade();
                let unstage_diff = diff.clone();
                let on_unstage = Rc::new(
                    move |block_idx: usize,
                          append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak_unstage.update(cx, |view, cx| {
                            view.apply_working_diff_block_to_index(
                                unstage_diff.clone(),
                                block_idx,
                                append,
                                cx,
                            );
                        });
                    },
                );
                Some(DiffBlockActions {
                    id_prefix: "work-staged-blk",
                    disabled,
                    left_to_right: Some(on_unstage),
                    left_icon: Icon::DiffRevert,
                    left_tone: DiffActionTone::Revert,
                    left_tooltip: working_staged_unstage_tooltip,
                    right_to_left: None,
                    right_icon: Icon::DiffApplyLeft,
                    right_tone: DiffActionTone::Stage,
                    right_tooltip: working_empty_tooltip,
                })
            }
        }
    }

    fn jump_working_diff_block(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(patch) = self.daily_ui.patch.as_ref() else {
            return;
        };
        let total = if self.diff_side_by_side {
            if self.workspace.daily.diff_full_context {
                patch.patch.visible_diff_blocks.len()
            } else {
                patch.patch.diff_blocks.len()
            }
        } else {
            patch.patch.unified_block_rows.len()
        };
        if total == 0 {
            return;
        }
        let next = if delta >= 0 {
            (self.daily_ui.diff_block_idx + delta as usize) % total
        } else {
            (self.daily_ui.diff_block_idx + total - ((-delta) as usize % total)) % total
        };
        self.daily_ui.diff_block_idx = next;
        let target_row = if self.diff_side_by_side {
            if self.workspace.daily.diff_full_context {
                patch
                    .patch
                    .visible_diff_blocks
                    .get(next)
                    .map(|b| b.start_row)
            } else {
                patch.patch.diff_blocks.get(next).map(|b| b.start_row)
            }
        } else {
            patch.patch.unified_block_rows.get(next).copied()
        };
        if let Some(row) = target_row {
            self.daily_ui
                .patch_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn revert_working_diff_block(
        &mut self,
        diff: Arc<ChangeDiff>,
        block_index: usize,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        if self.preview_only()
            || !self.daily_can_write()
            || self.daily_ui.applying_block
            || self.file_viewer_ui.is_dirty(&diff.file.path, cx)
            || diff.ignore_whitespace
            || self.workspace.daily.diff_ignore_whitespace
            || !same_arc(self.workspace.daily.diff.as_ref(), Some(&diff))
        {
            return;
        }
        self.daily_ui.applying_block = true;
        cx.notify();

        let target = diff.worktree.clone();
        let root = target.root.clone();
        let path = diff.file.path.clone();
        cx.spawn(async move |this, cx| {
            let write_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    diff_apply::apply_diff_block_to_local_file(
                        &root,
                        &write_path,
                        diff.patch_bytes()
                            .ok_or(tr!(DIFF_APPLY_DIFF_TOO_LARGE_BINARY_OR_DOES_NOT))?,
                        block_index,
                        append,
                    )
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.daily_ui.applying_block = false;
                match result {
                    Ok(outcome) => {
                        let key = (target.clone(), path.clone());
                        if view.daily_ui.local_undo_target.as_ref() != Some(&key) {
                            view.daily_ui.local_undo_target = Some(key);
                            view.daily_ui.local_undo_stack.clear();
                        }
                        let cacheable = outcome
                            .previous_bytes
                            .as_ref()
                            .is_none_or(|b| b.len() <= MAX_WORKING_UNDO_BYTES);
                        if cacheable {
                            view.daily_ui.local_undo_stack.push(outcome.previous_bytes);
                            while view.daily_ui.local_undo_stack.len() > MAX_WORKING_UNDO_STEPS
                                || (view
                                    .daily_ui
                                    .local_undo_stack
                                    .iter()
                                    .map(|e| e.as_ref().map_or(0, Vec::len))
                                    .sum::<usize>()
                                    > MAX_WORKING_UNDO_TOTAL_BYTES
                                    && view.daily_ui.local_undo_stack.len() > 1)
                            {
                                view.daily_ui.local_undo_stack.remove(0);
                            }
                        }
                        view.notice = Some(if append {
                            tr_format!(CommitAppendedIndexBlock, path = path.display())
                        } else {
                            tr_format!(CommitRevertedDiffBlock, path = path.display())
                        });
                        view.dispatch_daily(DailyAction::ReloadChanges, cx);
                    }
                    Err(err) => {
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn undo_working_diff_block(&mut self, cx: &mut Context<Self>) {
        if self.preview_only() || !self.daily_can_write() || self.daily_ui.applying_block {
            return;
        }
        let Some((target, path)) = self.daily_ui.local_undo_target.clone() else {
            return;
        };
        if self.file_viewer_ui.is_dirty(&path, cx) {
            return;
        }
        let Some(snapshot) = self.daily_ui.local_undo_stack.pop() else {
            return;
        };
        self.daily_ui.applying_block = true;
        cx.notify();

        let root = target.root.clone();
        let write_path = path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    diff_apply::restore_local_file_bytes(&root, &write_path, snapshot.as_deref())
                        .map_err(|err| (err, snapshot))
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.daily_ui.applying_block = false;
                match res {
                    Ok(()) => {
                        view.notice =
                            Some(tr_format!(CommitUndidBlockRevert, path = path.display()));
                        view.dispatch_daily(DailyAction::ReloadChanges, cx);
                    }
                    Err((err, snapshot)) => {
                        view.daily_ui.local_undo_stack.push(snapshot);
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_working_diff_block_to_index(
        &mut self,
        diff: Arc<ChangeDiff>,
        block_index: usize,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        if self.preview_only()
            || !self.daily_can_write()
            || self.daily_ui.applying_block
            || self.file_viewer_ui.is_dirty(&diff.file.path, cx)
            || diff.ignore_whitespace
            || self.workspace.daily.diff_ignore_whitespace
            || !same_arc(self.workspace.daily.diff.as_ref(), Some(&diff))
        {
            return;
        }
        self.daily_ui.applying_block = true;
        cx.notify();

        let target = diff.worktree.clone();
        let target_key = draft_key(&target);
        let side = diff.side;
        let path = diff.file.path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    staging::apply_diff_block_to_index(&target, &diff, block_index, append)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                view.daily_ui.applying_block = false;
                match result {
                    Ok(()) => {
                        view.clear_inclusion_overrides(target_key, std::slice::from_ref(&path));
                        view.notice = Some(match side {
                            DiffSide::Unstaged => {
                                tr_format!(CommitStagedSelectedDiffBlock, path = path.display())
                            }
                            DiffSide::Staged => {
                                tr_format!(CommitUnstagedSelectedDiffBlock, path = path.display())
                            }
                        });
                        view.dispatch_daily(DailyAction::ReloadChanges, cx);
                    }
                    Err(err) => {
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn working_patch_list(&self, patch: &WorkingPatch, cx: &mut Context<Self>) -> AnyElement {
        let verified = same_arc(self.workspace.daily.diff.as_ref(), Some(&patch.diff));
        let content = self.working_patch_rows(patch, cx);
        if verified {
            return content;
        }
        // Use identical hunk geometry. A display-only preview cannot receive
        // pointer events, keyboard hunk actions, or mutation callbacks.
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(content)
            .child(div().absolute().inset_0().occlude())
            .into_any_element()
    }

    fn working_patch_rows(&self, patch: &WorkingPatch, cx: &mut Context<Self>) -> AnyElement {
        patch.patch.sync_layout(
            &self.daily_ui.patch_scroll,
            self.diff_side_by_side,
            patch.diff.full_context,
        );
        let block_actions = self.working_diff_block_actions(patch, cx);
        if self.diff_side_by_side {
            let full_context = patch.diff.full_context;
            let (left_label, right_label) = match patch.diff.side {
                DiffSide::Staged => (tr!(COMMIT_HEAD), tr!(COMMIT_STAGED_INDEX)),
                DiffSide::Unstaged => (tr!(COMMIT_INDEX), tr!(COMMIT_WORKING_TREE)),
            };
            let ruler_scroll = self.daily_ui.patch_scroll.clone();
            let sel_patch = patch.patch.clone();
            let sel_scroll = self.daily_ui.patch_scroll.clone();
            let selection_host =
                (!self.workspace.daily.diff_loading).then(|| self.diff_selection_host(cx));
            let h_scroll = patch.patch.h_scroll.clone();
            let center_w = block_actions
                .as_ref()
                .map_or(SplitActionColumns::NONE, DiffBlockActions::columns)
                .center_width();
            let list_actions = block_actions.clone();
            let row_count = if full_context {
                patch.patch.visible_split_rows.len()
            } else {
                patch.patch.split_rows.len()
            };
            let list_wrap = div().flex_1().min_h_0().min_w_0().flex().flex_col().child(
                uniform_list(
                    "working-patch-split-lines",
                    row_count,
                    cx.processor(move |view, range: Range<usize>, _, cx| {
                        let Some(patch) = view.daily_ui.patch.as_ref() else {
                            return Vec::new();
                        };
                        let scroll_x = patch.patch.h_scroll.offset();
                        let syntax_guard = patch.patch.borrow_syntax();
                        range
                            .filter_map(|vis_or_raw| {
                                let index = if full_context {
                                    *patch.patch.visible_split_rows.get(vis_or_raw)?
                                } else {
                                    vis_or_raw
                                };
                                let row = patch.patch.split_rows.get(index)?;
                                if !full_context
                                    && let Some(id) = patch.split_headers.get(&index)
                                    && let SplitDiffRow::Banner { text, .. } = row
                                {
                                    Some(view.hunk_row(patch, *id, text.as_ref(), cx))
                                } else {
                                    let meta = patch.patch.split_meta.get(index);
                                    let (left_syntax, right_syntax) = syntax_guard
                                        .as_ref()
                                        .map_or((&[][..], &[][..]), |s| s.split_at(index));
                                    Some(
                                        row.render_modern_with_actions(
                                            meta,
                                            scroll_x,
                                            left_syntax,
                                            right_syntax,
                                            list_actions.as_ref(),
                                            index,
                                            Some(&patch.patch.selection),
                                        )
                                        .into_any_element(),
                                    )
                                }
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.daily_ui.patch_scroll)
                .flex_1()
                .min_h_0()
                .min_w_0(),
            );
            let container = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(rgb(theme().panel))
                .child(split_column_header_with_center(
                    left_label,
                    right_label,
                    Some(&h_scroll),
                    center_w,
                ))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(attach_diff_selection_handlers(
                            list_wrap,
                            sel_patch,
                            sel_scroll,
                            selection_host,
                            true,
                        ))
                        .child(diff_overview_ruler(
                            &patch.patch,
                            ruler_scroll,
                            if full_context {
                                DiffRulerMode::SplitVisible
                            } else {
                                DiffRulerMode::SplitAll
                            },
                        )),
                )
                .children(split_horizontal_scrollbar_with_center(&h_scroll, center_w));
            return attach_split_hscroll_handlers(container, h_scroll).into_any_element();
        }
        let full_context = patch.diff.full_context;
        let ruler_scroll = self.daily_ui.patch_scroll.clone();
        let sel_patch = patch.patch.clone();
        let sel_scroll = self.daily_ui.patch_scroll.clone();
        let selection_host =
            (!self.workspace.daily.diff_loading).then(|| self.diff_selection_host(cx));
        let list_wrap = div().flex_1().min_h_0().min_w_0().flex().flex_col().child(
            uniform_list(
                "working-patch-lines",
                patch.patch.lines.len(),
                cx.processor(move |view, range: Range<usize>, _, cx| {
                    let Some(patch) = view.daily_ui.patch.as_ref() else {
                        return Vec::new();
                    };
                    let syntax_guard = patch.patch.borrow_syntax();
                    range
                        .filter_map(|index| {
                            let line = patch.patch.lines.get(index)?;
                            Some(
                                if !full_context && let Some(id) = patch.headers.get(&index) {
                                    view.hunk_row(patch, *id, line.text.as_ref(), cx)
                                } else {
                                    let block_start = patch
                                        .patch
                                        .unified_block_starts
                                        .get(index)
                                        .copied()
                                        .flatten();
                                    let spans = syntax_guard
                                        .as_ref()
                                        .map_or(&[][..], |s| s.unified_at(index));
                                    line.row_with_options(
                                        spans,
                                        block_start,
                                        block_actions.as_ref(),
                                        index,
                                        None,
                                        Some(&patch.patch.selection),
                                        UnifiedGutter::Both,
                                    )
                                    .into_any_element()
                                },
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .with_width_from_item(patch.patch.longest)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .track_scroll(&self.daily_ui.patch_scroll)
            .flex_1()
            .min_h_0()
            .min_w_0(),
        );
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(theme().panel))
            .child(attach_diff_selection_handlers(
                list_wrap,
                sel_patch,
                sel_scroll,
                selection_host,
                false,
            ))
            .child(diff_overview_ruler(
                &patch.patch,
                ruler_scroll,
                DiffRulerMode::Unified,
            ))
            .into_any_element()
    }

    fn hunk_row(
        &self,
        patch: &WorkingPatch,
        id: usize,
        title: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.preview_only() {
            return div()
                .h(px(githalo::code_style::row_height_px()))
                .px(px(8.))
                .text_color(rgb(theme().link))
                .child(elide(title.to_owned()))
                .into_any_element();
        }
        let ignore_ws = patch.diff.ignore_whitespace || self.workspace.daily.diff_ignore_whitespace;
        let selected = !ignore_ws && self.daily_ui.selected_hunks.contains(&id);
        let toggled = if selected {
            Toggled::True
        } else {
            Toggled::False
        };
        let diff = patch.diff.clone();
        let target_line = patch.diff.hunks.get(id).map(|h| h.new_start);
        let label = format!("{} {}  {title}", tr!(COMMIT_HUNK), id + 1);
        let t = theme();
        let can_fullscreen_hunk =
            !self.workspace.daily.diff_full_context && target_line.is_some_and(|l| l > 0);
        div()
            .id(("working-hunk", id))
            .role(Role::CheckBox)
            .aria_label(label.clone())
            .aria_toggled(toggled)
            .tab_index(0)
            .w_full()
            .h(px(githalo::code_style::row_height_px()))
            .overflow_hidden()
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(rgb(if selected { t.active } else { t.diff_hunk_bg }))
            .text_color(rgb(t.link))
            .text_size(px(
                (githalo::code_style::font_size_px() * 0.92).clamp(11.0, 16.0)
            ))
            .whitespace_nowrap()
            .map(|b| Control::row(b, false, !ignore_ws))
            .when(!ignore_ws, |row| row.child(check_indicator(selected)))
            .when(ignore_ws, |row| {
                row.opacity(0.68).tooltip(tooltip(
                    tr!(COMMIT_HUNK_SELECTION_DISABLED_WHILE_IGNORE_WHITESPACE_ACTIVE).to_owned(),
                ))
            })
            .child(elide(label).flex_1().min_w_0())
            .when(can_fullscreen_hunk, |row| {
                row.child(
                    div()
                        .id(("working-hunk-fullscreen", id))
                        .role(Role::Button)
                        .tab_index(0)
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(px(17.))
                        .px(px(7.))
                        .rounded(px(999.))
                        .bg(rgb(t.card))
                        .border_1()
                        .border_color(rgb(t.border_strong))
                        .text_size(px(10.))
                        .text_color(rgb(t.brand_text))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .tooltip(tooltip(
                            tr!(COMMON_CLICK_VIEW_FULL_FILE_COMPARISON_FULLSCREEN).to_owned(),
                        ))
                        .hover(move |s| s.bg(rgb(t.brand_bg)).border_color(rgb(t.brand_border)))
                        .map(|b| Control::custom(b, true, rgb(theme().selected_pressed).into()))
                        .child(icon_sized(Icon::Maximize, t.brand_text, 10.))
                        .child(tr!(COMMON_FULL_FILE))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            cx.stop_propagation();
                            if view.workspace.daily.diff_loading {
                                return;
                            }
                            view.enter_fullscreen_diff(
                                FullscreenDiffSource::Working,
                                true,
                                target_line,
                                window,
                                cx,
                            );
                        })),
                )
            })
            .when(!ignore_ws, |row| {
                row.on_click(cx.listener(move |view, _, _, cx| {
                    if same_arc(view.workspace.daily.diff.as_ref(), Some(&diff))
                        && !view.daily_ui.selected_hunks.remove(&id)
                    {
                        view.retain_active_tab();
                        view.daily_ui.selected_hunks.insert(id);
                    }
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    fn prepare_commit(
        &mut self,
        diff: Option<Arc<ChangeDiff>>,
        push_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || !self.draft_ready(cx) || self.workspace.daily.changes_loading
        {
            return;
        }
        let Some(snapshot) = self.workspace.daily.changes.clone() else {
            return;
        };
        if diff
            .as_ref()
            .is_some_and(|d| self.file_viewer_ui.is_dirty(&d.file.path, cx))
        {
            self.notice = Some(tr!(WORKING_EDIT_REQUIRED).into());
            cx.notify();
            return;
        }
        if diff.is_some() && !same_arc(self.workspace.daily.diff.as_ref(), diff.as_ref()) {
            return;
        }
        let Some(draft) = self.draft() else { return };
        let message = draft.read(cx).text().to_owned();
        let hunks = diff.as_ref().map_or_else(Vec::new, |_| {
            self.daily_ui.selected_hunks.iter().copied().collect()
        });
        let target = snapshot.worktree.clone();
        self.open_git_review(
            ReviewDialog::Commit { push_after },
            target,
            DailyAction::PrepareCommit {
                snapshot,
                diff,
                hunks,
                message,
            },
            window,
            cx,
        );
    }
}

pub(super) fn check_indicator(selected: bool) -> Div {
    tri_check_indicator(if selected {
        CheckState::Checked
    } else {
        CheckState::Unchecked
    })
}

pub(super) fn tri_check_indicator(state: CheckState) -> Div {
    let t = theme();
    let (bg, border, fg, glyph) = match state {
        CheckState::Checked => (
            t.check_checked_bg,
            t.check_checked_border,
            t.check_checked_fg,
            "✓",
        ),
        CheckState::Partial => (t.accent_bg, t.link, t.link, "−"),
        CheckState::Unchecked => (t.panel, t.check_unchecked_border, t.subtle, ""),
    };
    div()
        .size(px(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_color(rgb(fg))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .child(glyph)
}

pub(super) fn commit_file_count_suffix(n: usize) -> String {
    tr_format!(FileCount, n)
}

fn stage_action_button(
    id: (&'static str, usize),
    is_stage: bool,
    tooltip_text: &str,
    count: usize,
    enabled: bool,
) -> Stateful<Div> {
    let t = theme();
    let multiple = count > 1;
    let kind = if is_stage { Icon::Add } else { Icon::Minus };
    let fg = if multiple { t.brand_text } else { t.muted };
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(tooltip_text.to_owned())
        .tooltip(tooltip(tooltip_text.to_owned()))
        .h(px(20.))
        .min_w(px(20.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(multiple, |b| {
            b.px(px(4.))
                .gap(px(2.))
                .bg(rgb(t.panel))
                .border_1()
                .border_color(rgb(t.brand_border))
                .text_size(rems(0.7))
                .text_color(rgb(fg))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(enabled, |b| {
            b.tab_index(0)
                .cursor_pointer()
                .focus_visible(move |s| s.border_1().border_color(rgb(t.brand)))
                .hover(move |s| s.bg(rgb(t.border)))
                .active(move |s| s.bg(rgb(t.border_strong)))
        })
        .when(!enabled, |b| b.opacity(0.45))
        .child(icon_sized(kind, fg, 12.))
        .when(multiple, |b| b.child(count.to_string()))
}

pub(super) fn path_label(file: &FileChange) -> String {
    match &file.previous_path {
        Some(previous) => format!("{} → {}", previous.display(), file.path.display()),
        None => file.path.to_string_lossy().into_owned(),
    }
}

fn is_valid_daily_key(
    workspace: &githalo::workspace::Workspace,
    id: WorktreeId,
    revision: u64,
) -> bool {
    workspace
        .repo(id)
        .is_some_and(|repo| repo.target.path_revision == revision)
        || workspace
            .active_linked
            .as_ref()
            .is_some_and(|w| w.target.id == id && w.target.path_revision == revision)
}

fn draft_key(worktree: &WorktreeTarget) -> (WorktreeId, u64) {
    (worktree.id, worktree.path_revision)
}

fn same_arc<T>(before: Option<&Arc<T>>, after: Option<&Arc<T>>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => Arc::ptr_eq(before, after),
        (None, None) => true,
        _ => false,
    }
}

fn side_label(side: DiffSide) -> &'static str {
    match side {
        DiffSide::Staged => tr!(COMMON_STAGED),
        DiffSide::Unstaged => tr!(COMMON_UNSTAGED),
    }
}

fn change_status(kind: &ChangeKind) -> (&'static str, String, u32) {
    let (mark, text, color) = match kind {
        ChangeKind::Added => ("A", tr!(COMMIT_ADDED), theme().success),
        ChangeKind::Modified => ("M", tr!(COMMIT_MODIFIED), theme().link),
        ChangeKind::Deleted => ("D", tr!(COMMIT_DELETED), theme().error),
        ChangeKind::Renamed => ("R", tr!(COMMIT_RENAMED), theme().warning),
        ChangeKind::Copied => ("C", tr!(COMMIT_COPIED), theme().warning),
        ChangeKind::TypeChanged => ("T", tr!(COMMIT_TYPE_CHANGED), theme().warning),
        ChangeKind::Untracked => ("U", tr!(COMMON_UNTRACKED), theme().untracked_fg),
        ChangeKind::Conflicted(code) => {
            return (
                "!",
                format!("{} {code}", tr!(COMMIT_CONFLICTED)),
                theme().error,
            );
        }
    };
    (mark, text.into(), color)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn file(path: &str, kind: ChangeKind) -> FileChange {
        FileChange {
            path: PathBuf::from(path),
            previous_path: None,
            kind,
        }
    }

    fn run_test_git(root: &Path, args: &[&str]) {
        let mut cmd = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"GIT_") {
                cmd.env_remove(key);
            }
        }
        let out = cmd
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(["-c", "init.templateDir=", "-C"])
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_test_repo() -> (tempfile::TempDir, WorktreeTarget) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        run_test_git(&root, &["init", "--quiet", "--initial-branch=main"]);
        run_test_git(&root, &["config", "--local", "user.name", "UI Test"]);
        run_test_git(
            &root,
            &["config", "--local", "user.email", "ui@example.test"],
        );
        run_test_git(&root, &["config", "--local", "commit.gpgSign", "false"]);
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root,
            path_revision: 0,
        };
        (dir, target)
    }

    #[test]
    fn compacts_middle_directories_and_computes_tri_state_checks() {
        let mut root = DirNode::default();
        let f1 = MergedChange::from_pair(
            Some(file("部署运维/测试环境/README.md", ChangeKind::Modified)),
            None,
            None,
        )
        .unwrap();
        let f2 = MergedChange::from_pair(
            Some(file("部署运维/测试环境/partial.rs", ChangeKind::Modified)),
            Some(file("部署运维/测试环境/partial.rs", ChangeKind::Modified)),
            None,
        )
        .unwrap();
        assert_eq!(f1.state, CheckState::Checked);
        assert_eq!(f2.state, CheckState::Partial);

        root.insert(&["部署运维".into(), "测试环境".into()], f1);
        root.insert(&["部署运维".into(), "测试环境".into()], f2);

        let mut rows = Vec::new();
        root.flatten(CommitGroupKind::Changes, "", 2, &HashSet::new(), &mut rows);
        assert_eq!(rows.len(), 3);
        match &rows[0] {
            CommitTreeRow::Directory {
                display_name,
                file_count,
                state,
                ..
            } => {
                assert_eq!(display_name, "部署运维/测试环境");
                assert_eq!(*file_count, 2);
                assert_eq!(*state, CheckState::Partial);
            }
            other => panic!("expected compacted directory row, got {other:?}"),
        }
    }

    #[test]
    fn commit_scope_labels_distinguish_staged_checked_and_amend() {
        assert_ne!(
            commit_button_label(false, true, 1),
            commit_button_label(false, false, 1)
        );
        assert!(commit_button_label(false, false, 12).contains("12"));
        assert_eq!(
            commit_button_label(true, true, 3),
            commit_button_label(true, false, 0)
        );
        let staged = hunk_scope_hint(DiffSide::Staged, true, None);
        let excluded = hunk_scope_hint(DiffSide::Unstaged, true, None);
        assert_ne!(staged, excluded);
        assert_eq!(excluded, hunk_scope_hint(DiffSide::Unstaged, false, None));
        assert_eq!(
            excluded,
            hunk_scope_hint(DiffSide::Unstaged, true, Some(PathInclusion::IncludeAll))
        );
        assert_ne!(
            excluded,
            hunk_scope_hint(DiffSide::Unstaged, false, Some(PathInclusion::IncludeAll))
        );
        assert_ne!(
            staged,
            hunk_scope_hint(DiffSide::Staged, false, Some(PathInclusion::Exclude))
        );
    }

    #[test]
    fn effective_merged_check_state_covers_all_combinations() {
        assert_eq!(
            effective_merged_check_state(true, false, None),
            CheckState::Checked
        );
        assert_eq!(
            effective_merged_check_state(true, true, None),
            CheckState::Partial
        );
        assert_eq!(
            effective_merged_check_state(false, true, None),
            CheckState::Unchecked
        );
        assert_eq!(
            effective_merged_check_state(false, true, Some(PathInclusion::IncludeAll)),
            CheckState::Checked
        );
        assert_eq!(
            effective_merged_check_state(true, true, Some(PathInclusion::IncludeAll)),
            CheckState::Checked
        );
        assert_eq!(
            effective_merged_check_state(true, false, Some(PathInclusion::Exclude)),
            CheckState::Unchecked
        );
        assert_eq!(
            effective_merged_check_state(true, true, Some(PathInclusion::Exclude)),
            CheckState::Unchecked
        );
    }

    #[test]
    fn staging_selection_follows_visible_files_and_stays_on_one_side() {
        let (_dir, target) = init_test_repo();
        let mut snapshot = staging::changes(&target).unwrap();
        snapshot.staged = vec![file("a", ChangeKind::Added)];
        snapshot.unstaged = vec![
            file("a", ChangeKind::Modified),
            file("b", ChangeKind::Deleted),
            file("conflict", ChangeKind::Conflicted("UU".into())),
            file("dir/c", ChangeKind::Untracked),
            file("hidden/d", ChangeKind::Modified),
        ];
        let collapsed = HashSet::from(["d:g:unstaged:hidden".to_owned()]);
        let (rows, _) = build_commit_tree_rows(&snapshot, true, true, &collapsed, None);
        let rows = Arc::new(CommitRows::new(rows, true));
        let index = |side, path: &str| {
            rows.rows
                .iter()
                .position(|row| match row {
                    CommitTreeRow::File { entry, .. } => {
                        entry.preferred_side == side && entry.path == Path::new(path)
                    }
                    _ => false,
                })
                .unwrap()
        };
        let mut tree = CommitTreeCache {
            rows: Some(rows.clone()),
            ..Default::default()
        };
        let a = index(DiffSide::Unstaged, "a");
        let b = index(DiffSide::Unstaged, "b");
        let c = index(DiffSide::Unstaged, "dir/c");
        let selected = |tree: &CommitTreeCache| {
            tree.selection
                .as_ref()
                .unwrap()
                .paths(&rows)
                .into_iter()
                .collect::<BTreeSet<_>>()
        };
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<BTreeSet<_>>();

        tree.select_file(a, false, false, None);
        tree.select_file(c, false, true, None);
        assert_eq!(selected(&tree), paths(&["a", "dir/c"]));
        tree.select_file(a, false, true, None);
        assert_eq!(selected(&tree), paths(&["dir/c"]));
        let first = a.min(b).min(c);
        let last = a.max(b).max(c);
        tree.select_file(last, false, false, None);
        tree.select_file(first, true, false, None);
        assert_eq!(selected(&tree), paths(&["a", "b", "dir/c"]));
        tree.select_file(a, false, false, None);
        tree.select_all(None);
        assert_eq!(selected(&tree), paths(&["a", "b", "dir/c"]));
        tree.select_file(index(DiffSide::Staged, "a"), true, false, None);
        assert_eq!(selected(&tree), paths(&["a"]));
        assert_eq!(tree.selection.as_ref().unwrap().side, DiffSide::Staged);
        tree.select_file(b, false, true, None);
        assert_eq!(selected(&tree), paths(&["b"]));
        tree.select_file(b, false, true, None);
        assert!(selected(&tree).is_empty());
    }

    #[test]
    fn batch_selection_round_trips_only_picked_files_in_the_index() {
        let (_dir, target) = init_test_repo();
        for name in ["a", "b", "c"] {
            std::fs::write(target.root.join(name), "base").unwrap();
        }
        run_test_git(&target.root, &["add", "."]);
        run_test_git(&target.root, &["commit", "-qm", "init"]);
        std::fs::write(target.root.join("b"), "staged").unwrap();
        run_test_git(&target.root, &["add", "b"]);
        for name in ["a", "b", "c"] {
            std::fs::write(target.root.join(name), "working").unwrap();
        }
        let pick = |snapshot: &ChangesSnapshot, side| {
            let (rows, _) = build_commit_tree_rows(snapshot, true, false, &HashSet::new(), None);
            let rows = Arc::new(CommitRows::new(rows, true));
            let mut tree = CommitTreeCache {
                rows: Some(rows.clone()),
                ..Default::default()
            };
            for (index, row) in rows.rows.iter().enumerate() {
                if let CommitTreeRow::File { entry, .. } = row
                    && entry.preferred_side == side
                    && entry.path != Path::new("b")
                {
                    tree.select_file(index, false, true, None);
                }
            }
            tree.selection.unwrap().paths(&rows)
        };
        let before = staging::changes(&target).unwrap();
        let paths = pick(&before, DiffSide::Unstaged);
        assert_eq!(
            staging::batch_stage_paths(&target, &before, &paths).unwrap(),
            2
        );
        let staged = staging::changes(&target).unwrap();
        assert_eq!(staged.unstaged, [file("b", ChangeKind::Modified)]);
        let paths = pick(&staged, DiffSide::Staged);
        assert_eq!(
            staging::batch_unstage_paths(&target, &staged, &paths).unwrap(),
            2
        );
        let after = staging::changes(&target).unwrap();
        assert_eq!(after.staged, before.staged);
        assert_eq!(after.unstaged, before.unstaged);
    }

    #[test]
    fn merged_tree_keeps_checked_untracked_file_in_unversioned_group() {
        let (_dir, target) = init_test_repo();
        std::fs::write(target.root.join("tracked.txt"), "v1\n").unwrap();
        run_test_git(&target.root, &["add", "tracked.txt"]);
        run_test_git(&target.root, &["commit", "-qm", "init"]);

        std::fs::write(target.root.join("tracked.txt"), "v2\n").unwrap();
        std::fs::create_dir_all(target.root.join("docs/releases")).unwrap();
        std::fs::write(target.root.join("docs/releases/new.md"), "# note\n").unwrap();

        let snap = staging::changes(&target).unwrap();
        let mut overrides = BTreeMap::new();
        overrides.insert(
            PathBuf::from("docs/releases/new.md"),
            PathInclusion::IncludeAll,
        );

        let (rows, stats) =
            build_commit_tree_rows(&snap, false, true, &HashSet::new(), Some(&overrides));
        assert_eq!(stats.checked_count, 1);
        assert_eq!(stats.partial_count, 0);
        assert_eq!(stats.checked_non_conflicted_count, 1);

        let changes_group = rows.iter().find_map(|r| match r {
            CommitTreeRow::Group {
                kind: CommitGroupKind::Changes,
                file_count,
                state,
                ..
            } => Some((*file_count, *state)),
            _ => None,
        });
        assert_eq!(changes_group, Some((1, CheckState::Unchecked)));

        let unversioned_group = rows.iter().find_map(|r| match r {
            CommitTreeRow::Group {
                kind: CommitGroupKind::Unversioned,
                file_count,
                state,
                ..
            } => Some((*file_count, *state)),
            _ => None,
        });
        assert_eq!(unversioned_group, Some((1, CheckState::Checked)));

        let untracked_row = rows.iter().find_map(|r| match r {
            CommitTreeRow::File { entry, .. }
                if entry.path == Path::new("docs/releases/new.md") =>
            {
                Some(entry)
            }
            _ => None,
        });
        let untracked_row = untracked_row.expect("untracked file row should exist");
        assert!(untracked_row.is_untracked);
        assert_eq!(untracked_row.state, CheckState::Checked);
    }

    #[test]
    fn merged_tree_aggregates_overrides_and_stats_accurately() {
        let (_dir, target) = init_test_repo();
        std::fs::write(target.root.join("staged_only.txt"), "a\n").unwrap();
        std::fs::write(target.root.join("partial.txt"), "1\n2\n3\n").unwrap();
        run_test_git(&target.root, &["add", "-A"]);
        run_test_git(&target.root, &["commit", "-qm", "init"]);

        std::fs::write(target.root.join("staged_only.txt"), "staged\n").unwrap();
        std::fs::write(target.root.join("partial.txt"), "1-staged\n2\n3\n").unwrap();
        run_test_git(&target.root, &["add", "staged_only.txt", "partial.txt"]);
        std::fs::write(target.root.join("partial.txt"), "1-staged\n2\n3-unstaged\n").unwrap();
        std::fs::write(target.root.join("new_note.md"), "hello\n").unwrap();

        let snap = staging::changes(&target).unwrap();

        // 默认无覆盖：staged_only 为 Checked，partial 为 Partial，new_note 为 Unchecked
        let (_, default_stats) = build_commit_tree_rows(&snap, false, false, &HashSet::new(), None);
        assert_eq!(
            default_stats,
            CommitTreeStats {
                checked_count: 2,
                partial_count: 1,
                checked_non_conflicted_count: 2,
                untracked: 1,
                tracked_unstaged: 1,
            }
        );

        // 覆盖：排除 staged_only，全选 partial，勾选 new_note
        let mut overrides = BTreeMap::new();
        overrides.insert(PathBuf::from("staged_only.txt"), PathInclusion::Exclude);
        overrides.insert(PathBuf::from("partial.txt"), PathInclusion::IncludeAll);
        overrides.insert(PathBuf::from("new_note.md"), PathInclusion::IncludeAll);
        let (rows, ov_stats) =
            build_commit_tree_rows(&snap, false, false, &HashSet::new(), Some(&overrides));
        assert_eq!(
            ov_stats,
            CommitTreeStats {
                checked_count: 2,
                partial_count: 0,
                checked_non_conflicted_count: 2,
                untracked: 1,
                tracked_unstaged: 1,
            }
        );
        let changes_state = rows.iter().find_map(|r| match r {
            CommitTreeRow::Group {
                kind: CommitGroupKind::Changes,
                state,
                ..
            } => Some(*state),
            _ => None,
        });
        assert_eq!(changes_state, Some(CheckState::Partial));

        // 切换到按暂存状态视图时，忽略合并列表覆盖，忠实统计真实 Index 的 2 个已暂存文件
        let (_, staging_stats) =
            build_commit_tree_rows(&snap, true, false, &HashSet::new(), Some(&overrides));
        assert_eq!(
            staging_stats,
            CommitTreeStats {
                checked_count: 2,
                partial_count: 0,
                checked_non_conflicted_count: 2,
                untracked: 1,
                tracked_unstaged: 1,
            }
        );
    }
}
