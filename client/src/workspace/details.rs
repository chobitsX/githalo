use super::browse_cache::{DetailKey, Details, HistoryPress, Location, Page};
use super::runtime::ReadKey;
use super::*;
use crate::project_files::{EditorFile, FileVersion, ProjectFileSave};
use crate::tr;
use crate::tr_format;
use crate::{history, project_files};

/// An immutable commit patch miss. A new selection invalidates this ticket
/// even when that selection is satisfied entirely from the in-memory cache.
#[must_use]
pub struct HistoryPatchRead {
    tag: u64,
    target: WorktreeTarget,
    file: ChangedFile,
    oids: Vec<String>,
    known_parent: Option<String>,
    options: history::DiffQueryOptions,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum OpenMode {
    Preview,
    Edit,
    Activate,
    Reload,
}

// The directory can be replaced between a sidebar refresh and a queued file
// operation. Compare the last verified checkout as well as the file contents.
// During a cold open, at least require an exact Git root (never its parent).
fn verify_file_target(
    target: &WorktreeTarget,
    changes: Option<&crate::staging::ChangesSnapshot>,
) -> Result<(), String> {
    match changes.filter(|s| &s.worktree == target) {
        Some(snapshot) => snapshot.verify_checkout(),
        None => git::verify_root(&target.root),
    }
}

impl OpenProjectFile {
    fn placeholder(path: PathBuf, preview: bool) -> Self {
        Self {
            path,
            preview,
            #[cfg(feature = "desktop")]
            prepared: None,
            loading: false,
            content: None,
            error: None,
            revision: 0,
            version: None,
            from_save: false,
            gutter_diff: Arc::default(),
            inline_blame: None,
            inline_blame_loading: false,
        }
    }
}

pub(super) struct TreeBatch {
    version: u64,
    dirs: BTreeMap<PathBuf, Vec<ProjectEntry>>,
    failed: Vec<(PathBuf, String)>,
    rows: Vec<ProjectEntry>,
}

fn flatten_tree(
    dirs: &BTreeMap<PathBuf, Vec<ProjectEntry>>,
    expanded: &BTreeSet<PathBuf>,
) -> Vec<ProjectEntry> {
    let Some(roots) = dirs.get(Path::new("")) else {
        return Vec::new();
    };
    let mut stack: Vec<_> = roots.iter().rev().collect();
    let mut rows = Vec::new();
    // Depth-first traversal keeps a nested worktree contiguous. Propagate
    // its boundary without walking the parents of every visible path.
    let mut nested_depth = None;
    while let Some(entry) = stack.pop() {
        let mut row = entry.clone();
        if nested_depth.is_some_and(|depth| row.depth < depth) {
            nested_depth = None;
        }
        if row.nested_worktree {
            nested_depth.get_or_insert(row.depth);
        }
        row.nested_worktree = nested_depth.is_some();
        row.expanded = row.is_dir && expanded.contains(&row.path);
        if row.expanded
            && let Some(children) = dirs.get(&row.path)
        {
            stack.extend(children.iter().rev());
        }
        rows.push(row);
    }
    rows
}

impl Workspace {
    pub(super) fn select(&mut self, id: Option<WorktreeId>, force: bool) {
        if id.is_some_and(|key| self.repo(key).is_none()) || (!force && self.selected == id) {
            return;
        }
        self.browse.explicit_empty = false;
        if self.selected != id {
            self.hidden_folders.clear();
        }
        self.selected = id;
        self.active_linked = None;
        self.reload_active_context(true);
        self.maybe_auto_fetch_selected();
    }

    /// 无感切入或退出关联工作树（`Some(path)` 切入，`None` 返回当前所属已注册仓库）。
    pub(super) fn select_linked_worktree(&mut self, path: Option<PathBuf>) {
        let Some(owner) = self.selected.and_then(|id| self.repo(id)).cloned() else {
            return;
        };
        match path {
            None => {
                if self.active_linked.take().is_some() {
                    self.reload_active_context(false);
                }
            }
            Some(raw_path) => {
                // Paths from list_worktrees / add_worktree are canonicalized by the worker.
                let canonical = raw_path;
                if canonical == owner.target.root {
                    if self.active_linked.take().is_some() {
                        self.reload_active_context(false);
                    }
                    return;
                }
                if self
                    .active_linked
                    .as_ref()
                    .is_some_and(|w| w.owner_id == owner.target.id && w.target.root == canonical)
                {
                    return;
                }
                let cached = self
                    .repo_ops
                    .worktrees
                    .as_ref()
                    .filter(|(t, _)| t.id == owner.target.id)
                    .and_then(|(_, list)| list.iter().find(|w| w.path == canonical));
                let branch = cached
                    .map(|w| {
                        if let Some(b) = w.branch.as_deref().filter(|b| !b.is_empty()) {
                            b.to_owned()
                        } else if w.detached {
                            w.head_oid
                                .as_deref()
                                .map(|oid| oid.chars().take(8).collect::<String>())
                                .unwrap_or_else(|| "detached".to_owned())
                        } else {
                            "—".to_owned()
                        }
                    })
                    .unwrap_or_else(|| "—".to_owned());
                let name = canonical
                    .file_name()
                    .unwrap_or(canonical.as_os_str())
                    .to_string_lossy()
                    .into_owned();
                // 使用高位标记区分派生关联工作树与 SQLite 自增 path_revision，防止本地缓存和提交校验冲突。
                let revision = self.next_id() | (1u64 << 63);
                self.active_linked = Some(ActiveLinkedWorktree {
                    owner_id: owner.target.id,
                    target: WorktreeTarget {
                        id: owner.target.id,
                        root: canonical,
                        path_revision: revision,
                    },
                    name,
                    branch,
                    upstream: None,
                    upstream_is_local: false,
                    counts: None,
                    issue: None,
                    loading: true,
                    snapshot: None,
                });
                self.reload_active_context(false);
                self.load_active_linked_status();
            }
        }
    }

    /// Jump into the target tab's history, keeping newer commits above the hit.
    pub fn activate_search_result(
        &mut self,
        target: &WorktreeTarget,
        history: HistoryWindow,
        oid: String,
    ) -> bool {
        let Some(row) = self.repo(target.id) else {
            return false;
        };
        if row.target != *target || !crate::git::is_oid(oid.as_bytes()) {
            return false;
        }
        // A search hit can outlive a failed sidebar read. Refresh just this
        // worktree on navigation, leaving the search and preview read-only.
        if matches!(
            row.comparison_issue(),
            Some(ComparisonIssue::Unavailable | ComparisonIssue::ReadFailed)
        ) {
            self.start_status(target.id);
        }
        if self.active_target() == Some(target) {
            self.dispatch(Action::ShowPanel(Panel::Repositories));
            if self.branch_filter == history.filter
                && !self.history_loading
                && self.commit_position(&oid).is_some()
            {
                self.locate_commit(&oid);
                return true;
            }
            self.browse.wanted = None;
            self.browse.walk_return = None;
            self.browse.restored_tip = None;
            self.browse.locating = Some(Location::Search(oid));
            self.load_history();
        } else {
            self.activate_tab_inner(Some(target), Panel::Repositories, history, Some(oid), true);
        }
        true
    }

    /// Enter a registered target in one transition. Do not queue an intermediate
    /// HEAD read, or let a cached page choose an operation target.
    pub fn activate_tab(
        &mut self,
        target: Option<&WorktreeTarget>,
        panel: Panel,
        filter: Option<String>,
        selected: Option<String>,
        limit: usize,
    ) -> bool {
        self.activate_bookmark(
            target,
            panel,
            HistoryWindow {
                filter,
                limit,
                offset: 0,
            },
            selected,
        )
    }

    pub fn history_window(&self) -> HistoryWindow {
        HistoryWindow {
            filter: self.branch_filter.clone(),
            offset: self.browse.offset,
            limit: self.history_limit,
        }
    }

    /// Start only the visible log, not the rest of the tab's background reads.
    /// A drag, a cancelled click or a different tab must not change selection.
    pub fn prepare_tab_history(&mut self, id: WorktreeId) {
        if let Some(old) = self.browse.press.take() {
            old.latest.store(0, Ordering::Relaxed);
        }
        if self.selected == Some(id)
            || self.writing(id)
            || self.repo(id).is_some_and(RepoRow::unavailable)
        {
            return;
        }
        let Some(target) = self.repo(id).map(|r| r.target.clone()) else {
            return;
        };
        let first_parent = self.first_parent;
        if self.browse.has_head_page(&target, first_parent) {
            return;
        }
        let request = self.next_id();
        let latest = Arc::new(AtomicU64::new(request));
        self.browse.press = Some(HistoryPress {
            target: target.clone(),
            first_parent,
            started: Instant::now(),
            request,
            latest: latest.clone(),
            ready: None,
        });
        self.runtime.detail.read_latest(
            if self.browse.alternate_press {
                ReadKey::AlternatePress
            } else {
                ReadKey::Press
            },
            latest,
            request,
            move |error| Event::History(request, Err(error)),
            move || {
                Event::History(
                    request,
                    HistoryWindow::default().read(&target.root, first_parent),
                )
            },
        );
    }

    fn can_claim_history(&self, read: &HistoryPress) -> bool {
        self.commits.is_empty()
            && self.panel == Panel::Repositories
            && self.active_target() == Some(&read.target)
            && self.first_parent == read.first_parent
            && self.branch_filter.as_deref() == Some("HEAD")
            && self.browse.offset == 0
            && self.history_limit == history::RECENT_LIMIT
            && self.browse.locating.is_none()
            && !self.writing(read.target.id)
            && read.started.elapsed() < Duration::from_millis(350)
    }

    pub(super) fn cancel_recovery_history(&mut self) {
        if let Some(old) = self.browse.recovery.take() {
            old.latest.store(0, Ordering::Relaxed);
        }
    }

    /// Overlap the first page with root verification. The old checkout's
    /// history is never used, even when the replacement has the same path.
    pub(super) fn prepare_recovery_history(&mut self, target: &WorktreeTarget) {
        self.cancel_recovery_history();
        if !self.active_repo_unavailable()
            || self.panel != Panel::Repositories
            || self.branch_filter.as_deref() != Some("HEAD")
            || self.history_limit != history::RECENT_LIMIT
            || self.writing(target.id)
            || (cfg!(windows) && crate::wsl::is_wsl_path(&target.root))
        {
            return;
        }
        let request = self.next_id();
        let latest = Arc::new(AtomicU64::new(request));
        let first_parent = self.first_parent;
        self.browse.recovery = Some(HistoryPress {
            target: target.clone(),
            first_parent,
            started: Instant::now(),
            request,
            latest: latest.clone(),
            ready: None,
        });
        let root = target.root.clone();
        self.runtime.detail.read_latest(
            ReadKey::RecoveryHistory,
            latest,
            request,
            move |error| Event::RecoveryHistory(request, Err(error)),
            move || {
                // Don't launch Git for missing roots or half-created clones.
                // All history commands use the explicit .git in this root.
                let page = history::preview_head(&root, first_parent).map(|commits| {
                    let mut page = Page::new(commits);
                    page.window = Some(HistoryWindow::default());
                    page
                });
                Event::RecoveryHistory(request, Ok(page))
            },
        );
    }

    pub(super) fn finish_recovery_history(
        &mut self,
        tag: u64,
        result: Result<Option<Page>, String>,
    ) {
        if let Some(pending) = self.browse.recovery.as_mut().filter(|p| p.request == tag) {
            // The page won the race. Only the successful status update may
            // claim it. A failed speculative read falls back to a normal read.
            if let Ok(Some(page)) = result {
                pending.ready = Some(page);
            } else {
                self.browse.recovery = None;
            }
        } else if tag == self.history_request && !self.active_repo_unavailable() {
            match result {
                Err(error) => self.apply_history(Err(error)),
                Ok(Some(page))
                    if page.commits.first().is_some_and(|tip| {
                        self.selected
                            .and_then(|id| self.repo(id))
                            .is_some_and(|row| row.matches_recovery_tip(tip))
                    }) =>
                {
                    self.apply_history(Ok(page))
                }
                Ok(_) => self.load_history(),
            }
        }
    }

