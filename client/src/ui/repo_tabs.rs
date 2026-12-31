//! Repository-level navigation. A tab owns only a bookmark; mutable Git state
//! always goes through Workspace and is validated again on activation.
use super::*;
use githalo::branch_ops::sync::BranchSummary;
use githalo::workspace::{HistoryWindow, SidebarPull};
use gpui::{
    Bounds, ScrollWheelEvent, canvas, fill, linear_color_stop, linear_gradient, point, rgba, size,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(super) struct SearchLocation {
    pub oid: String,
    pub file: Option<PathBuf>,
}

#[derive(Clone, Debug)]
enum SidebarReview {
    Current(Box<SidebarPull>),
    Branches(Arc<BranchSummary>, RemoteOperation),
}

impl SidebarReview {
    fn target(&self) -> &WorktreeTarget {
        match self {
            Self::Current(pull) => pull.target(),
            Self::Branches(summary, _) => &summary.target,
        }
    }
    fn valid(&self, workspace: &Workspace) -> bool {
        match self {
            Self::Current(pull) => {
                workspace.sidebar_pull(pull.target().id).as_ref() == Some(pull.as_ref())
            }
            Self::Branches(summary, _) => workspace.summary_is_current(summary),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Switch {
    pub target: Option<WorktreeTarget>,
    pub group: Option<Option<GroupId>>,
    pub keep: bool,
    pub closing: Option<WorktreeTarget>,
    pub locate: Option<SearchLocation>,
    pub panel: Option<Panel>,
    review: Option<SidebarReview>,
}

#[derive(Clone)]
struct ViewState {
    panel: Panel,
    history: HistoryWindow,
    selected: Option<String>,
    query: String,
    branches: String,
    collapsed: HashSet<String>,
    branch_key: Option<String>,
    only_favorites: bool,
    log_scroll: UniformListScrollHandle,
    branch_scroll: UniformListScrollHandle,
    stash: StashSubTab,
    task_active: bool,
    files: githalo::workspace::ProjectTabs,
    project_filter: String,
    project_scroll: UniformListScrollHandle,
    diff_path: Option<PathBuf>,
    diff_parent: Option<String>,
    expanded: bool,
}
impl Default for ViewState {
    fn default() -> Self {
        Self {
            panel: Panel::Repositories,
            history: HistoryWindow::default(),
            selected: None,
            query: String::new(),
            branches: String::new(),
            collapsed: Default::default(),
            branch_key: Some("head".to_owned()),
            only_favorites: false,
            log_scroll: Default::default(),
            branch_scroll: Default::default(),
            stash: Default::default(),
            task_active: false,
            files: Default::default(),
            project_filter: String::new(),
            project_scroll: Default::default(),
            diff_path: None,
            diff_parent: None,
            expanded: false,
        }
    }
}
struct Bookmark {
    target: WorktreeTarget,
    view: ViewState,
    return_to: Option<ViewState>,
}

struct PendingTabFile {
    target: WorktreeTarget,
    oid: String,
    path: PathBuf,
    parent: Option<String>,
    expanded: bool,
    reveal: bool,
}

impl PendingTabFile {
    fn take_ready(pending: &mut Option<Self>, workspace: &Workspace) -> Option<Self> {
        let file = pending.as_ref()?;
        if workspace.active_target() != Some(&file.target) {
            *pending = None;
            return None;
        }
        // Returning from a search keeps the located commit visible until the
        // original history arrives. A matching cached selection is usable now.
        if workspace.selected_commit.as_ref() != Some(&file.oid) {
            if !workspace.history_loading {
                *pending = None;
            }
            return None;
        }
        pending.take_if(|_| !workspace.changes_loading)
    }
}

#[derive(Default)]
struct Rail {
    ids: Vec<WorktreeId>,
    preview: Option<WorktreeId>,
    positions: HashMap<WorktreeId, usize>,
    recency: Vec<WorktreeId>,
}
impl Rail {
    fn from_preferences(prefs: &AppPreferences) -> Self {
        let mut rail = Self {
            ids: prefs
                .open_tabs
                .iter()
                .copied()
                .filter_map(WorktreeId::new)
                .collect(),
            preview: prefs.preview_tab.and_then(WorktreeId::new),
            recency: prefs
                .recent_repos
                .iter()
                .rev()
                .copied()
                .filter_map(WorktreeId::new)
                .collect(),
            ..Self::default()
        };
        rail.rebuild();
        if let Some(active) = prefs.active_tab.and_then(WorktreeId::new)
            && rail.positions.contains_key(&active)
        {
            rail.open(active, false);
        }
        rail
    }

    fn startup_order(&self) -> Vec<WorktreeId> {
        // Older profiles only recorded pinned tabs and recent visits.
        self.recency
            .iter()
            .rev()
            .chain(&self.ids)
            .copied()
            .collect()
    }

    fn rebuild(&mut self) {
        self.positions = self
            .ids
            .iter()
            .enumerate()
            .map(|(i, &id)| (id, i))
            .collect();
        self.recency.retain(|id| self.positions.contains_key(id));
        self.preview = self.preview.filter(|id| self.positions.contains_key(id));
    }
    fn open(&mut self, id: WorktreeId, keep: bool) -> Option<WorktreeId> {
        let mut old = None;
        if !self.positions.contains_key(&id) {
            if !keep
                && let Some(temp) = self.preview.take()
                && let Some(&n) = self.positions.get(&temp)
            {
                self.ids[n] = id;
                old = Some(temp);
            } else {
                self.ids.push(id)
            }
            if !keep {
                self.preview = Some(id);
            }
            self.rebuild();
        } else if keep && self.preview == Some(id) {
            self.preview = None
        }
        self.recency.retain(|v| v != &id);
        self.recency.push(id);
        old
    }
    fn remove(&mut self, id: WorktreeId) {
        self.ids.retain(|v| v != &id);
        self.rebuild();
    }
    fn last_other(&self, id: WorktreeId) -> Option<WorktreeId> {
        self.recency
            .iter()
            .rev()
            .find(|&&v| v != id)
            .copied()
            .or_else(|| self.ids.iter().copied().find(|&v| v != id))
    }
}

#[derive(Clone, Copy)]
struct Slide {
    start: Instant,
    from: f32,
    to: f32,
    fade: bool,
}
impl Slide {
    fn sample(self, now: Instant) -> (f32, f32, f32, bool) {
        let t = (now.saturating_duration_since(self.start).as_secs_f32()
            / if self.fade { 0.12 } else { 0.18 })
        .min(1.);
        let u = 1. - (1. - t).powi(3);
        if self.fade {
            return (self.to, 0.72 + 0.28 * u, 0.25 + 0.75 * u, t < 1.);
        }
        let stretch = (self.to - self.from).abs().min(1.23) * 0.13;
        (
            self.from + (self.to - self.from) * u,
            1. + stretch * (u * std::f32::consts::PI).sin(),
            1.,
            t < 1.,
        )
    }
}

pub(super) struct RepoTabs {
    rail: Rail,
    views: BTreeMap<WorktreeId, Bookmark>,
    startup: Option<Rail>,
    scroll: f32,
    slide: Option<Slide>,
    room: f32,
    reveal: bool,
    pub focus: FocusHandle,
    pub reduce_motion: bool,
    pub system_reduce_motion: bool,
    pub prefer_column: bool,
    pending_file: Option<PendingTabFile>,
    pub drawer: bool,
    pub narrow: bool,
    last_catalog: u64,
}
impl RepoTabs {
    pub fn new(
        prefs: &AppPreferences,
        workspace: &mut Workspace,
        cx: &mut Context<DesktopView>,
    ) -> Self {
        let startup = Rail::from_preferences(prefs);
        workspace.prefer_initial_tabs(startup.startup_order());
        Self {
            rail: Rail::default(),
            views: Default::default(),
            startup: Some(startup),
            scroll: 0.,
            slide: None,
            room: 0.,
            reveal: true,
            focus: cx.focus_handle(),
            reduce_motion: prefs.reduce_motion,
            system_reduce_motion: false,
            prefer_column: prefs.show_branches_panel,
            pending_file: None,
            drawer: false,
            narrow: false,
            last_catalog: 0,
        }
    }
    pub fn ids(&self) -> &[WorktreeId] {
        &self.rail.ids
    }
    pub fn session(&self) -> (Vec<i64>, Option<i64>, Option<i64>) {
        // A preferences write can precede the first successful registry read.
        let rail = self.startup.as_ref().unwrap_or(&self.rail);
        (
            rail.ids.iter().map(|id| id.get()).collect(),
            rail.recency.last().map(|id| id.get()),
            rail.preview.map(|id| id.get()),
        )
    }
    pub fn contains(&self, id: WorktreeId) -> bool {
        self.rail.positions.contains_key(&id)
    }
    fn location(&self, id: WorktreeId) -> Option<&Bookmark> {
        self.views.get(&id)
    }
    fn remove(&mut self, id: WorktreeId) {
        self.rail.remove(id);
        self.views.remove(&id);
        self.slide = None
    }
    fn activate(&mut self, old: Option<WorktreeId>, id: WorktreeId, keep: bool) {
        self.reveal = true;
        let before = old.and_then(|v| self.rail.positions.get(&v)).copied();
        if let Some(expired) = self.rail.open(id, keep) {
            self.views.remove(&expired);
        }
        if old != Some(id) {
            let now = Instant::now();
            let to = self.rail.positions[&id] as f32;
            self.slide = before.map(|i| {
                let from = self.slide.map(|s| s.sample(now).0).unwrap_or(i as f32);
                Slide {
                    start: now,
                    from,
                    to,
                    fade: (from - to).abs() > 2.05 || (from - to).abs() < 0.01,
                }
            });
        }
    }
}
#[derive(Clone, Copy)]
struct Layout {
    width: f32,
    visible: f32,
    overflow: bool,
    offset: f32,
    max: f32,
}
impl Layout {
    fn new(available: f32, count: usize, offset: f32) -> Self {
        let overflow = count as f32 * 128. > available;
        let room = (available - if overflow { 104. } else { 0. }).max(1.);
        let width = (room / count.max(1) as f32).floor().clamp(128., 202.);
        let total = count as f32 * width;
        let max = (total - room).max(0.);
        Self {
            width,
            visible: room.min(total),
            overflow,
            offset: offset.clamp(0., max),
            max,
        }
    }
    fn reveal(self, idx: usize) -> f32 {
        let x = self.width * idx as f32;
        self.offset
            .max(x + self.width - self.visible)
            .min(x)
            .clamp(0., self.max)
    }
    fn range(self, count: usize) -> std::ops::Range<usize> {
        ((self.offset / self.width).floor() as usize).min(count)
            ..(((self.offset + self.visible) / self.width).ceil() as usize).min(count)
    }
}

impl DesktopView {
    pub(super) fn sync_catalog_tabs(&mut self) -> bool {
        // Both versions start at zero. A registry error can set ready
        // without delivering a catalog, so keep the saved session until then.
        if self.repo_tabs.last_catalog == self.workspace.catalog_version {
            return false;
        }
        self.repo_tabs.last_catalog = self.workspace.catalog_version;
        let rail = &mut self.repo_tabs.rail;
        if let Some(saved) = self.repo_tabs.startup.take() {
            *rail = saved;
        }
        let before = rail.ids.len();
        rail.ids.retain(|id| self.workspace.repo(*id).is_some());
        let mut changed = before != rail.ids.len();
        if changed {
            rail.rebuild();
            self.repo_tabs.slide = None;
        }
        self.repo_tabs.views.retain(|id, b| {
            self.workspace
                .repo(*id)
                .is_some_and(|r| r.target == b.target)
        });
        if let Some(id) = self.workspace.selected
            && rail.recency.last() != Some(&id)
        {
            if let Some(expired) = rail.open(id, false) {
                self.repo_tabs.views.remove(&expired);
            }
            changed = true;
        }
        changed
    }
    pub(super) fn retain_active_tab(&mut self) {
        if let Some(id) = self.workspace.selected
            && self.repo_tabs.rail.preview == Some(id)
        {
            self.repo_tabs.rail.preview = None;
            self.save_preferences();
        }
    }
    fn capture_tab(&self, cx: &App) -> ViewState {
        ViewState {
            panel: self.workspace.panel,
            history: self.workspace.history_window(),
            selected: self.workspace.selected_commit.clone(),
            query: self.search.read(cx).text().to_owned(),
            branches: self.branches_ui.search.read(cx).text().to_owned(),
            collapsed: self.branches_ui.collapsed.clone(),
            branch_key: self.branches_ui.selected_key.clone(),
            only_favorites: self.branches_only_favorites,
            log_scroll: self.log_scroll.clone(),
            branch_scroll: self.branches_ui.scroll.clone(),
            stash: self.stash_sub_tab,
            task_active: self.task_workspace_active,
            files: self.workspace.project_tabs(),
            project_filter: self.file_viewer_ui.tree_filter.read(cx).text().to_owned(),
            project_scroll: self.project_scroll.clone(),
            diff_path: self.workspace.selected_file.clone(),
            diff_parent: self.workspace.selected_file_parent.clone(),
            expanded: self.commit_diff_expanded,
        }
    }
    fn restore_tab_ui(&mut self, view: ViewState, reveal: bool, cx: &mut Context<Self>) {
        self.task_workspace_active = view.task_active;
        self.stash_sub_tab = view.stash;
        self.compact_history_details = false;
        self.search
            .update(cx, |s, cx| s.restore_text(view.query, cx));
        self.branches_ui
            .search
            .update(cx, |s, cx| s.restore_text(view.branches, cx));
        if self.branches_ui.collapsed != view.collapsed {
            self.branches_ui.collapsed = view.collapsed;
            self.branches_ui.collapsed_version = self.branches_ui.collapsed_version.wrapping_add(1);
        }
        self.branches_ui.selected_key = view.branch_key;
        self.branches_only_favorites = view.only_favorites;
        self.log_scroll = view.log_scroll;
        self.branches_ui.scroll = view.branch_scroll;
        self.project_scroll = view.project_scroll;
        self.file_viewer_ui
            .tree_filter
            .update(cx, |f, cx| f.restore_text(view.project_filter, cx));
        self.sync_file_search(cx);
        self.workspace.restore_project_tabs(view.files);
        if let Some(path) = self.workspace.active_project_file.clone() {
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                self.workspace
                    .dispatch(Action::ExpandProjectDir(parent.into()));
            }
            self.file_viewer_ui.selected_tree_path = Some(path);
            self.sync_file_viewer(None, cx);
        }
        if reveal
            && let (Some(target), Some(oid)) =
                (self.workspace.active_target(), view.selected.as_ref())
        {
            self.history_details
                .request_log_reveal(target.clone(), oid.clone());
        }
        self.repo_tabs.pending_file = match (
            self.workspace.active_target().cloned(),
            view.selected,
            view.diff_path,
        ) {
            (Some(target), Some(oid), Some(path)) => Some(PendingTabFile {
                target,
                oid,
                path,
                parent: view.diff_parent,
                expanded: view.expanded,
                reveal,
            }),
            _ => None,
        };
        self.restore_tab_file();
        self.sync_history_view(cx);
    }
    pub(super) fn cancel_tab_file(&mut self) {
        self.repo_tabs.pending_file = None;
    }

    pub(super) fn restore_tab_file(&mut self) {
        let Some(file) =
            PendingTabFile::take_ready(&mut self.repo_tabs.pending_file, &self.workspace)
        else {
            return;
        };
        if file.reveal {
            self.history_details
                .request_file_reveal(&self.workspace, file.path);
            return;
        }
        self.workspace.dispatch(match file.parent {
            Some(parent_oid) => Action::SelectParentFile {
                parent_oid,
                path: file.path,
            },
            None => Action::SelectFile(file.path),
        });
        self.commit_diff_expanded = file.expanded && self.workspace.selected_file.is_some();
    }
    pub(super) fn open_repo_panel(
        &mut self,
        id: WorktreeId,
        group: Option<GroupId>,
        panel: Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.workspace.repo(id).map(|r| r.target.clone()) {
            self.guard_tab_switch(
                Switch {
                    target: Some(target),
                    group: Some(group),
                    keep: false,
                    closing: None,
                    locate: None,
                    panel: Some(panel),
                    review: None,
                },
                window,
                cx,
            );
        }
    }
    pub(super) fn prepare_tab_press(
        &mut self,
        id: WorktreeId,
        event: &gpui::MouseDownEvent,
        cx: &App,
    ) {
        let m = event.modifiers;
        if m.platform
            || m.control
            || m.shift
            || m.alt
            || self.workspace.selected == Some(id)
            || self.repo_tabs.location(id).is_some_and(|b| {
                b.view.panel != Panel::Repositories
                    || b.view.history.filter.as_deref() != Some("HEAD")
                    || b.view.history.offset != 0
                    || b.view.history.limit != githalo::history::RECENT_LIMIT
            })
            || self.file_viewer_ui.has_dirty_editors(cx)
        {
            return;
        }
        self.workspace.prepare_tab_history(id);
    }

    pub(super) fn request_tab(
        &mut self,
        id: WorktreeId,
        group: Option<Option<GroupId>>,
        keep: bool,
        locate: Option<SearchLocation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.workspace.repo(id).map(|r| r.target.clone()) else {
            return;
        };
        let request = Switch {
            target: Some(target),
            group,
            keep,
            locate,
            panel: None,
            review: None,
            closing: None,
        };
        self.guard_tab_switch(request, window, cx);
    }
    pub(super) fn request_sidebar_pull(
        &mut self,
        request: SidebarPull,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_sidebar_review(SidebarReview::Current(Box::new(request)), group, window, cx)
    }

    pub(super) fn request_branch_sync(
        &mut self,
        summary: Arc<BranchSummary>,
        kind: RemoteOperation,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_sidebar_review(SidebarReview::Branches(summary, kind), group, window, cx)
    }

    fn request_sidebar_review(
        &mut self,
        request: SidebarReview,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() || !request.valid(&self.workspace) {
            return;
        }
        // The review intent belongs to this switch. Cancelling the dirty-file
        // prompt drops it, so a later selection cannot accidentally consume it.
        self.guard_tab_switch(
            Switch {
                target: Some(request.target().clone()),
                group: Some(group),
                keep: false,
                closing: None,
                locate: None,
                panel: None,
                review: Some(request),
            },
            window,
            cx,
        );
    }

    fn guard_tab_switch(&mut self, request: Switch, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.active_target() != request.target.as_ref()
            && self.file_viewer_ui.has_dirty_editors(cx)
        {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::SwitchRepo(request)),
                window,
                cx,
            );
            return;
        }
        self.apply_tab_switch(request, window, cx);
    }
    pub(super) fn close_repo_tab(
        &mut self,
        id: WorktreeId,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.workspace.repo(id).map(|r| r.target.clone()) else {
            return;
        };
        if !self.repo_tabs.contains(id) {
            return;
        }
        if !confirmed && self.has_repo_draft(&target, cx) {
            self.open_confirmation(Dialog::CloseRepoTab(target), window, cx);
            return;
        }
        if self.workspace.selected != Some(id) {
            self.repo_tabs.remove(id);
            self.save_preferences();
            cx.notify();
            return;
        }
        let next = self
            .repo_tabs
            .rail
            .last_other(id)
            .and_then(|v| self.workspace.repo(v))
            .map(|r| r.target.clone());
        self.guard_tab_switch(
            Switch {
                target: next,
                group: None,
                closing: Some(target),
                keep: false,
                locate: None,
                panel: None,
                review: None,
            },
            window,
            cx,
        );
    }
    pub(super) fn apply_tab_switch(
        &mut self,
        request: Switch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Switch {
            target,
            group,
            keep,
            closing,
            locate,
            panel,
            review,
        } = request;
        if let Some(intent) = &review
            && (target.as_ref() != Some(intent.target()) || !intent.valid(&self.workspace))
        {
            self.notice = Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).to_owned());
            cx.notify();
            return;
        }
        if target
            .iter()
            .chain(closing.iter())
            .any(|t| self.workspace.repo(t.id).is_none_or(|r| r.target != *t))
        {
            self.notice = Some(tr!(CROSS_STALE).into());
            cx.notify();
            return;
        }
        let old = self.workspace.selected;
        self.finish_ref_drag(false, cx);
        self.tooltip_scope.invalidate();
        if closing.as_ref().is_some_and(|t| old != Some(t.id)) {
            return;
        }
        self.cancel_tab_file();
        self.history_details.cancel_file_location();
        let id = target.as_ref().map(|t| t.id);
        // The sidebar describes the registered worktree, even if its tab
        // currently displays a linked checkout with the same owner id.
        let same = id == old
            && (self.workspace.active_linked.is_none() || (locate.is_none() && review.is_none()));
        let returning = locate.is_some();
        if self.workspace.active_linked.is_none()
            && let Some(previous) = old
            && let Some(repo) = self.workspace.repo(previous)
        {
            let bookmark = Bookmark {
                target: repo.target.clone(),
                view: self.capture_tab(cx),
                return_to: self
                    .repo_tabs
                    .views
                    .remove(&previous)
                    .and_then(|b| b.return_to),
            };
            self.repo_tabs.views.insert(previous, bookmark);
        }
        if let Some(t) = closing {
            self.repo_tabs.remove(t.id);
        }
        if let Some(id) = id {
            self.repo_tabs.activate(
                old,
                id,
                keep || self.has_repo_draft(target.as_ref().unwrap(), cx),
            );
        }
        self.repo_tabs.drawer = false;
        self.expect_navigation_paint(cx);
        if group.is_some() || !same {
            self.preferred_group = group;
        }
        if !same || returning {
            let mut state = id
                .and_then(|id| self.repo_tabs.location(id))
                .map(|b| b.view.clone())
                .unwrap_or_default();
            if let (Some(SearchLocation { oid, file }), Some(t)) = (locate, target.as_ref()) {
                let previous = state.clone();
                let slot = self
                    .repo_tabs
                    .views
                    .entry(t.id)
                    .or_insert_with(|| Bookmark {
                        target: t.clone(),
                        view: previous.clone(),
                        return_to: None,
                    });
                slot.return_to.get_or_insert(previous);
                state = ViewState {
                    history: state.history,
                    branch_key: state.branch_key,
                    selected: Some(oid),
                    diff_path: file,
                    ..Default::default()
                };
            }
            self.reset_tab_transients(!same, window, cx);
            if returning && let (Some(t), Some(oid)) = (target.as_ref(), state.selected.clone()) {
                self.workspace
                    .activate_search_result(t, state.history.clone(), oid);
            } else {
                self.workspace.activate_bookmark(
                    target.as_ref(),
                    state.panel,
                    state.history.clone(),
                    state.selected.clone(),
                );
            }
            self.stash_sub_tab = state.stash;
            self.task_workspace_active = state.task_active;
            self.sync_after_dispatch(cx);
            self.restore_tab_ui(state, returning, cx);
        } else if let Some(id) = id
            && self.workspace.active_linked.is_none()
        {
            self.workspace.recheck_unavailable(id);
        }
        if let Some(panel) = panel {
            self.show_repo_view(panel, cx);
        }
        if let Some(id) = id {
            self.remember_repo_switch(old, id);
        } else {
            self.save_preferences();
        }
        self.focus.focus(window, cx);
        self.refresh_app_menus(cx);
        if let Some(intent) = review
            && self.overlay.is_none()
            && self.daily_can_write()
            && self.active_worktree() == Some(intent.target())
        {
            match intent {
                SidebarReview::Current(pull) => self.open_git_review(
                    operations::ReviewDialog::Pull {
                        strategy: self.default_pull_strategy,
                        branch_ref: None,
                    },
                    pull.target().clone(),
                    DailyAction::PrepareSidebarPull(pull),
                    window,
                    cx,
                ),
                SidebarReview::Branches(summary, kind) => {
                    self.open_branch_sync(summary, kind, window, cx)
                }
            }
        }
        cx.notify();
    }
    fn reset_tab_transients(&mut self, clear: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.main_tabs.reveal();
        self.set_hovered_hint(None, cx);
        self.commit_diff_expanded = false;
        self.discard_comparison(cx);
        self.end_commit_reader();
        self.fullscreen_diff = None;
        self.fullscreen_restore_full_context = None;
        self.fullscreen_pending_line = None;
        self.pending_open_new_branch = false;
        self.pending_open_stash_save = false;
        self.custom_tabs.active_id = None;
        if clear {
            self.custom_tabs.clear();
            self.file_viewer_ui
                .tree_filter
                .update(cx, |s, cx| s.clear(window, cx));
            self.file_viewer_ui
                .find_input
                .update(cx, |s, cx| s.clear(window, cx));
        } else {
            self.workspace.dispatch(Action::ActivateProjectFile(None));
        }
    }
    pub(super) fn can_restore_location(&self) -> bool {
        self.workspace.active_target().is_some_and(|t| {
            self.repo_tabs
                .location(t.id)
                .is_some_and(|b| b.target == *t && b.return_to.is_some())
        })
    }
    pub(super) fn restore_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_restore_location() {
            return;
        }
        let Some(state) = self
            .workspace
            .selected
            .and_then(|id| self.repo_tabs.views.get_mut(&id))
            .and_then(|b| b.return_to.take())
        else {
            return;
        };
        self.workspace
            .restore_history_window(state.history.clone(), state.selected.clone());
        self.stash_sub_tab = state.stash;
        self.dispatch(Action::ShowPanel(state.panel), cx);
        self.restore_tab_ui(state, false, cx);
        // The focused return button disappears with the location banner.
        self.focus.focus(window, cx);
        cx.notify();
    }
}