    fn start_tab_history(&mut self) {
        self.restore_history();
        if let Some(read) = self.browse.recovery.take() {
            if self.can_claim_history(&read)
                && self
                    .repo(read.target.id)
                    .and_then(RepoRow::verified_head)
                    .is_some()
            {
                self.history_request = read.request;
                self.latest_history_request = read.latest;
                self.history_loading = true;
                self.history_failed = false;
                if read.ready.is_some() {
                    self.finish_recovery_history(read.request, Ok(read.ready));
                }
                return;
            }
            read.latest.store(0, Ordering::Relaxed);
        }
        if let Some(press) = self.browse.press.take() {
            if self.can_claim_history(&press) {
                // Adopt the same worker and its cancellation token even if
                // mouse-up came before the result. No second log is queued.
                // A later mouse-down must not displace this now-visible read.
                self.browse.alternate_press = !self.browse.alternate_press;
                self.history_request = press.request;
                self.latest_history_request = press.latest;
                self.history_loading = true;
                if let Some(page) = press.ready {
                    self.apply_history(Ok(page));
                }
                return;
            }
            press.latest.store(0, Ordering::Relaxed);
        }
        self.load_history();
    }

    pub fn activate_bookmark(
        &mut self,
        target: Option<&WorktreeTarget>,
        panel: Panel,
        history: HistoryWindow,
        selected: Option<String>,
    ) -> bool {
        self.activate_tab_inner(target, panel, history, selected, false)
    }

    fn activate_tab_inner(
        &mut self,
        target: Option<&WorktreeTarget>,
        panel: Panel,
        history: HistoryWindow,
        selected: Option<String>,
        locate: bool,
    ) -> bool {
        if let Some(t) = target
            && self.repo(t.id).map(|r| &r.target) != Some(t)
        {
            return false;
        }
        let id = target.map(|t| t.id);
        self.browse.explicit_empty = id.is_none();
        if self.selected != id {
            self.hidden_folders.clear();
        }
        self.selected = id;
        self.active_linked = None;
        self.panel = panel;
        self.reload_tab_context(true, history, selected, locate);
        if id.is_some() {
            self.maybe_auto_fetch_selected();
        }
        true
    }

    /// Locate a revision without checking out a branch or touching the index.
    pub fn navigate_history(
        &mut self,
        filter: Option<String>,
        selected: Option<String>,
        limit: usize,
    ) {
        self.restore_history_window(
            HistoryWindow {
                filter,
                limit,
                offset: 0,
            },
            selected,
        );
    }

    pub fn restore_history_window(&mut self, history: HistoryWindow, selected: Option<String>) {
        if self.selected.is_none() {
            return;
        }
        self.dispatch(Action::ShowPanel(Panel::Repositories));
        self.browse.offset = history.offset;
        self.browse.wanted = selected;
        self.browse.restored_tip = None;
        self.browse.walk_return = None;
        self.branch_filter = history.filter;
        self.history_limit = history.limit.max(history::RECENT_LIMIT);
        self.load_history();
    }

    pub(super) fn reload_active_context(&mut self, reset_worktrees: bool) {
        self.reload_tab_context(reset_worktrees, HistoryWindow::default(), None, false);
    }

    fn reload_tab_context(
        &mut self,
        reset_worktrees: bool,
        history: HistoryWindow,
        selected: Option<String>,
        locate: bool,
    ) {
        self.expanded_dirs.clear();
        self.open_project_files.clear();
        self.last_pinned_file = None;
        self.suspended_project_file = None;
        self.active_project_file = None;
        self.branch_filter = history.filter;
        self.browse.wanted = selected;
        self.browse.offset = history.offset;
        self.browse.locating = if locate {
            self.browse.wanted.clone().map(Location::Search)
        } else {
            None
        };
        self.history_limit = history.limit.max(history::RECENT_LIMIT);
        self.reset_checkout_reads(reset_worktrees);
        self.pump_row_reads();
        if let Some(id) = self.selected {
            if self.active_repo_unavailable() {
                self.history_failed = true;
                self.recheck_unavailable(id);
            } else {
                self.start_checkout_reads(reset_worktrees);
            }
        }
    }

    /// Losing a directory invalidates reads and operation previews just like a
    /// tab switch, but the tab, editor buffers and navigation still belong here.
    pub(super) fn suspend_checkout(&mut self) {
        self.browse.wanted = self.selected_commit.clone().or(self.browse.wanted.take());
        self.browse.offset = 0;
        self.reset_checkout_reads(true);
        self.history_failed = true;
        self.browse.indicators.current = Default::default();
        for file in &mut self.open_project_files {
            file.loading = false;
            file.inline_blame_loading = false;
        }
    }

    pub(super) fn resume_checkout(&mut self) {
        self.start_checkout_reads(true);
        self.reload_open_project_files_silently();
        if self.panel == Panel::ProjectFiles {
            self.resume_project_file();
        }
        if let Some(path) = self.active_project_file.clone()
            && !self.project_file_requests.contains_key(&path)
        {
            self.open_project_file(path, OpenMode::Activate);
        }
    }

    fn reset_checkout_reads(&mut self, reset_worktrees: bool) {
        self.cancel_recovery_history();
        self.history_request = self.next_id();
        self.latest_history_request
            .store(self.history_request, Ordering::Relaxed);
        self.changes_request = self.next_id();
        self.latest_changes_request
            .store(self.changes_request, Ordering::Relaxed);
        self.commit_refs_request = self.next_id();
        self.latest_commit_refs_request
            .store(self.commit_refs_request, Ordering::Relaxed);
        let cancel_bg = self.next_id();
        self.latest_branches_request
            .store(cancel_bg, Ordering::Relaxed);
        self.latest_working_changes_request
            .store(cancel_bg, Ordering::Relaxed);
        self.latest_stashes_request
            .store(cancel_bg, Ordering::Relaxed);
        self.latest_shelves_request
            .store(cancel_bg, Ordering::Relaxed);
        self.latest_cherry_pick_state_request
            .store(cancel_bg, Ordering::Relaxed);
        self.latest_repo_op_states_request
            .store(cancel_bg, Ordering::Relaxed);
        self.latest_active_linked_status_request
            .store(cancel_bg, Ordering::Relaxed);
        if reset_worktrees {
            self.latest_worktrees_request
                .store(cancel_bg, Ordering::Relaxed);
            self.latest_worktrees_metrics_request
                .store(cancel_bg, Ordering::Relaxed);
        }
        self.close_diff();
        self.selected_commit = None;
        self.selected_commits.clear();
        self.selection_anchor = None;
        self.selected_commit_bodies = Arc::default();
        self.selected_commit_refs = Arc::default();
        self.finish_commit_refs();
        self.commits = Arc::default();
        self.browse.walk_return = None;
        self.browse.linear = false;
        self.displayed_first_parent = self.first_parent;
        self.commit_index = Arc::default();
        self.details_ready = false;
        self.browse.restored_tip = None;
        self.changes = Arc::default();
        self.changes_contiguous = true;
        self.parent_changes = Arc::default();
        self.selected_file_parent = None;
        self.history_loading = false;
        self.history_failed = false;
        self.changes_loading = false;
        self.tree_read.cancel();
        self.dir_requests.clear();
        self.project_status_read.cancel();
        self.project_status_request = self.next_id();
        self.project_file_requests.clear();
        self.project_file_encodings.clear();
        self.project_blame_requests.clear();
        self.project_gutter_requests.clear();
        self.dirs.clear();
        self.tree.clear();
        self.tree_version = self.tree_version.wrapping_add(1);
        self.project_git_status.clear();
        self.project_ignores = Default::default();
        self.file_search = Default::default();
        self.project_file_redirect = None;
        self.tree_loading = false;
        self.message = None;
        self.refresh = Default::default();
        self.browse.indicators.activate(self.browse_target());
        self.reset_daily();
        self.stashes = StashState::default();
        self.cherry_pick = CherryPickState::default();
        if reset_worktrees {
            self.repo_ops.reset_for_worktree_switch();
        } else {
            self.repo_ops.reset_for_linked_switch();
        }
        self.shelves = ShelfState::default();
    }

    fn start_checkout_reads(&mut self, reset_worktrees: bool) {
        self.probe_refresh(true);
        self.start_tab_history();
        self.load_branches();
        self.load_cherry_pick_state();
        self.load_repo_op_states();
        if self.panel == Panel::ProjectFiles {
            self.refresh_tree_silently();
        }
        self.load_working_changes();
        self.load_stashes();
        self.load_shelves();
        if reset_worktrees {
            self.load_worktrees(self.panel == Panel::Worktrees);
        }
    }

    // A linked checkout gets a new request revision on every activation. For
    // cached reads use its actual root and the owner's persistent path revision.
    fn browse_target(&self) -> Option<WorktreeTarget> {
        let mut target = self.current_target()?;
        target.path_revision = self.repo(target.id)?.target.path_revision;
        Some(target)
    }

    /// Generation of the active history selection, for canceling transient UI feedback.
    pub fn browse_request(&self) -> u64 {
        self.changes_request
    }

    /// Independent of foreground loading: a warm selection is immediately usable.
    pub fn history_prefetch_pending(&self) -> bool {
        self.browse.prefetching
    }

    pub fn commit_position(&self, oid: &str) -> Option<usize> {
        self.commit_index.get(oid).copied()
    }

    fn restore_history(&mut self) {
        if self.browse.offset != 0 {
            return;
        }
        let Some(page) = self.browse_target().and_then(|target| {
            self.browse
                .page(&target, &self.branch_filter, self.first_parent)
        }) else {
            return;
        };
        if let Some(Location::Search(id)) = &self.browse.locating
            && !page.index.contains_key(id)
        {
            return;
        }
        self.browse.linear = self.first_parent && self.branch_filter.is_some();
        self.commits = page.commits;
        self.commit_index = page.index;
        self.history_limit = self
            .history_limit
            .max(self.commits.len().div_ceil(history::RECENT_LIMIT) * history::RECENT_LIMIT);
        let tip = self.commits[0].oid.clone();
        let selected = self
            .browse
            .wanted
            .as_ref()
            .filter(|id| self.commit_index.contains_key(*id))
            .cloned()
            .or(page.selected)
            .unwrap_or_else(|| tip.clone());
        if self.browse.wanted.as_ref() == Some(&selected) {
            self.browse.wanted = None;
        }
        self.select_commit(&selected);
        if selected == tip {
            self.browse.restored_tip = Some(tip);
        }
    }

    /// Select a known log row immediately. For a commit outside the page,
    /// load a single bounded page rooted at its full OID, without checking it out.
    pub fn locate_commit(&mut self, oid: &str) {
        if self.active_target().is_none() || !crate::git::is_oid(oid.as_bytes()) {
            self.message = Some(tr!(INVALID_COMMIT_ID).to_owned());
            return;
        }
        self.cancel_commit_location();
        self.browse.walk_return = None;
        self.browse.wanted = None;
        self.browse.restored_tip = None;
        if !self.history_loading && self.commit_index.contains_key(oid) {
            // Reselecting the same commit normally preserves its open diff.
            // An explicit location should instead reveal the commit summary.
            if self.selected_commit.as_deref() == Some(oid) && self.selected_file.is_some() {
                self.close_diff();
            }
            self.select_commit(oid);
            return;
        }
        self.browse.locating = Some(Location::Direct(oid.to_owned()));
        self.load_history();
    }

    pub fn locating_commit(&self) -> Option<&str> {
        self.browse.locating.as_ref().map(Location::oid)
    }

    pub fn cancel_commit_location(&mut self) {
        if self.browse.locating.take().is_some() {
            self.history_request = self.next_id();
            self.latest_history_request
                .store(self.history_request, Ordering::Relaxed);
            self.history_loading = false;
        }
    }

    pub(super) fn set_first_parent(&mut self, value: bool) {
        if self.first_parent == value {
            return;
        }
        self.browse.offset = 0;
        self.first_parent = value;
        self.browse.wanted = None;
        self.browse.restored_tip = None;
        // Reversing just this filter while its query is pending (or failed)
        // can keep the exact page on screen. Do not cancel a newer branch
        // change, locate, refresh, or another worktree's request.
        if self.browse.walk_request == Some(self.history_request)
            && value == self.displayed_first_parent
            && !self.commits.is_empty()
        {
            self.history_request = self.next_id();
            self.latest_history_request
                .store(self.history_request, Ordering::Relaxed);
            self.browse.walk_request = None;
            self.history_loading = false;
            if self.history_failed {
                self.history_failed = false;
                self.message = None;
            }
            return;
        }
        let can_reverse = !self.history_loading && !self.history_failed && !self.commits.is_empty();
        self.load_history();
        self.browse.walk_request = can_reverse.then_some(self.history_request);
    }

    /// This describes the displayed page, even while a different scope loads.
    pub fn linear_history(&self) -> bool {
        self.browse.linear
    }

    pub fn history_offset(&self) -> usize {
        self.browse.offset
    }

    pub(super) fn load_history(&mut self) {
        self.load_history_window(false);
    }
    pub(super) fn load_history_window(&mut self, newer: bool) {
        if self.active_repo_unavailable() {
            return;
        }
        let Some(target) = self.current_target() else {
            return;
        };
        let tag = self.next_id();
        let search = match &self.browse.locating {
            Some(Location::Search(id)) => Some(id.clone()),
            _ => None,
        };
        let preceding = if newer {
            self.browse.offset.min(history::RECENT_LIMIT)
        } else {
            0
        };
        let (filter, limit, offset) = match &self.browse.locating {
            Some(Location::Direct(oid)) => (Some(oid.clone()), history::RECENT_LIMIT, 0),
            _ => (
                self.branch_filter.clone(),
                self.history_limit.saturating_add(preceding),
                self.browse.offset - preceding,
            ),
        };
        self.history_request = tag;
        self.latest_history_request.store(tag, Ordering::Relaxed);
        self.history_loading = true;
        self.history_failed = false;
        let latest = self.latest_history_request.clone();
        let first_parent = self.first_parent;
        let same_mode = first_parent == self.displayed_first_parent;
        let anchor = match self.selected_commits.as_slice() {
            [oid] if !same_mode && first_parent && self.browse.locating.is_none() => {
                self.commit_position(oid)
            }
            _ => None,
        };
        let previous = self.commits.clone();
        let current = latest.clone();
        self.runtime.detail.read_latest(
            ReadKey::History,
            latest,
            tag,
            move |error| Event::History(tag, Err(error)),
            move || {
                let window = HistoryWindow {
                    filter,
                    limit,
                    offset,
                };
                let result = window.load(&target.root, first_parent, search.as_deref(), || {
                    current.load(Ordering::Relaxed) == tag
                });
                Event::History(
                    tag,
                    result.map(|mut page| {
                        // A hidden row generally follows its merge in topological
                        // order. Find the closest retained predecessor off-thread.
                        if let Some(i) = anchor
                            && let Some(hidden) = previous.get(i)
                            && !page.index.contains_key(&hidden.oid)
                            && let Some(visible) = previous[..i]
                                .iter()
                                .rev()
                                .find(|c| page.index.contains_key(&c.oid))
                        {
                            page.replacement = Some((hidden.oid.clone(), visible.oid.clone()));
                        }
                        if same_mode && page.commits == previous {
                            page.commits = previous;
                        }
                        page
                    }),
                )
            },
        );
    }

    pub(super) fn apply_history(&mut self, result: Result<Page, String>) {
        self.history_loading = false;
        if result.is_err() {
            self.check_active_root_after_error();
        }
        if let Some(location) = self.browse.locating.take() {
            self.browse.wanted = None;
            let oid = location.oid().to_owned();
            match &result {
                Ok(page) if page.index.contains_key(&oid) => {
                    self.browse.wanted = Some(oid);
                }
                Err(e) if !e.trim().is_empty() => {
                    self.message = Some(tr_format!(WorkspaceDetailsFailedReadCommitHistory, e));
                    return;
                }
                _ => {
                    self.message = Some(tr_format!(LogCannotLocateCommit, oid = &oid[..8]));
                    return;
                }
            }
        }
        if let Err(error) = &result
            && (self.first_parent != self.displayed_first_parent || self.browse.offset > 0)
            && !self.commits.is_empty()
        {
            self.history_failed = true;
            self.message = Some(tr_format!(
                WorkspaceDetailsFailedReadCommitHistory,
                e = error
            ));
            return;
        }
        self.history_failed = result.is_err();
        let mut page = result.unwrap_or_else(|e| {
            self.message = Some(tr_format!(WorkspaceDetailsFailedReadCommitHistory, e));
            Page::new(Vec::new())
        });
        let Some(target) = self.browse_target() else {
            return;
        };
        if let Some(window) = page.window.take() {
            self.branch_filter = window.filter;
            self.browse.offset = window.offset;
            self.history_limit = window.limit;
        }
        let follow_tip = self.browse.restored_tip.take().is_some_and(|tip| {
            self.branch_filter.as_deref() == Some("HEAD")
                && page.commits.first().is_some_and(|commit| commit.oid != tip)
        });
        let replacement = page.replacement.take();
        self.browse.invalidate_refs(&target);
        // A failed read is not evidence of an empty branch. Do not replace
        // a known-good bookmark with a synthetic empty page.
        if !self.history_failed && self.browse.offset == 0 {
            self.browse.store_page(
                target.clone(),
                self.branch_filter.clone(),
                self.first_parent,
                &page,
            );
        }
        let walk_changed = self.displayed_first_parent != self.first_parent;
        self.displayed_first_parent = self.first_parent;
        self.browse.linear = self.first_parent && self.branch_filter.is_some();
        self.commits = page.commits;
        self.commit_index = page.index;
        if let Some(oid) = self.browse.wanted.take()
            && self.commit_index.contains_key(&oid)
        {
            self.select_commit(&oid);
            return;
        }
        if walk_changed {
            self.browse.walk_request = None;
            let next = if self.first_parent {
                replacement
            } else {
                self.browse
                    .walk_return
                    .take()
                    .map(|(hidden, visible)| (visible, hidden))
            };
            if let Some((from, to)) = next
                && matches!(self.selected_commits.as_slice(), [oid] if oid == &from)
                && self.commit_index.contains_key(&to)
            {
                self.select_commit(&to);
                if self.first_parent {
                    self.browse.walk_return = Some((from, to));
                }
                return;
            }
        }
        let kept: Vec<String> = self
            .selected_commits
            .iter()
            .filter(|oid| !follow_tip && self.commit_index.contains_key(*oid))
            .cloned()
            .collect();
        if !kept.is_empty() {
            let primary = self
                .selected_commit
                .clone()
                .filter(|oid| self.commit_index.contains_key(oid))
                .or_else(|| kept.first().cloned());
            let anchor = self
                .selection_anchor
                .clone()
                .filter(|oid| self.commit_index.contains_key(oid))
                .or_else(|| primary.clone());
            if self.selected_commits != kept
                || self.selected_commit != primary
                || (!self.details_ready && !self.changes_loading)
            {
                self.select_commits(&kept, primary.as_deref(), anchor.as_deref());
            } else if let [oid] = kept.as_slice() {
                self.browse
                    .remember_selection(&target, &self.commits, Some(oid));
                self.request_commit_refs(&target, oid, true);
            }
        } else if let Some(oid) = self.commits.first().map(|c| c.oid.clone()) {
            self.select_commit(&oid);
        } else {
            self.selected_commit = None;
            self.selected_commits.clear();
            self.selection_anchor = None;
            self.selected_commit_bodies = Arc::default();
            self.selected_commit_refs = Arc::default();
            self.commit_refs_request = self.next_id();
            self.latest_commit_refs_request
                .store(self.commit_refs_request, Ordering::Relaxed);
            self.finish_commit_refs();
            self.changes_request = self.next_id();
            self.latest_changes_request
                .store(self.changes_request, Ordering::Relaxed);
            self.changes_loading = false;
            self.details_ready = false;
            self.changes = Arc::default();
            self.changes_contiguous = true;
            self.parent_changes = Arc::default();
            self.close_diff();
        }
    }

    pub(super) fn select_commit(&mut self, oid: &str) {
        self.select_commits(&[oid.to_owned()], Some(oid), Some(oid));
    }

    pub(super) fn select_commits(
        &mut self,
        oids: &[String],
        primary: Option<&str>,
        anchor: Option<&str>,
    ) {
        let Some(target) = self.browse_target() else {
            return;
        };
        let ordered = if let [oid] = oids {
            if !self.commit_index.contains_key(oid) {
                return;
            }
            vec![oid.clone()]
        } else {
            let requested: std::collections::HashSet<&str> =
                oids.iter().map(String::as_str).collect();
            self.commits
                .iter()
                .filter(|c| requested.contains(c.oid.as_str()))
                .map(|c| c.oid.clone())
                .collect()
        };
        if ordered.is_empty() {
            return;
        }
        let next_primary = primary
            .filter(|p| ordered.iter().any(|o| o == p))
            .map(str::to_owned)
            .or_else(|| ordered.first().cloned());
        let next_anchor = anchor
            .filter(|a| self.commit_index.contains_key(*a))
            .map(str::to_owned)
            .or_else(|| next_primary.clone());
        let same_selection = self.selected_commits == ordered;
        self.browse.restored_tip = None;
        self.selected_commit = next_primary;
        self.selection_anchor = next_anchor;
        if same_selection && (self.details_ready || self.changes_loading) {
            return;
        }
        if !same_selection {
            self.close_diff();
            self.changes = Arc::default();
            self.parent_changes = Arc::default();
            self.selected_commit_bodies = Arc::default();
            self.selected_commit_refs = Arc::default();
            self.changes_contiguous = true;
        }
        self.selected_commits = ordered.clone();
        self.message = None;
        self.details_ready = false;
        let tag = self.next_id();
        self.changes_request = tag;
        self.latest_changes_request.store(tag, Ordering::Relaxed);
        let key = self.detail_key(&target);
        if let Some(key) = &key {
            self.browse
                .remember_selection(&target, &self.commits, Some(&key.oid));
            self.request_commit_refs(&target, &key.oid, same_selection);
            if let Some(snapshot) = self.browse.details(key) {
                self.display_changes(snapshot);
                return;
            }
        } else {
            self.commit_refs_request = self.next_id();
            self.latest_commit_refs_request
                .store(self.commit_refs_request, Ordering::Relaxed);
            self.finish_commit_refs();
            self.selected_commit_refs = Arc::default();
        }
        self.changes_loading = true;
        let include_parents = key.is_some_and(|k| k.parents);
        let latest = self.latest_changes_request.clone();
        self.runtime.detail.read_latest(
            ReadKey::Changes,
            latest,
            tag,
            move |error| Event::Changes(tag, Err(error)),
            move || {
                Event::Changes(
                    tag,
                    history::changed_files_for_commits_with_parents(
                        &target.root,
                        &ordered,
                        include_parents,
                    )
                    .map(Details::from),
                )
            },
        );
    }

    fn detail_key(&self, target: &WorktreeTarget) -> Option<DetailKey> {
        let [oid] = self.selected_commits.as_slice() else {
            return None;
        };
        let commit = self.commits.get(self.commit_position(oid)?)?;
        Some(DetailKey {
            target: target.clone(),
            oid: oid.clone(),
            parents: self.show_changes_to_parents && commit.parents.len() > 1,
        })
    }

    fn finish_commit_refs(&mut self) {
        self.commit_refs_loading = false;
        self.commit_refs_pending = false;
        self.commit_refs_error = None;
    }

    pub fn retry_commit_refs(&mut self) {
        if self.commit_refs_error.is_some()
            && let Some(target) = self.browse_target()
            && let Some(key) = self.detail_key(&target)
        {
            self.request_commit_refs(&target, &key.oid, false);
        }
    }

    fn request_commit_refs(&mut self, target: &WorktreeTarget, oid: &str, keep: bool) {
        let tag = self.next_id();
        self.commit_refs_request = tag;
        self.latest_commit_refs_request
            .store(tag, Ordering::Relaxed);
        if let Some(refs) = self.browse.refs(target, oid) {
            self.selected_commit_refs = refs;
            self.finish_commit_refs();
            return;
        }
        // A completed lookup with no containing refs is still a result.
        // Preserve it on same-selection refresh, including detached commits.
        self.commit_refs_pending = true;
        self.commit_refs_loading =
            !keep || self.commit_refs_loading || self.commit_refs_error.is_some();
        self.commit_refs_error = None;
        let root = target.root.clone();
        let oid = oid.to_owned();
        let latest = self.latest_commit_refs_request.clone();
        self.runtime.prefetch.read_latest(
            ReadKey::CommitRefs,
            latest,
            tag,
            move |error| Event::CommitRefs(tag, Err(error)),
            move || Event::CommitRefs(tag, history::containing_refs(&root, &oid)),
        );
    }