// The tab strip has no per-tab timers. Width and scroll live in logical pixels,
// so scale changes don't change the meaning of a tab index.
impl RepoTabs {
    pub fn geometry_changed(&mut self) {
        self.slide = None;
        self.reveal = true;
    }
}
impl DesktopView {
    pub(super) fn repo_tab_strip(&mut self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let collapsed = !self.sidebar_visible || self.repo_tabs.narrow;
        let room = f32::from(width) / scale - if collapsed { 92. } else { 56. };
        let animate = self.tab_motion_allowed();
        let tabs = &mut self.repo_tabs;
        let mut layout = Layout::new(room, tabs.rail.ids.len(), tabs.scroll);
        let selected = self
            .workspace
            .selected
            .and_then(|id| tabs.rail.positions.get(&id).copied());
        if tabs.room != room {
            tabs.geometry_changed();
            tabs.room = room;
        }
        if tabs.reveal
            && let Some(index) = selected
        {
            let previous = layout.offset;
            layout.offset = layout.reveal(index);
            if (previous - layout.offset).abs() >= layout.visible {
                tabs.slide = None
            }
            tabs.reveal = false;
        }
        tabs.scroll = layout.offset;
        let motion = tabs.slide.filter(|s| {
            animate
                && s.sample(Instant::now()).3
                && !tabs.reduce_motion
                && !tabs.system_reduce_motion
                && !cx.reduce_motion()
        });
        let focus = tabs.focus.clone();
        let t = theme();
        let mut track = div()
            .id("repository-tabs")
            .role(Role::TabList)
            .aria_label(tr!(NAV_TABS))
            .track_focus(&focus)
            .w(px(layout.visible * scale))
            .h_full()
            .relative()
            .overflow_hidden()
            .flex_shrink_0()
            .on_scroll_wheel(cx.listener(move |view, event: &ScrollWheelEvent, _, cx| {
                if layout.overflow {
                    let delta = event.delta.pixel_delta(px(30.));
                    let d = if delta.x.abs() > delta.y.abs() {
                        delta.x
                    } else {
                        delta.y
                    };
                    view.repo_tabs.scroll =
                        (view.repo_tabs.scroll - f32::from(d) / scale).clamp(0., layout.max);
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let Some(id) = view.workspace.selected else {
                    return;
                };
                let rail = &view.repo_tabs.rail;
                let Some(&pos) = rail.positions.get(&id) else {
                    return;
                };
                let idx = match event.keystroke.key.as_str() {
                    "left" => pos.checked_sub(1).unwrap_or(rail.ids.len() - 1),
                    "right" => (pos + 1) % rail.ids.len(),
                    "home" => 0,
                    "end" => rail.ids.len() - 1,
                    _ => return,
                };
                let id = rail.ids[idx];
                view.select_repo(id, None, window, cx);
                if view.overlay.is_none() {
                    view.repo_tabs.focus.focus(window, cx);
                }
                cx.stop_propagation();
            }));
        for idx in layout.range(self.repo_tabs.ids().len()) {
            let id = self.repo_tabs.ids()[idx];
            let Some(repo) = self.workspace.repo(id) else {
                continue;
            };
            let active = Some(idx) == selected;
            let temp = self.repo_tabs.rail.preview == Some(id);
            let draft = self.has_repo_draft(&repo.target, cx);
            let name = repo.name.clone();
            let tip = format!(
                "{}\n{} · {}{}{}",
                repo.target.root.display(),
                name,
                repo.branch,
                if temp {
                    format!("\n{}", tr!(NAV_PREVIEW_TIP))
                } else {
                    String::new()
                },
                if draft {
                    format!("\n{}", tr!(NAV_DRAFT))
                } else {
                    String::new()
                }
            );
            let color = if active { t.text } else { t.muted };
            let bg = linear_gradient(
                180.,
                linear_color_stop(rgb(t.panel), 0.),
                linear_color_stop(rgb(t.brand_bg), 1.),
            );
            track = track.child(
                div()
                    .absolute()
                    .left(px((idx as f32 * layout.width - layout.offset) * scale))
                    .bottom_0()
                    .w(px(layout.width * scale))
                    .h(rems(2.19))
                    .flex()
                    .items_center()
                    .rounded_t(px(6.))
                    .id(("repo-tab", id.get() as usize))
                    .drag_over::<gpui::ExternalPaths>(|style, paths, _, _| {
                        if paths
                            .paths()
                            .first()
                            .is_some_and(|p| githalo::history_ops::patch::supported(p))
                        {
                            style.bg(rgb(theme().brand_bg))
                        } else {
                            style
                        }
                    })
                    .on_drop::<gpui::ExternalPaths>(cx.listener(move |v, paths, window, cx| {
                        let target = if v.workspace.selected == Some(id) {
                            v.active_worktree().cloned()
                        } else {
                            v.workspace.repo(id).map(|row| row.target.clone())
                        };
                        if let Some(target) = target {
                            v.route_patch_drop(paths, Some(target), window, cx);
                        }
                    }))
                    .role(Role::Tab)
                    .aria_label(name.clone())
                    .aria_selected(active)
                    .tab_index(0)
                    .pl(px(if layout.width < 175. { 6. } else { 11. }))
                    .pr(px(4.))
                    .gap(px(5.))
                    .text_color(rgb(color))
                    .when(active, |b| b.bg(bg).font_weight(FontWeight::SEMIBOLD))
                    .tooltip(tooltip(tip))
                    .map(|b| Control::tab(b, active))
                    .when(layout.width >= 175., |row| {
                        row.child(icon(Icon::RepoBook, if active { t.brand } else { t.muted }))
                    })
                    .child(elide(name).flex_1().when(temp, |l| l.italic()))
                    .when(draft, |row| {
                        row.child(
                            div()
                                .size(px(6.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(t.link)),
                        )
                    })
                    .child(
                        icon_button(
                            ("close-repo-tab", id.get() as usize),
                            Icon::Close,
                            tr!(NAV_CLOSE),
                        )
                        .size(rems(1.25))
                        .block_mouse_except_scroll()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.close_repo_tab(id, false, window, cx)
                            },
                        )),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event, _, cx| {
                            view.prepare_tab_press(id, event, cx)
                        }),
                    )
                    .on_click(
                        cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                            view.request_tab(id, None, event.click_count() >= 2, None, window, cx);
                            if view.overlay.is_none() {
                                view.repo_tabs.focus.focus(window, cx);
                            }
                        }),
                    )
                    .on_aux_click(cx.listener(
                        move |view, event: &gpui::ClickEvent, window, cx| {
                            if event.is_middle_click() {
                                view.close_repo_tab(id, false, window, cx)
                            } else if event.is_right_click() {
                                view.open_menu(MenuKind::RepoTab(id), event.position(), window, cx)
                            }
                        },
                    )),
            );
        }
        if let Some(index) = selected {
            track = track.child(
                canvas(
                    |_, _, _| (),
                    move |b, _, window, _| {
                        let (at, stretch, opacity, running) = motion
                            .map(|m| m.sample(Instant::now()))
                            .unwrap_or((index as f32, 1., 1., false));
                        let mid = (at + 0.5) * layout.width - layout.offset;
                        let half = layout.width * 0.5 * stretch;
                        // Two mirrored gradients keep the ends transparent without raster assets.
                        for (h, a) in [(7., 0.075), (4., 0.1), (2., 1.)] {
                            let bright = rgba((t.brand << 8) | ((255. * opacity * a) as u32));
                            let clear = rgba(t.brand << 8);
                            for (start, angle) in [(mid - half, 90.), (mid, 270.)] {
                                let bounds = Bounds::new(
                                    point(b.left() + px(start * scale), b.bottom() - px(h * scale)),
                                    size(px(half * scale), px(h * scale)),
                                );
                                window.paint_quad(fill(
                                    bounds,
                                    linear_gradient(
                                        angle,
                                        linear_color_stop(clear, 0.),
                                        linear_color_stop(bright, 0.88),
                                    ),
                                ));
                            }
                        }
                        if running {
                            window.request_animation_frame()
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }
        let arrow = |right: bool, cx: &mut Context<Self>| {
            icon_button(
                if right { "repo-next" } else { "repo-prev" },
                if right {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronLeft
                },
                if right {
                    tr!(NAV_NEXT)
                } else {
                    tr!(NAV_PREVIOUS)
                },
            )
            .size(rems(1.45))
            .on_click(cx.listener(move |view, _, _, cx| {
                let shift = (layout.visible - layout.width).max(layout.width);
                view.repo_tabs.scroll =
                    (layout.offset + if right { shift } else { -shift }).clamp(0., layout.max);
                cx.notify()
            }))
        };
        div()
            .flex()
            .items_center()
            .h(rems(2.44))
            .flex_shrink_0()
            .overflow_hidden()
            .px(px(5.))
            .bg(rgb(t.chrome))
            .border_b_1()
            .border_color(rgb(t.border))
            .when(collapsed, |b| {
                b.child(
                    icon_button("repo-show-board", Icon::PanelLeft, tr!(NAV_SIDE))
                        .on_click(cx.listener(|v, _, _, cx| v.toggle_library(cx))),
                )
            })
            .when(layout.overflow, |b| b.child(arrow(false, cx)))
            .child(track)
            .when(layout.overflow, |b| b.child(arrow(true, cx)))
            .child(
                icon_button("repo-new-tab", Icon::Add, tr!(NAV_OPEN))
                    .ml(px(6.))
                    .bg(rgb(t.card))
                    .rounded_full()
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.open_toolbar_picker(PickerKind::Repositories, w, cx)
                    })),
            )
            .when(layout.overflow, |bar| {
                bar.child(
                    div()
                        .id("repo-visible-tabs")
                        .flex()
                        .items_center()
                        .ml(px(5.))
                        .gap(px(2.))
                        .text_color(rgb(t.muted))
                        .text_size(rems(0.72))
                        .child(self.repo_tabs.ids().len().to_string())
                        .child(icon(Icon::ChevronDown, t.muted))
                        .tooltip(tooltip(tr!(NAV_TABS).into()))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.open_toolbar_picker(PickerKind::OpenTabs, w, cx)
                        })),
                )
            })
    }

    pub(super) fn repo_tab_menu(&self, id: WorktreeId, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if self.repo_tabs.rail.preview == Some(id) {
            items.push(overlay::menu_item(
                "keep-repo",
                tr!(NAV_KEEP),
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    if v.repo_tabs.rail.preview == Some(id) {
                        v.repo_tabs.rail.preview = None;
                        v.save_preferences();
                        cx.notify()
                    }
                },
            ));
        }
        if let Some(repo) = self.workspace.repo(id) {
            let target = if self.workspace.selected == Some(id)
                && let Some(active) = self.workspace.active_target()
            {
                super::terminal::Target::Active(active.clone(), PathBuf::new())
            } else {
                super::terminal::Target::Registered(repo.target.clone())
            };
            items.push(super::terminal::menu_item(target, cx));
            items.push(overlay::menu_rule());
        }
        items.push(overlay::menu_item(
            "close-repo",
            tr!(NAV_CLOSE),
            None,
            cx,
            move |v, _, w, cx| {
                v.close_overlay(w, cx);
                v.close_repo_tab(id, false, w, cx);
            },
        ));
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: i64) -> WorktreeId {
        WorktreeId::new(n).unwrap()
    }

    #[test]
    fn returning_from_search_restores_the_file_once_the_original_commit_is_ready() {
        let dir = tempfile::tempdir().unwrap();
        let (mut workspace, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        let target = WorktreeTarget {
            id: id(1),
            root: dir.path().to_owned(),
            path_revision: 1,
        };
        workspace.selected = Some(target.id);
        workspace
            .repos
            .push(githalo::workspace::RepoRow::test_stub(target.clone()));
        let bookmark = || {
            Some(PendingTabFile {
                target: target.clone(),
                oid: "original".into(),
                path: "image.png".into(),
                parent: Some("parent".into()),
                expanded: true,
                reveal: false,
            })
        };
        let mut pending = bookmark();
        workspace.selected_commit = Some("located".into());
        workspace.history_loading = true;
        assert!(PendingTabFile::take_ready(&mut pending, &workspace).is_none());
        workspace.selected_commit = Some("original".into());
        workspace.history_loading = false;
        workspace.changes_loading = true;
        assert!(PendingTabFile::take_ready(&mut pending, &workspace).is_none());
        workspace.changes_loading = false;
        let file = PendingTabFile::take_ready(&mut pending, &workspace).unwrap();
        assert_eq!(file.path, PathBuf::from("image.png"));
        assert_eq!(file.parent.as_deref(), Some("parent"));
        assert!(file.expanded && pending.is_none());

        // Warm tab switches need not wait for the background history refresh.
        workspace.history_loading = true;
        assert!(PendingTabFile::take_ready(&mut bookmark(), &workspace).is_some());
        // Never replay an old bookmark after a path change or a different selection.
        let mut stale = bookmark();
        workspace.repos[0].target.path_revision += 1;
        assert!(PendingTabFile::take_ready(&mut stale, &workspace).is_none());
        assert!(stale.is_none());
        workspace.repos[0].target = target.clone();
        workspace.history_loading = false;
        workspace.selected_commit = Some("other".into());
        let mut superseded = bookmark();
        assert!(PendingTabFile::take_ready(&mut superseded, &workspace).is_none());
        assert!(superseded.is_none());
    }

    #[test]
    fn restored_preview_keeps_its_slot_and_active_tab_beats_recent_visits() {
        let prefs = AppPreferences {
            open_tabs: vec![3, 2, 1],
            recent_repos: vec![4, 1, 3],
            active_tab: Some(2),
            preview_tab: Some(2),
            ..Default::default()
        };
        let mut rail = Rail::from_preferences(&prefs);
        assert_eq!(rail.ids, [id(3), id(2), id(1)]);
        assert_eq!(rail.startup_order()[0], id(2));
        assert_eq!(rail.last_other(id(2)), Some(id(1)));
        assert_eq!(rail.open(id(4), false), Some(id(2)));
        assert_eq!(rail.ids, [id(3), id(4), id(1)]);
        assert_eq!(rail.preview, Some(id(4)));
    }

    #[test]
    fn legacy_profiles_only_reopen_retained_tabs() {
        let mut prefs = AppPreferences {
            open_tabs: vec![1, 2],
            recent_repos: vec![3, 2, 1],
            ..Default::default()
        };
        let rail = Rail::from_preferences(&prefs);
        assert_eq!(rail.preview, None);
        assert_eq!(rail.startup_order()[0], id(2));
        assert!(!rail.startup_order().contains(&id(3)));
        prefs.open_tabs.clear();
        assert!(Rail::from_preferences(&prefs).startup_order().is_empty());
    }

    #[test]
    fn preview_is_unique_and_permanent_tabs_never_demote() {
        let mut r = Rail::default();
        r.open(id(1), true);
        r.open(id(2), false);
        assert_eq!(r.open(id(3), false), Some(id(2)));
        r.open(id(1), false);
        assert_eq!(r.preview, Some(id(3)));
        r.open(id(3), true);
        r.open(id(4), false);
        r.open(id(1), false);
        assert_eq!(r.last_other(id(1)), Some(id(4)));
        r.remove(id(4));
        assert_eq!(r.preview, None);
        assert_eq!(r.ids, vec![id(1), id(3)]);
    }
    #[test]
    fn rail_clamps_and_reveals_without_rendering_hidden_rows() {
        assert_eq!(Layout::new(1050., 8, 0.).width, 131.);
        for n in [1, 3, 8, 24, 100, 10_000] {
            let mut layout = Layout::new(711., n, 0.);
            layout.offset = layout.reveal(n - 1);
            assert!(layout.range(n).contains(&(n - 1)));
            assert!(layout.range(n).len() <= 7);
            assert_eq!(layout.reveal(0), 0.);
        }
    }
    #[test]
    fn motion_has_finite_endpoint() {
        let start = Instant::now();
        let slide = Slide {
            start,
            from: 1.,
            to: 2.,
            fade: false,
        };
        let mid = slide.sample(start + Duration::from_millis(60));
        assert!(mid.0 > 1. && mid.0 < 2. && mid.1 > 1. && mid.3);
        assert_eq!(slide.sample(start + Duration::from_millis(190)).0, 2.);
        assert!(!slide.sample(start + Duration::from_millis(190)).3);
    }
}