    pub(super) fn apply_commit_refs(&mut self, result: Result<Vec<CommitRef>, String>) {
        self.finish_commit_refs();
        match result {
            Err(error) => self.commit_refs_error = Some(error.into()),
            Ok(refs) => {
                self.selected_commit_refs = Arc::new(refs);
                if let (Some(target), Some(oid)) =
                    (self.browse_target(), self.selected_commit.clone())
                {
                    self.browse
                        .store_refs(target, oid, &self.selected_commit_refs);
                }
            }
        }
    }

    fn display_changes(&mut self, data: Details) {
        self.changes_loading = false;
        self.details_ready = true;
        self.changes = data.files;
        self.selected_commit_bodies = data.bodies;
        self.changes_contiguous = data.contiguous;
        self.parent_changes = data.parents;
        self.prefetch_neighbors();
    }

    pub(super) fn apply_changes(&mut self, result: Result<Details, String>) {
        match result {
            Ok(data) => {
                if let Some(key) = self.browse_target().and_then(|t| self.detail_key(&t)) {
                    self.browse.store_details(key, &data);
                }
                self.display_changes(data);
            }
            Err(e) => {
                self.changes_loading = false;
                self.details_ready = false;
                self.changes = Arc::default();
                self.selected_commit_bodies = Arc::default();
                self.changes_contiguous = true;
                self.parent_changes = Arc::default();
                self.message = Some(tr_format!(
                    WorkspaceDetailsFailedReadChangesSelectedCommit,
                    e
                ));
            }
        }
    }

    // At most one speculative job outstanding, with one child at a time. When a
    // selection overtakes it, the completion schedules just the newest pair.
    fn prefetch_neighbors(&mut self) {
        if self.browse.prefetching || !self.details_ready || self.selected_commits.len() != 1 {
            return;
        }
        let Some(target) = self.browse_target() else {
            return;
        };
        let Some(pos) = self.commit_position(&self.selected_commits[0]) else {
            return;
        };
        let mut keys = Vec::new();
        for index in [pos + 1, pos.wrapping_sub(1)] {
            let Some(c) = self.commits.get(index) else {
                continue;
            };
            if c.parents.is_empty() || (self.show_changes_to_parents && c.parents.len() > 1) {
                continue;
            }
            let key = DetailKey {
                target: target.clone(),
                oid: c.oid.clone(),
                parents: false,
            };
            if self.browse.details(&key).is_none() {
                keys.push(key);
            }
        }
        if keys.is_empty() {
            return;
        }
        self.browse.prefetching = true;
        let tag = self.changes_request;
        let latest = self.latest_changes_request.clone();
        self.runtime.prefetch.read_guarded(
            runtime::LOCAL_LIMIT,
            move |_| Event::Neighbors(tag, Vec::new()),
            move || {
                let current = || latest.load(Ordering::Relaxed) == tag;
                let mut snapshots = Vec::new();
                if current() {
                    std::thread::sleep(Duration::from_millis(16));
                }
                for key in keys {
                    if !current() {
                        break;
                    }
                    if let Ok(data) =
                        history::single_commit_changes(&key.target.root, &key.oid, Some(&current))
                    {
                        snapshots.push((key, Details::from(data)));
                    }
                }
                Event::Neighbors(tag, snapshots)
            },
        );
    }

    pub(super) fn apply_neighbors(&mut self, tag: u64, data: Vec<(DetailKey, Details)>) {
        self.browse.prefetching = false;
        if tag != self.changes_request {
            self.prefetch_neighbors();
            return;
        }
        for (key, snapshot) in data {
            self.browse.store_details(key, &snapshot);
        }
    }

    pub(super) fn set_show_changes_to_parents(&mut self, show: bool) {
        if self.show_changes_to_parents == show {
            return;
        }
        self.show_changes_to_parents = show;
        if !show && self.selected_file_parent.is_some() {
            self.close_diff();
        }
        if let [oid] = self.selected_commits.as_slice()
            && self
                .commit_position(oid)
                .is_some_and(|i| self.commits[i].parents.len() > 1)
        {
            let oid = oid.clone();
            self.details_ready = false;
            self.changes_loading = false;
            self.parent_changes = Arc::default();
            self.select_commit(&oid);
        }
    }

    pub fn patch_request(&self) -> u64 {
        self.patch_request
    }

    fn restore_patch(
        &mut self,
        revisions: &[String],
        parent: Option<String>,
        file: &ChangedFile,
        options: history::DiffQueryOptions,
    ) -> bool {
        self.browse.pending_patch = None;
        let Some(target) = self.browse_target() else {
            return false;
        };
        #[cfg(feature = "desktop")]
        {
            use crate::image_diff::{self, Request, Version};
            self.image_diff = None;
            if image_diff::supports_change(file) {
                // Only a contiguous selection has a single before/after pair.
                // In either case skip the binary patch and its text parser.
                if self.changes_contiguous
                    && let (Some(newest), Some(oldest)) = (revisions.first(), revisions.last())
                {
                    let base = parent.clone().or_else(|| {
                        self.commit_position(oldest)
                            .and_then(|i| self.commits[i].parents.first().cloned())
                    });
                    self.image_diff =
                        Request::between(
                            &target,
                            file,
                            Some(base.map_or_else(
                                || Version::Parent(oldest.clone(), 1),
                                Version::Commit,
                            )),
                            Version::Commit(newest.clone()),
                            0,
                        );
                }
                self.diff = None;
                self.diff_loading = false;
                return true;
            }
        }
        if revisions.len() > 32 {
            return false;
        }
        let key = super::browse_cache::PatchKey {
            target,
            revisions: revisions.to_vec(),
            parent,
            file: file.clone(),
            options,
        };
        if let Some(text) = self.browse.patches.get(&key) {
            self.diff = Some(text);
            self.diff_loading = false;
            return true;
        }
        self.browse.pending_patch = Some(key);
        false
    }

    pub(super) fn select_file(&mut self, path: &Path) {
        if let Some((None, index)) = self.file_index
            && self.changes.get(index).is_some_and(|f| f.path == path)
        {
            self.select_indexed_file(index, path);
        } else if let Some(index) = self.changes.iter().position(|f| f.path == path) {
            self.select_indexed_file(index, path);
        }
    }

    /// The virtualized change tree already knows the source index. Verify its
    /// exact path against the live changes before starting the usual patch read.
    pub fn select_indexed_file(&mut self, index: usize, path: &Path) {
        if let Some(read) = self.prepare_history_file(None, index, path) {
            self.read_history_patch(read);
        }
    }

    /// Apply selection, cancel the previous read and resolve cache hits immediately.
    /// Submit any remaining work with read_history_patch, unless superseded.
    #[must_use]
    pub fn prepare_history_file(
        &mut self,
        parent: Option<(usize, &str)>,
        index: usize,
        path: &Path,
    ) -> Option<HistoryPatchRead> {
        let target = self.current_target()?;
        let files = match parent {
            Some((group, oid)) => {
                &self
                    .parent_changes
                    .get(group)
                    .filter(|g| g.parent_oid == oid)?
                    .files
            }
            None => &self.changes,
        };
        let file = files.get(index).filter(|f| f.path == path)?.clone();
        let oids = if parent.is_none() && !self.selected_commits.is_empty() {
            self.selected_commits.clone()
        } else {
            vec![self.selected_commit.clone()?]
        };
        let same_target = self.selected_file.as_deref() == Some(path)
            && self.selected_file_parent.as_deref() == parent.map(|(_, oid)| oid);
        self.selected_file = Some(path.to_owned());
        self.selected_file_parent = parent.map(|(_, oid)| oid.to_owned());
        self.diff_error = None;
        self.file_index = Some((parent.map(|(group, _)| group), index));
        if !same_target {
            self.diff = None;
        }
        self.diff_loading = true;
        let options = history::DiffQueryOptions {
            full_context: self.diff_full_context,
            ignore_whitespace: self.diff_ignore_whitespace,
        };
        let tag = self.next_id();
        self.patch_request = tag;
        self.latest_patch_request.store(tag, Ordering::Relaxed);
        // The log already supplies the first parent for a non-boundary commit.
        // Preserve the stored-header verification for roots and shallow history.
        let known_parent = match (parent, oids.as_slice()) {
            (Some((_, oid)), _) => Some(oid.to_owned()),
            (None, [oid]) => self
                .commit_position(oid)
                .and_then(|i| self.commits[i].parents.first())
                .cloned(),
            _ => None,
        };
        if self.restore_patch(&oids, known_parent.clone(), &file, options) {
            return None;
        }
        Some(HistoryPatchRead {
            tag,
            target,
            file,
            oids,
            known_parent,
            options,
        })
    }

    pub fn read_history_patch(&self, read: HistoryPatchRead) {
        let HistoryPatchRead {
            tag,
            target,
            file,
            oids,
            known_parent,
            options,
        } = read;
        if self.patch_request != tag
            || !self.diff_loading
            || self.current_target().as_ref() != Some(&target)
        {
            return;
        }
        self.runtime.detail.read_latest(
            ReadKey::Patch,
            self.latest_patch_request.clone(),
            tag,
            move |err| Event::Patch(tag, Err(err)),
            move || {
                let diff = match known_parent {
                    Some(parent) => history::file_diff_to_parent_with_options(
                        &target.root,
                        &parent,
                        &oids[0],
                        &file,
                        options,
                    ),
                    None => history::file_diff_for_commits_with_options(
                        &target.root,
                        &oids,
                        &file,
                        options,
                    ),
                };
                Event::Patch(tag, diff)
            },
        );
    }

    pub(super) fn select_parent_file(&mut self, parent_oid: &str, path: &Path) {
        if let Some((Some(g), i)) = self.file_index
            && self.parent_changes.get(g).is_some_and(|group| {
                group.parent_oid == parent_oid && group.files.get(i).is_some_and(|f| f.path == path)
            })
        {
            self.select_indexed_parent_file(g, parent_oid, i, path);
        } else if let Some(g) = self
            .parent_changes
            .iter()
            .position(|g| g.parent_oid == parent_oid)
            && let Some(i) = self.parent_changes[g]
                .files
                .iter()
                .position(|f| f.path == path)
        {
            self.select_indexed_parent_file(g, parent_oid, i, path);
        }
    }

    pub fn select_indexed_parent_file(
        &mut self,
        group: usize,
        parent_oid: &str,
        index: usize,
        path: &Path,
    ) {
        if let Some(read) = self.prepare_history_file(Some((group, parent_oid)), index, path) {
            self.read_history_patch(read);
        }
    }

    pub(super) fn close_diff(&mut self) {
        #[cfg(feature = "desktop")]
        {
            self.image_diff = None;
        }
        self.browse.pending_patch = None;
        self.patch_request = self.next_id();
        self.latest_patch_request
            .store(self.patch_request, Ordering::Relaxed);
        self.selected_file = None;
        self.selected_file_parent = None;
        self.file_index = None;
        self.diff_error = None;
        self.diff = None;
        self.diff_loading = false;
    }

    pub(super) fn load_dir(&mut self, relative: PathBuf) {
        let Some(target) = self.current_target() else {
            return;
        };
        if self.dir_requests.contains_key(&relative) {
            return;
        }
        let tag = self.next_id();
        self.dir_requests.insert(relative.clone(), tag);
        self.tree_loading = true;
        let failed_path = relative.clone();
        self.runtime.detail.read_guarded(
            runtime::LOCAL_LIMIT,
            move |error| Event::Directory(tag, failed_path, Err(error)),
            move || {
                let result = project_files::children(&target.root, &relative);
                Event::Directory(tag, relative, result)
            },
        );
    }

    pub(super) fn reload_tree(&mut self) {
        self.refresh_tree_silently();
    }

    /// Reopening the project pane keeps the last complete tree. Rebuild once
    /// off-thread, merging only still-requested paths if the user intervened.
    pub(super) fn refresh_tree_silently(&mut self) {
        let Some(target) = self.current_target() else {
            return;
        };
        self.load_project_git_status();
        if self.dirs.is_empty() && self.expanded_dirs.is_empty() {
            self.load_dir(PathBuf::new());
            return;
        }
        let expanded = self.expanded_dirs.clone();
        let version = self.tree_version;
        let request = self.next_id();
        let current = self.tree_read.start();
        self.dir_requests.clear();
        for path in std::iter::once(PathBuf::new()).chain(expanded.iter().cloned()) {
            self.dir_requests.insert(path, request);
        }
        self.tree_loading = true;
        self.runtime.detail.replace_read(
            ReadKey::Tree,
            current.clone(),
            move |error| Event::TreeFailed(request, error),
            move || {
                let paths: Vec<_> = std::iter::once(PathBuf::new())
                    .chain(expanded.iter().cloned())
                    .collect();
                let read = |paths: &[PathBuf]| {
                    let mut dirs = BTreeMap::new();
                    let mut failed = Vec::new();
                    for path in paths {
                        if !current() {
                            break;
                        }
                        match project_files::children(&target.root, path) {
                            Ok(entries) => {
                                dirs.insert(path.clone(), entries);
                            }
                            Err(e) => failed.push((path.clone(), e)),
                        }
                    }
                    (dirs, failed)
                };
                // At most three readers including this worker. Do not start a
                // thread per directory or contend with interactive Git requests.
                let (dirs, failed) = if paths.len() < 16 {
                    read(&paths)
                } else {
                    std::thread::scope(|scope| {
                        let mut chunks = paths.chunks(paths.len().div_ceil(3));
                        let first = chunks.next().expect("nonempty directory batch");
                        let tasks: Vec<_> = chunks
                            .map(|chunk| scope.spawn(move || read(chunk)))
                            .collect();
                        let (mut dirs, mut failed) = read(first);
                        for task in tasks {
                            let (more, issues) = task.join().expect("directory reader");
                            dirs.extend(more);
                            failed.extend(issues);
                        }
                        (dirs, failed)
                    })
                };
                if !current() {
                    return Event::Noop;
                }
                let rows = flatten_tree(&dirs, &expanded);
                Event::TreeBatch(
                    request,
                    Box::new(TreeBatch {
                        version,
                        dirs,
                        failed,
                        rows,
                    }),
                )
            },
        );
    }

    pub(super) fn apply_tree_batch(&mut self, tag: u64, batch: TreeBatch) {
        if self.dir_requests.get(Path::new("")) != Some(&tag) {
            return;
        }
        let changed = self.tree_version != batch.version;
        if changed {
            for (path, entries) in batch.dirs {
                if self.dir_requests.get(&path) == Some(&tag) {
                    self.dirs.insert(path, entries);
                }
            }
        } else {
            self.dirs = batch.dirs;
            self.tree = batch.rows;
            self.tree_version = self.tree_version.wrapping_add(1);
        }
        for (path, error) in batch.failed {
            if self.dir_requests.get(&path) == Some(&tag) {
                self.dirs.remove(&path);
                self.expanded_dirs.remove(&path);
                self.message = Some(error);
            }
        }
        self.dir_requests.retain(|_, id| *id != tag);
        self.tree_loading = !self.dir_requests.is_empty();
        if changed {
            self.rebuild_tree();
        }
    }

    pub(super) fn load_project_git_status(&mut self) {
        let Some(target) = self.current_target() else {
            return;
        };
        let tag = self.next_id();
        self.project_status_request = tag;
        let live = self.project_status_read.start();
        self.runtime.prefetch.replace_read(
            ReadKey::ProjectStatus,
            live,
            move |_| Event::ProjectGitStatus(tag, BTreeMap::new()),
            move || Event::ProjectGitStatus(tag, project_files::git_status_map(&target.root)),
        );
        self.refresh_project_ignores();
        self.refresh_file_search();
    }

    pub(super) fn collapse_all_dirs(&mut self) {
        self.expanded_dirs.clear();
        self.dir_requests.retain(|p, _| p.as_os_str().is_empty());
        self.dirs.retain(|p, _| p.as_os_str().is_empty());
        self.tree_loading = !self.dir_requests.is_empty();
        self.rebuild_tree();
    }

    pub fn project_tabs(&self) -> ProjectTabs {
        ProjectTabs {
            target: self.current_target(),
            last_pinned: self.last_pinned_file.clone(),
            paths: self
                .open_project_files
                .iter()
                .map(|f| (f.path.clone(), f.preview))
                .collect(),
            selected: self
                .active_project_file
                .clone()
                .or_else(|| self.suspended_project_file.clone()),
            active: self.active_project_file.is_some(),
        }
    }

    pub fn restore_project_tabs(&mut self, tabs: ProjectTabs) {
        if tabs.target.is_none() || tabs.target != self.current_target() {
            return;
        }
        // A same-repository history jump can return while editors still exist.
        // Keep those entities and any drafts. Other tabs are loaded lazily.
        if self.open_project_files.is_empty() {
            self.last_pinned_file = tabs.last_pinned;
            self.open_project_files = tabs
                .paths
                .into_iter()
                .map(|(p, preview)| OpenProjectFile::placeholder(p, preview))
                .collect();
        }
        if self.active_project_file.is_none() {
            self.suspended_project_file = tabs.selected;
            if tabs.active || self.panel == Panel::ProjectFiles {
                self.resume_project_file();
            }
        }
    }

    pub(super) fn resume_project_file(&mut self) {
        if self.active_project_file.is_some() || self.active_repo_unavailable() {
            return;
        }
        let path = self
            .suspended_project_file
            .take()
            .filter(|p| self.open_project_files.iter().any(|f| &f.path == p))
            .or_else(|| self.open_project_files.last().map(|f| f.path.clone()));
        if let Some(path) = path {
            self.activate_project_file(Some(path));
        }
    }

    pub(super) fn open_project_file(&mut self, path: PathBuf, mode: OpenMode) {
        let Some(target) = self.current_target() else {
            return;
        };
        self.suspended_project_file = None;
        self.active_project_file = Some(path.clone());
        self.project_file_redirect = None;
        self.request_project_ignores(&[]);
        let index = if let Some(i) = self.open_project_files.iter().position(|f| f.path == path) {
            let entry = &mut self.open_project_files[i];
            let promoted = mode == OpenMode::Edit && entry.preview;
            if promoted {
                self.runtime.detail.pin_file_preview();
                entry.preview = false;
            }
            if !entry.preview {
                self.last_pinned_file = Some(path.clone());
            }
            // The second click only changes the tab's lifetime and editability.
            // The first read (including its in-flight request) stays valid.
            if mode != OpenMode::Reload
                && (self.project_file_requests.contains_key(&path)
                    || (entry.content.is_some() && entry.error.is_none()))
            {
                if promoted && entry.version.is_some() {
                    self.refresh_project_file_gutter(path);
                }
                return;
            }
            i
        } else {
            let preview = mode == OpenMode::Preview;
            if !preview {
                self.last_pinned_file = Some(path.clone());
            }
            let next = OpenProjectFile::placeholder(path.clone(), preview);
            if preview && let Some(i) = self.open_project_files.iter().position(|f| f.preview) {
                let old = std::mem::replace(&mut self.open_project_files[i], next);
                self.cancel_project_reads(&old.path);
                i
            } else {
                self.open_project_files.push(next);
                self.open_project_files.len() - 1
            }
        };
        let entry = &mut self.open_project_files[index];
        entry.loading = true;
        entry.error = None;
        self.queue_project_file(target.root, path, true);
    }

    fn cancel_project_reads(&mut self, path: &Path) {
        self.project_file_requests.remove(path);
        self.project_blame_requests.remove(path);
        self.project_gutter_requests.remove(path);
    }

    /// Share a pinned buffer with the file viewer without navigating away
    /// from Commit. A delayed request cannot activate a different selection.
    #[cfg(feature = "desktop")]
    pub fn install_working_edit(
        &mut self,
        source: crate::staging::WorkingEditSource,
    ) -> Result<crate::project_files::document::PreparedDocument, String> {
        let crate::staging::WorkingEditSource { shown, file, index } = source;
        let target = &shown.worktree;
        if self.active_target() != Some(target)
            || !self
                .daily
                .diff
                .as_ref()
                .is_some_and(|d| Arc::ptr_eq(d, &shown))
            || self.daily.diff_loading
            || self.daily.changes_loading
            || self.daily.awaiting_validation()
            || self.writing(target.id)
            || !matches!(&self.daily.selection,Some((crate::staging::DiffSide::Unstaged,path)) if path==&file.path)
        {
            return Err(tr!(STAGING_FILE_DIFF_CHANGED_REFRESH_SELECT_AGAIN).into());
        }
        let path = file.path.clone();
        if self
            .project_file_encodings
            .get(&path)
            .is_some_and(|e| !e.is_editable())
        {
            return Err(tr!(WORKING_EDIT_UNSUPPORTED).into());
        }
        if let Some(entry) = self.open_project_files.iter_mut().find(|f| f.path == path) {
            if entry.loading || entry.error.is_some() {
                return Err(tr!(STAGING_FILE_DIFF_CHANGED_REFRESH_SELECT_AGAIN).into());
            }
            entry.preview = false;
        } else {
            self.open_project_files
                .push(OpenProjectFile::placeholder(path.clone(), false));
        }
        self.last_pinned_file = Some(path.clone());
        self.active_project_file = Some(path.clone());
        self.suspended_project_file = None;
        self.project_file_redirect = None;
        self.apply_project_file_loaded(path, Ok(file));
        Ok(index)
    }

    pub(super) fn queue_project_file(&mut self, root: PathBuf, path: PathBuf, foreground: bool) {
        let request = self.next_id();
        self.project_gutter_requests.remove(&path);
        // Only visible binary previews own a bounded read. Skip the text
        // prefix, gutter diff and editor when refreshing open binary tabs.
        #[cfg(feature = "desktop")]
        if crate::image_diff::supported(&path) || crate::spreadsheet::supported(&path) {
            self.project_file_requests.remove(&path);
            if let Some(entry) = self.open_project_files.iter_mut().find(|f| f.path == path) {
                entry.content = Some(if crate::spreadsheet::supported(&path) {
                    ProjectFileContent::Spreadsheet
                } else {
                    ProjectFileContent::Image
                });
                entry.loading = false;
                entry.error = None;
                // A reopen must not alias an older cache entry for the same path.
                entry.revision = request;
            }
            return;
        }
        let mut slot = super::runtime::LatestRead::default();
        let current = slot.start();
        self.project_file_requests
            .insert(path.clone(), (request, slot));
        #[cfg(windows)]
        let open = if foreground {
            self.open_project_files
                .iter()
                .filter(|f| f.path != path && f.content.is_some())
                .map(|f| f.path.clone())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let pool = if foreground {
            &self.runtime.detail
        } else {
            &self.runtime.prefetch
        };
        let encoding = self.project_file_encodings.get(&path).copied();
        let failed_path = path.clone();
        let preview = foreground
            && self
                .open_project_files
                .iter()
                .any(|f| f.preview && f.path == path);
        let failed = move |error| Event::ProjectFileLoaded {
            request,
            path: failed_path,
            result: Err(error),
        };
        let live = current.clone();
        let read = move || {
            if !live() {
                return Event::Noop;
            }
            let result = project_files::read_for_editor(
                &root,
                &path,
                #[cfg(windows)]
                &open,
                encoding,
            );
            if !live() {
                return Event::Noop;
            }
            Event::ProjectFileLoaded {
                request,
                path,
                result,
            }
        };
        if preview {
            pool.replace_read(ReadKey::FilePreview, current, failed, read);
        } else {
            pool.read_guarded(runtime::LOCAL_LIMIT, failed, read);
        }
    }

    pub(super) fn reload_open_project_files_silently(&mut self) {
        let Some(target) = self.current_target() else {
            return;
        };
        let paths: Vec<_> = self
            .open_project_files
            .iter()
            .filter(|f| !f.loading && (f.content.is_some() || f.error.is_some()))
            .map(|f| f.path.clone())
            .collect();
        for path in paths {
            self.queue_project_file(target.root.clone(), path, false);
        }
    }

    pub(super) fn load_project_file_blame(&mut self, path: PathBuf) {
        let Some(target) = self.current_target() else {
            return;
        };
        if let Some(entry) = self.open_project_files.iter_mut().find(|f| f.path == path) {
            entry.inline_blame_loading = true;
        }
        let request = self.next_id();
        self.project_blame_requests.insert(path.clone(), request);
        let expired = path.clone();
        self.runtime.detail.read_guarded(
            runtime::LOCAL_LIMIT,
            move |error| Event::ProjectFileBlameLoaded {
                request,
                path: expired,
                result: Err(error),
            },
            move || {
                let result = history::file_blame(&target.root, "HEAD", &path);
                Event::ProjectFileBlameLoaded {
                    request,
                    path,
                    result,
                }
            },
        );
    }

    pub(super) fn refresh_project_file_gutter(&mut self, path: PathBuf) {
        let Some(target) = self.current_target() else {
            return;
        };
        let request = self.next_id();
        let mut slot = super::runtime::LatestRead::default();
        let current = slot.start();
        self.project_gutter_requests
            .insert(path.clone(), (request, slot));
        let expired = path.clone();
        self.runtime.prefetch.read_guarded(
            runtime::LOCAL_LIMIT,
            move |_| Event::ProjectFileGutterLoaded {
                request,
                path: expired,
                gutter: Default::default(),
            },
            move || {
                if !current() {
                    return Event::Noop;
                }
                let gutter =
                    project_files::line_diff_markers(&target.root, &path).unwrap_or_default();
                Event::ProjectFileGutterLoaded {
                    request,
                    path,
                    gutter,
                }
            },
        );
    }

    pub(super) fn activate_project_file(&mut self, path: Option<PathBuf>) {
        if let Some(path) = path {
            self.open_project_file(path, OpenMode::Activate);
        } else if let Some(path) = self.active_project_file.take() {
            self.suspended_project_file = Some(path);
        }
    }

    pub(super) fn close_project_file(&mut self, path: &Path) {
        self.cancel_project_reads(path);
        self.project_file_encodings.remove(path);
        if self.suspended_project_file.as_deref() == Some(path) {
            self.suspended_project_file = None;
        }
        let Some(pos) = self.open_project_files.iter().position(|f| f.path == path) else {
            return;
        };
        let closed = self.open_project_files.remove(pos);
        if self.last_pinned_file.as_deref() == Some(path) {
            self.last_pinned_file = None;
        }
        if self.active_project_file.as_deref() == Some(path) {
            self.active_project_file = None;
            let previous = self
                .open_project_files
                .iter()
                .find(|f| closed.preview && self.last_pinned_file.as_ref() == Some(&f.path));
            if let Some(next) = previous
                .or_else(|| self.open_project_files.get(pos))
                .or_else(|| self.open_project_files.last())
            {
                self.activate_project_file(Some(next.path.clone()));
            }
        }
    }

    pub(super) fn save_project_file(&mut self, path: PathBuf, content: String) {
        let Some(expected) = self
            .open_project_files
            .iter()
            .find(|f| f.path == path)
            .and_then(|f| f.version)
        else {
            return;
        };
        let _ = self.save_project_files(vec![ProjectFileSave {
            path,
            expected,
            content,
        }]);
    }

    /// Serialize explicit saves and save-before-close with other file mutations.
    /// The reply is sent only once the workspace has applied successful writes.
    pub fn save_project_files(
        &mut self,
        saves: Vec<ProjectFileSave>,
    ) -> Receiver<Result<(), String>> {
        self.save_editor_buffers(saves, None)
    }

    #[cfg(feature = "desktop")]
    pub fn save_working_edit(
        &mut self,
        source: Arc<crate::staging::ChangeDiff>,
        save: ProjectFileSave,
    ) -> Receiver<Result<(), String>> {
        self.save_editor_buffers(vec![save], Some(source))
    }

    fn save_editor_buffers(
        &mut self,
        saves: Vec<ProjectFileSave>,
        source: Option<Arc<crate::staging::ChangeDiff>>,
    ) -> Receiver<Result<(), String>> {
        let (reply, receiver) = async_channel::bounded(1);
        let Some(target) = self.current_target() else {
            return receiver;
        };
        if self.active_repo_unavailable() {
            let _ = reply.try_send(Err(tr!(
                GROUP_STATUS_CANNOT_OPEN_WORKTREE_CHECK_ITS_PATH_PERMISSIONS
            )
            .into()));
            return receiver;
        }
        if let Some(preview) = self.open_project_files.iter().find(|f| f.preview)
            && saves.iter().any(|s| s.path == preview.path)
        {
            let _ = reply.try_send(Err(tr!(FILES_READ_ONLY_PREVIEW).to_owned()));
            return receiver;
        }
        if self.writing(target.id) {
            let err = tr!(WORKSPACE_BUSY_SAVE_FILE).to_owned();
            self.message = Some(err.clone());
            let _ = reply.try_send(Err(err));
            return receiver;
        }
        let changes = self.daily.changes.clone();
        self.runtime.file_io.run(move || {
            if let Some(source) = source {
                if source.worktree != target
                    || saves.len() != 1
                    || source.file.path != saves[0].path
                {
                    return Event::ProjectFilesSaved {
                        target,
                        saved: Vec::new(),
                        result: Err(tr!(STAGING_FILE_DIFF_CHANGED_REFRESH_SELECT_AGAIN).into()),
                        reply,
                    };
                }
                #[cfg(feature = "desktop")]
                if let Err(error) = source.verify_edit_target() {
                    return Event::ProjectFilesSaved {
                        target,
                        saved: Vec::new(),
                        result: Err(error),
                        reply,
                    };
                }
            }
            let mut saved = Vec::new();
            let result = verify_file_target(&target, changes.as_deref()).and_then(|()| {
                saves.into_iter().try_for_each(|save| {
                    let version = save.write(&target.root)?;
                    saved.push((save, version));
                    Ok(())
                })
            });
            Event::ProjectFilesSaved {
                target,
                saved,
                result,
                reply,
            }
        });
        receiver
    }

    fn mutate_project_entry(
        &mut self,
        busy: &'static str,
        operation: impl FnOnce(&Path) -> Result<ProjectFileMutation, String> + Send + 'static,
    ) {
        let Some(target) = self.current_target() else {
            return;
        };
        if self.writing(target.id) {
            self.message = Some(busy.to_owned());
            return;
        }
        let changes = self.daily.changes.clone();
        self.runtime.file_io.run(move || {
            let result = verify_file_target(&target, changes.as_deref())
                .and_then(|()| operation(&target.root));
            Event::ProjectFileMutated { target, result }
        });
    }

    pub(super) fn create_project_file(&mut self, path: PathBuf) {
        self.mutate_project_entry(tr!(WORKSPACE_BUSY_NEW_FILE), move |root| {
            project_files::create_file(root, &path)?;
            Ok(ProjectFileMutation::CreatedFile(path))
        });
    }

    pub(super) fn create_project_dir(&mut self, path: PathBuf) {
        self.mutate_project_entry(tr!(WORKSPACE_BUSY_NEW_FOLDER), move |root| {
            project_files::create_dir(root, &path)?;
            Ok(ProjectFileMutation::CreatedDir(path))
        });
    }

    pub(super) fn rename_project_entry(&mut self, from: PathBuf, to: PathBuf) {
        self.mutate_project_entry(tr!(WORKSPACE_BUSY_RENAME), move |root| {
            project_files::rename_entry(root, &from, &to)?;
            Ok(ProjectFileMutation::Renamed { from, to })
        });
    }

    pub(super) fn delete_project_entry(&mut self, path: PathBuf) {
        self.mutate_project_entry(tr!(WORKSPACE_BUSY_DELETE), move |root| {
            project_files::delete_entry(root, &path)?;
            Ok(ProjectFileMutation::Deleted(path))
        });
    }

    pub(super) fn apply_project_file_loaded(
        &mut self,
        mut path: PathBuf,
        result: Result<EditorFile, String>,
    ) {
        self.project_file_requests.remove(&path);
        let Some(index) = self.open_project_files.iter().position(|f| f.path == path) else {
            return;
        };
        // Only redirect an initial placeholder. Reloading an existing tab must
        // never drop its editor or replace a different tab's unsaved buffer.
        if self.open_project_files[index].content.is_none()
            && let Ok(loaded) = &result
            && loaded.path != path
        {
            if self.active_project_file.as_ref() == Some(&path) {
                self.project_file_redirect = Some((path.clone(), loaded.path.clone()));
                self.active_project_file = Some(loaded.path.clone());
            }
            if self.suspended_project_file.as_ref() == Some(&path) {
                self.suspended_project_file = Some(loaded.path.clone());
            }
            if self.last_pinned_file.as_ref() == Some(&path) {
                self.last_pinned_file = Some(loaded.path.clone());
            }
            let pin = !self.open_project_files[index].preview;
            if let Some(existing) = self
                .open_project_files
                .iter_mut()
                .find(|f| f.path == loaded.path)
            {
                if pin && existing.preview {
                    self.runtime.detail.pin_file_preview();
                    existing.preview = false;
                }
                self.close_project_file(&path);
                return;
            }
            path = loaded.path.clone();
            self.open_project_files[index].path = path.clone();
        }
        let entry = &mut self.open_project_files[index];
        entry.loading = false;
        entry.gutter_diff = Arc::default();
        match result {
            Ok(loaded) => {
                #[cfg(feature = "desktop")]
                {
                    entry.prepared = loaded.prepared;
                }
                entry.content = Some(loaded.content);
                entry.version = loaded.version;
                entry.from_save = false;
                entry.error = None;
                entry.revision = entry.revision.saturating_add(1);
                if entry.version.is_some() && !entry.preview {
                    self.refresh_project_file_gutter(path);
                }
            }
            Err(err) => {
                entry.error = Some(err);
            }
        }
    }

    pub(super) fn apply_project_file_blame_loaded(
        &mut self,
        path: PathBuf,
        result: Result<Vec<BlameLine>, String>,
    ) {
        self.project_blame_requests.remove(&path);
        let Some(entry) = self.open_project_files.iter_mut().find(|f| f.path == path) else {
            return;
        };
        entry.inline_blame_loading = false;
        match result {
            Ok(lines) => {
                entry.inline_blame = Some(Arc::new(lines));
            }
            Err(err) => {
                self.message = Some(tr_format!(WorkspaceDetailsFailedLoadGitBlame, err));
            }
        }
    }

    pub(super) fn apply_project_files_saved(
        &mut self,
        target: WorktreeTarget,
        saved: Vec<(ProjectFileSave, FileVersion)>,
        result: &Result<(), String>,
    ) {
        if self.current_target().as_ref() != Some(&target) {
            if !saved.is_empty() {
                self.start_dirty_check(target.id);
            }
            return;
        }
        if !saved.is_empty() {
            for (ProjectFileSave { path, content, .. }, version) in saved {
                self.project_file_requests.remove(&path);
                if let Some(entry) = self.open_project_files.iter_mut().find(|f| f.path == path) {
                    #[cfg(feature = "desktop")]
                    {
                        entry.prepared = None;
                    }
                    entry.content = Some(ProjectFileContent::Text {
                        total_bytes: content.len() as u64,
                        content,
                        truncated: false,
                        encoding: crate::project_files::TextEncoding::Utf8,
                    });
                    entry.error = None;
                    entry.loading = false;
                    entry.version = Some(version);
                    entry.from_save = true;
                    entry.revision = entry.revision.saturating_add(1);
                }
                self.message = Some(tr_format!(WorkspaceDetailsSavedFile, path = path.display()));
                self.refresh_project_file_gutter(path);
            }
            self.load_project_git_status();
            self.load_working_changes();
        }
        if let Err(err) = result {
            self.message = Some(err.clone());
        }
    }

    pub(super) fn apply_project_file_mutated(
        &mut self,
        target: WorktreeTarget,
        result: Result<ProjectFileMutation, String>,
    ) {
        if self.current_target().as_ref() != Some(&target) {
            if let Err(err) = result {
                self.message = Some(err);
            } else {
                self.start_dirty_check(target.id);
            }
            return;
        }
        match result {
            Ok(ProjectFileMutation::CreatedFile(path)) => {
                // Ensure ancestor dirs are expanded so the newly created file is visible.
                let mut cur = path.parent();
                while let Some(parent) = cur {
                    if !parent.as_os_str().is_empty() {
                        self.expanded_dirs.insert(parent.to_path_buf());
                    }
                    cur = parent.parent();
                }
                self.message = Some(tr_format!(
                    WorkspaceDetailsCreatedFile,
                    path = path.display()
                ));
                self.reload_tree();
                self.load_working_changes();
                // A successful create_new proves this is a different file,
                // even if an old tab or a pending read still owns this path.
                self.cancel_project_reads(&path);
                if let Some(open) = self.open_project_files.iter_mut().find(|f| f.path == path) {
                    *open = OpenProjectFile::placeholder(path.clone(), false);
                }
                self.open_project_file(path, OpenMode::Edit);
            }
            Ok(ProjectFileMutation::CreatedDir(path)) => {
                let mut cur = Some(path.as_path());
                while let Some(dir) = cur {
                    if !dir.as_os_str().is_empty() {
                        self.expanded_dirs.insert(dir.to_path_buf());
                    }
                    cur = dir.parent();
                }
                self.message = Some(tr_format!(
                    WorkspaceDetailsCreatedFolder,
                    path = path.display()
                ));
                self.reload_tree();
                self.load_working_changes();
            }
            Ok(ProjectFileMutation::Renamed { from, to }) => {
                self.rename_project_tabs(&target.root, &from, &to);
                for active in self
                    .active_project_file
                    .iter_mut()
                    .chain(&mut self.suspended_project_file)
                    .chain(&mut self.last_pinned_file)
                {
                    if let Some(path) = project_files::renamed_path(active, &from, &to) {
                        *active = path;
                    }
                }
                self.expanded_dirs = std::mem::take(&mut self.expanded_dirs)
                    .into_iter()
                    .map(|p| project_files::renamed_path(&p, &from, &to).unwrap_or(p))
                    .collect();
                self.message = Some(tr_format!(
                    WorkspaceDetailsRenamed,
                    from = from.display(),
                    to = to.display()
                ));
                self.reload_tree();
                self.load_working_changes();
            }
            Ok(ProjectFileMutation::Deleted(path)) => {
                let to_close: Vec<PathBuf> = self
                    .open_project_files
                    .iter()
                    .filter(|f| f.path == path || f.path.starts_with(&path))
                    .map(|f| f.path.clone())
                    .collect();
                for p in to_close {
                    self.close_project_file(&p);
                }
                self.message = Some(tr_format!(WorkspaceDetailsDeleted, path = path.display()));
                self.reload_tree();
                self.load_working_changes();
            }
            Err(err) => {
                self.message = Some(err);
            }
        }
    }

    fn rename_project_tabs(&mut self, root: &Path, from: &Path, to: &Path) {
        let encoding_moves: Vec<_> = self
            .project_file_encodings
            .iter()
            .filter_map(|(path, encoding)| {
                project_files::renamed_path(path, from, to)
                    .map(|next| (path.clone(), next, *encoding))
            })
            .collect();
        for (old, next, encoding) in encoding_moves {
            self.project_file_encodings.remove(&old);
            self.project_file_encodings.insert(next, encoding);
        }
        for i in 0..self.open_project_files.len() {
            let open = &self.open_project_files[i];
            let Some(path) = project_files::renamed_path(&open.path, from, to) else {
                continue;
            };
            let old = open.path.clone();
            let reload = open.loading
                || open.error.is_some()
                || self.project_file_requests.contains_key(&old);
            #[cfg(feature = "desktop")]
            let reload = reload
                || crate::image_diff::supported(&old)
                || crate::image_diff::supported(&path)
                || crate::spreadsheet::supported(&old)
                || crate::spreadsheet::supported(&path);
            self.cancel_project_reads(&old);
            let open = &mut self.open_project_files[i];
            let blame = open.inline_blame_loading || open.inline_blame.is_some();
            if reload {
                let revision = open.revision;
                *open = OpenProjectFile::placeholder(path.clone(), open.preview);
                open.revision = revision;
                open.loading = true;
                self.queue_project_file(root.to_owned(), path, true);
            } else {
                open.path = path.clone();
                open.inline_blame = None;
                open.inline_blame_loading = false;
                open.gutter_diff = Arc::default();
                if open.version.is_some() && !open.preview {
                    self.refresh_project_file_gutter(path.clone());
                }
                if blame {
                    self.load_project_file_blame(path);
                }
            }
        }
    }

    pub(super) fn toggle_dir(&mut self, path: &Path) {
        if !self.tree.iter().any(|r| r.is_dir && r.path == path) {
            return;
        }
        if !self.expanded_dirs.remove(path) {
            self.expanded_dirs.insert(path.into());
            self.load_dir(path.to_owned());
        } else {
            self.dir_requests.retain(|p, _| !p.starts_with(path));
            self.dirs.retain(|p, _| !p.starts_with(path));
            self.tree_loading = !self.dir_requests.is_empty();
        }
        self.rebuild_tree();
    }

    pub(super) fn expand_project_dir(&mut self, path: &Path) {
        if !self.dirs.contains_key(Path::new("")) {
            self.load_dir(PathBuf::new());
        }
        let mut chain = Vec::new();
        let mut cur = PathBuf::new();
        for comp in path.components() {
            if let std::path::Component::Normal(part) = comp {
                cur.push(part);
                chain.push(cur.clone());
            }
        }
        for dir in chain {
            self.expanded_dirs.insert(dir.clone());
            if !self.dirs.contains_key(&dir) {
                self.load_dir(dir);
            }
        }
        self.rebuild_tree();
    }

    pub(super) fn apply_directory(
        &mut self,
        path: PathBuf,
        result: Result<Vec<ProjectEntry>, String>,
    ) {
        self.dir_requests.remove(&path);
        self.tree_loading = !self.dir_requests.is_empty();
        match result {
            Ok(entries) => {
                let next: Vec<_> = entries
                    .iter()
                    .filter(|e| e.is_dir && self.expanded_dirs.contains(&e.path))
                    .map(|e| e.path.clone())
                    .collect();
                self.dirs.insert(path, entries);
                for dir in next {
                    if !self.dirs.contains_key(&dir) {
                        self.load_dir(dir);
                    }
                }
            }
            Err(e) => {
                self.expanded_dirs.remove(&path);
                self.message = Some(e);
            }
        }
        self.rebuild_tree();
    }

    fn rebuild_tree(&mut self) {
        self.tree = flatten_tree(&self.dirs, &self.expanded_dirs);
        self.tree_version = self.tree_version.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(ch: char) -> Commit {
        Commit {
            oid: ch.to_string().repeat(40),
            parents: Vec::new(),
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            date: String::new(),
            timestamp: None,
            refs: Vec::new(),
        }
    }

    #[test]
    fn recovery_history_checks_the_verified_tip_in_either_completion_order() {
        use crate::worktree::{SyncStatus, UpstreamStatus};
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("registry.sqlite3"));
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: temp.path().join("absent"),
            path_revision: 1,
        };
        ws.selected = Some(target.id);
        let mut tip = commit('b');
        tip.refs.push(CommitRef {
            name: "main".into(),
            kind: CommitRefKind::Head,
        });
        let page = Page::new(vec![tip.clone()]);
        for (index, (early, branch, oid)) in [
            (true, "main", 'a'),
            (false, "other", 'b'),
            (true, "main", 'b'),
            (false, "main", 'b'),
        ]
        .into_iter()
        .enumerate()
        {
            let t = WorktreeTarget {
                path_revision: index as u64 + 1,
                ..target.clone()
            };
            ws.repos = vec![RepoRow::test_with_status(
                t.clone(),
                SyncStatus::WorktreeUnavailable {
                    reason: "rebuilding".into(),
                },
            )];
            ws.suspend_checkout();
            ws.prepare_recovery_history(&t);
            let request = ws.browse.recovery.as_ref().unwrap().request;
            if early {
                assert!(!ws.apply_to_view(Update(Event::RecoveryHistory(
                    request,
                    Ok(Some(page.clone()))
                ))));
            }
            assert!(ws.commits.is_empty());
            ws.repos[0] = RepoRow::test_with_status(
                t,
                SyncStatus::Branch {
                    branch_ref: format!("refs/heads/{branch}").into(),
                    head_oid: commit(oid).oid,
                    upstream: UpstreamStatus::NotConfigured,
                },
            );
            ws.start_tab_history();
            if !early {
                assert!(ws.history_loading && ws.commits.is_empty());
                ws.apply(Update(Event::RecoveryHistory(
                    request,
                    Ok(Some(page.clone())),
                )));
            }
            if branch == "main" && oid == 'b' {
                assert!(Arc::ptr_eq(&ws.commits, &page.commits));
                assert!(!ws.history_loading);
            } else {
                assert!(ws.history_loading && ws.commits.is_empty());
                assert_ne!(ws.history_request, request);
            }
        }
    }

    #[test]
    fn recovery_history_error_cannot_leave_an_adopted_request_waiting() {
        use crate::worktree::SyncStatus;
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("registry.sqlite3"));
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: temp.path().join("absent"),
            path_revision: 1,
        };
        ws.selected = Some(target.id);
        for early in [true, false] {
            ws.repos = vec![RepoRow::test_with_status(
                target.clone(),
                SyncStatus::WorktreeUnavailable {
                    reason: "rebuilding".into(),
                },
            )];
            ws.suspend_checkout();
            ws.prepare_recovery_history(&target);
            let tag = ws.browse.recovery.as_ref().unwrap().request;
            let failure = || Update(Event::RecoveryHistory(tag, Err("timeout".into())));
            if early {
                assert!(!ws.apply_to_view(failure()));
                assert!(ws.browse.recovery.is_none());
            }
            ws.repos[0] = RepoRow::test_with_status(
                target.clone(),
                SyncStatus::DetachedHead {
                    head_oid: commit('a').oid,
                },
            );
            ws.start_tab_history();
            if early {
                assert_ne!(ws.history_request, tag);
                assert!(ws.history_loading);
            } else {
                assert_eq!(ws.history_request, tag);
                assert!(ws.apply_to_view(failure()));
                assert!(!ws.history_loading && ws.history_failed);
            }
        }
    }

    #[test]
    fn pressed_history_is_invisible_until_the_matching_tab_opens() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let target = |n| WorktreeTarget {
            id: WorktreeId::new(n).unwrap(),
            root: temp.path().join(n.to_string()),
            path_revision: 1,
        };
        let (a, b, c) = (target(1), target(2), target(3));
        ws.repos = vec![
            RepoRow::new(a.clone()),
            RepoRow::new(b.clone()),
            RepoRow::new(c.clone()),
        ];
        ws.selected = Some(a.id);
        ws.apply_history(Ok(Page::new(vec![commit('a')])));
        let page_a = ws.commits.clone();

        ws.prepare_tab_history(b.id);
        let tag = ws.browse.press.as_ref().unwrap().request;
        let page_b = Page::new(vec![commit('b')]);
        assert!(!ws.apply_to_view(Update(Event::History(tag, Ok(page_b.clone())))));
        assert_eq!(ws.selected, Some(a.id));
        assert!(Arc::ptr_eq(&ws.commits, &page_a));
        ws.activate_bookmark(
            Some(&b),
            Panel::Repositories,
            HistoryWindow::default(),
            None,
        );
        assert!(Arc::ptr_eq(&ws.commits, &page_b.commits));
        assert!(!ws.history_loading);

        // A warm page still needs its regular activation check, not a press read.
        ws.prepare_tab_history(a.id);
        assert!(ws.browse.press.is_none());
        ws.dispatch(Action::Select(a.id));
        assert!(Arc::ptr_eq(&ws.commits, &page_a) && ws.history_loading);

        // An early release uses the same request. A later switch supersedes it.
        ws.prepare_tab_history(c.id);
        let tag = ws.browse.press.as_ref().unwrap().request;
        ws.dispatch(Action::Select(c.id));
        assert_eq!(ws.history_request, tag);
        assert!(ws.commits.is_empty() && ws.history_loading);
        ws.dispatch(Action::Select(b.id));
        assert!(!ws.apply_to_view(Update(Event::History(
            tag,
            Ok(Page::new(vec![commit('c')]))
        ))));
        assert!(Arc::ptr_eq(&ws.commits, &page_b.commits));
    }

    #[test]
    fn pressed_history_expires_and_cannot_cross_paths_or_filters() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        let mut target = WorktreeTarget {
            id,
            root: temp.path().join("repo"),
            path_revision: 1,
        };
        ws.repos.push(RepoRow::new(target.clone()));
        for case in ["expired", "filter", "path", "error"] {
            ws.prepare_tab_history(id);
            let press = ws.browse.press.as_mut().unwrap();
            let tag = press.request;
            let mut window = HistoryWindow::default();
            match case {
                "expired" => press.started -= Duration::from_secs(2),
                "filter" => window.filter = None,
                "path" => {
                    target.path_revision += 1;
                    ws.repos[0] = RepoRow::new(target.clone());
                }
                _ => {}
            }
            let result = if case == "error" {
                Err("unavailable".to_owned())
            } else {
                Ok(Page::new(vec![commit('a')]))
            };
            assert!(!ws.apply_to_view(Update(Event::History(tag, result))));
            ws.activate_bookmark(Some(&target), Panel::Repositories, window, None);
            assert_ne!(ws.history_request, tag);
            assert!(ws.commits.is_empty() && ws.history_loading && !ws.history_failed);
            ws.activate_bookmark(None, Panel::Repositories, HistoryWindow::default(), None);
        }
    }

    #[test]
    fn containing_refs_retry_is_scoped_and_empty_is_a_successful_result() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        ws.apply_history(Ok(Page::new(vec![commit('a'), commit('b')])));
        ws.dispatch(Action::SelectCommit(commit('a').oid));
        let first = ws.commit_refs_request;
        ws.apply_commit_refs(Err("unavailable".into()));
        assert_eq!(ws.commit_refs_error.as_deref(), Some("unavailable"));
        assert!(!ws.commit_refs_pending && !ws.commit_refs_loading);
        ws.retry_commit_refs();
        let retry = ws.commit_refs_request;
        assert_ne!(first, retry);
        assert!(ws.commit_refs_pending && ws.commit_refs_loading && ws.commit_refs_error.is_none());
        ws.retry_commit_refs();
        assert_eq!(retry, ws.commit_refs_request);
        assert!(!ws.apply_to_view(Update(Event::CommitRefs(first, Err("stale".into())))));
        ws.dispatch(Action::SelectCommit(commit('b').oid));
        assert!(!ws.apply_to_view(Update(Event::CommitRefs(retry, Err("stale".into())))));
        ws.apply_commit_refs(Ok(vec![]));
        assert!(ws.selected_commit_refs.is_empty());
        assert!(
            !ws.commit_refs_pending && !ws.commit_refs_loading && ws.commit_refs_error.is_none()
        );
        let current = ws.commit_refs_request;
        ws.retry_commit_refs();
        assert_eq!(current, ws.commit_refs_request);
    }

    #[test]
    fn history_retry_distinguishes_failure_from_empty_and_ignores_stale_results() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        ws.apply_history(Err("offline".into()));
        assert!(ws.history_failed);
        let previous = ws.history_request;
        ws.dispatch(Action::RetryHistory);
        assert!(ws.history_loading && !ws.history_failed);
        let round = ws.history_request;
        ws.dispatch(Action::RetryHistory);
        assert_eq!(ws.history_request, round);
        assert!(!ws.apply_to_view(Update(Event::History(previous, Err("late".into())))));
        ws.apply_history(Ok(Page::new(vec![])));
        assert!(!ws.history_failed && !ws.history_loading && ws.commits.is_empty());
    }

    #[test]
    fn first_parent_keeps_the_old_page_until_ready_and_separates_cached_walks() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        let target = ws.browse_target().unwrap();
        let filter = ws.branch_filter.clone();
        ws.apply_history(Ok(Page::new(vec![commit('a'), commit('b')])));
        let original = ws.commits.clone();
        let selected = ws.selected_commit.clone();
        ws.dispatch(Action::SetFirstParent(true));
        let stale = ws.history_request;
        assert!(ws.history_loading && !ws.displayed_first_parent);
        assert!(Arc::ptr_eq(&ws.commits, &original));
        ws.dispatch(Action::SetFirstParent(false));
        assert!(!ws.history_loading && !ws.history_failed);
        assert!(Arc::ptr_eq(&ws.commits, &original));
        ws.dispatch(Action::SetFirstParent(true));
        assert!(!ws.apply_to_view(Update(Event::History(
            stale,
            Ok(Page::new(vec![commit('c')]))
        ))));
        assert!(Arc::ptr_eq(&ws.commits, &original));
        ws.apply_history(Err("offline".into()));
        assert!(ws.history_failed && !ws.displayed_first_parent);
        assert!(Arc::ptr_eq(&ws.commits, &original));
        assert_eq!(ws.selected_commit, selected);
        ws.dispatch(Action::RetryHistory);
        ws.apply_history(Ok(Page::new(vec![commit('a')])));
        assert!(ws.displayed_first_parent);
        assert_eq!(ws.selected_commit, selected);
        assert_eq!(
            ws.browse
                .page(&target, &filter, true)
                .unwrap()
                .commits
                .len(),
            1
        );
        assert_eq!(
            ws.browse
                .page(&target, &filter, false)
                .unwrap()
                .commits
                .len(),
            2
        );
    }

    #[test]
    fn a_hidden_selection_returns_unless_the_user_picks_another_row() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        let commit = |ch: char| Commit {
            oid: ch.to_string().repeat(40),
            parents: Vec::new(),
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            date: String::new(),
            timestamp: None,
            refs: Vec::new(),
        };
        let all = || Page::new(vec![commit('a'), commit('b'), commit('c'), commit('d')]);
        let filtered = || {
            let mut p = Page::new(vec![commit('a'), commit('b'), commit('d')]);
            p.replacement = Some((commit('c').oid, commit('b').oid));
            p
        };
        ws.apply_history(Ok(all()));
        ws.dispatch(Action::SelectCommit(commit('c').oid));
        ws.dispatch(Action::SetFirstParent(true));
        ws.apply_history(Ok(filtered()));
        assert_eq!(ws.selected_commit, Some(commit('b').oid));
        assert!(ws.linear_history());
        ws.dispatch(Action::SetFirstParent(false));
        ws.apply_history(Ok(all()));
        assert_eq!(ws.selected_commit, Some(commit('c').oid));
        ws.dispatch(Action::SetFirstParent(true));
        ws.apply_history(Ok(filtered()));
        ws.dispatch(Action::SelectCommit(commit('d').oid));
        ws.dispatch(Action::SetFirstParent(false));
        ws.apply_history(Ok(all()));
        assert_eq!(ws.selected_commit, Some(commit('d').oid));
        assert!(!ws.linear_history());
    }

    #[test]
    fn selecting_a_different_commit_cancels_a_late_file_location() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        let commit = |ch: char| Commit {
            oid: ch.to_string().repeat(40),
            parents: Vec::new(),
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            date: String::new(),
            timestamp: None,
            refs: Vec::new(),
        };
        ws.apply_history(Ok(Page::new(vec![commit('a'), commit('b')])));
        ws.locate_commit(&commit('c').oid);
        let stale = ws.history_request;
        ws.dispatch(Action::SelectCommit(commit('b').oid));
        assert!(!ws.history_loading);
        assert!(ws.locating_commit().is_none());
        assert!(!ws.apply_to_view(Update(Event::History(
            stale,
            Ok(Page::new(vec![commit('c')]))
        ))));
        assert_eq!(ws.selected_commit, Some(commit('b').oid));
        assert_eq!(ws.commits.len(), 2);
    }

    #[test]
    fn a_warm_history_selection_supersedes_an_unsubmitted_cold_patch() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        ws.selected_commit = Some("a".repeat(40));
        ws.diff_full_context = true;
        ws.changes = Arc::new(
            ["a.rs", "b.rs", "c.rs"]
                .into_iter()
                .map(|name| ChangedFile {
                    path: name.into(),
                    status: "M".into(),
                    previous_path: None,
                })
                .collect(),
        );
        let a = ws.prepare_history_file(None, 0, Path::new("a.rs")).unwrap();
        ws.apply(Update(Event::Patch(
            a.tag,
            Ok("x".repeat(300 * 1024).into()),
        )));
        let raw = ws.diff.clone().unwrap();
        let mut pending = None;
        for i in 0..60 {
            let index = i % 2 + 1;
            let path = ws.changes[index].path.clone();
            pending = ws.prepare_history_file(None, index, &path);
            assert_eq!(pending.as_ref().unwrap().tag, ws.patch_request());
            assert!(ws.diff_loading);
        }
        assert!(
            ws.prepare_history_file(None, 0, Path::new("a.rs"))
                .is_none()
        );
        let stale = pending.unwrap();
        let tag = stale.tag;
        ws.read_history_patch(stale);
        assert!(!ws.apply_to_view(Update(Event::Patch(tag, Err("stale".into())))));
        assert!(!ws.diff_loading && ws.diff_error.is_none());
        assert!(Arc::ptr_eq(ws.diff.as_ref().unwrap(), &raw));
        ws.diff_ignore_whitespace = true;
        assert!(
            ws.prepare_history_file(None, 0, Path::new("a.rs"))
                .is_some()
        );
        ws.close_diff();
    }

    #[test]
    fn indexed_history_selection_rejects_wrong_groups_and_late_failures() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: temp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        ws.selected_commit = Some("d".repeat(40));
        let path = Path::new("src/file.rs");
        let change = ChangedFile {
            path: path.into(),
            previous_path: None,
            status: "M".into(),
        };
        ws.changes = Arc::new(vec![change.clone()]);
        ws.parent_changes = Arc::new(
            ["a", "b"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| ParentChangesGroup {
                    parent_oid: name.repeat(40),
                    parent_index: i + 1,
                    files: vec![change.clone()],
                })
                .collect(),
        );
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let initial = ws.patch_request();
        ws.select_indexed_file(0, Path::new("file.rs"));
        ws.select_indexed_parent_file(1, &a, 0, path);
        ws.select_indexed_parent_file(0, &a, 2, path);
        assert_eq!(ws.patch_request(), initial);
        ws.select_indexed_parent_file(0, &a, 0, path);
        let old = ws.patch_request();
        ws.select_indexed_parent_file(1, &b, 0, path);
        let current = ws.patch_request();
        assert_ne!(old, current);
        assert_eq!(ws.selected_file_parent.as_ref(), Some(&b));
        ws.apply(Update(Event::Patch(old, Err("obsolete".into()))));
        assert!(ws.diff_loading && ws.diff_error.is_none());
        ws.apply(Update(Event::Patch(current, Err("read failed".into()))));
        assert!(!ws.diff_loading && ws.diff.is_none());
        assert_eq!(ws.diff_error.as_deref(), Some("read failed"));
        ws.select_indexed_parent_file(1, &b, 0, path);
        assert!(ws.diff_error.is_none() && ws.diff_loading);
        ws.apply(Update(Event::Patch(
            ws.patch_request(),
            Ok(String::new().into()),
        )));
        assert_eq!(ws.diff.as_deref().map(|s| &**s), Some(""));
        assert_eq!(ws.diff_error, None);
        ws.select_indexed_file(0, path);
        assert!(ws.selected_file_parent.is_none() && ws.diff_loading);
        ws.close_diff();
        assert!(ws.diff_error.is_none() && ws.diff.is_none() && !ws.diff_loading);
    }

    #[test]
    fn a_late_patch_completion_does_not_restore_the_previous_worktree_diff() {
        let temp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(temp.path().join("workspace.sqlite3"));
        let first = WorktreeId::new(1).unwrap();
        let second = WorktreeId::new(2).unwrap();
        for (id, name) in [(first, "first"), (second, "second")] {
            ws.repos.push(RepoRow::new(WorktreeTarget {
                id,
                root: temp.path().join(name),
                path_revision: 1,
            }));
        }

        ws.selected = Some(first);
        ws.selected_file = Some("README.md".into());
        ws.diff_loading = true;
        let old_request = ws.next_id();
        ws.patch_request = old_request;

        ws.dispatch(Action::Select(second));
        ws.apply(Update(Event::Patch(old_request, Ok("old patch".into()))));

        assert_eq!(ws.selected, Some(second));
        assert!(!ws.diff_loading);
        assert!(ws.selected_file.is_none());
        assert!(ws.diff.is_none());
    }
}
