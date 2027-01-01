mod address_push;
use super::runtime::ReadKey;
use crate::tr;
use crate::tr_format;
pub use address_push::{AddressReport, AddressResult};
use std::{
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::SystemTime,
};

use super::{Event, Panel, Workspace, browse_cache::Recent, runtime::LatestRead};
use crate::git::{FetchOutcome, LocalChangesCount};
use crate::{
    branch_ops::{
        self, BranchSnapshot, IncomingCommits, IncomingRange, PullStrategy, PushOptions,
        RemoteOperation, RemoteOutcome, RemotePreview,
    },
    staging::{
        self, ChangeDiff, ChangesSnapshot, CommitOptions, CommitPreview, CommitScope,
        CommitSelection, DiffSide,
    },
    worktree::{WorktreeId, WorktreeTarget},
};

#[derive(Clone, Debug)]
pub enum DailyAction {
    ReloadChanges,
    OpenChange {
        snapshot: Arc<ChangesSnapshot>,
        side: DiffSide,
        path: PathBuf,
    },
    CloseChange,
    SetDiffFullContext(bool),
    UpdateIndex {
        diff: Arc<ChangeDiff>,
        hunks: Vec<usize>,
    },
    BatchStage {
        snapshot: Arc<ChangesSnapshot>,
        paths: Vec<PathBuf>,
    },
    BatchUnstage {
        snapshot: Arc<ChangesSnapshot>,
        paths: Vec<PathBuf>,
    },
    AddToGitignore {
        target: WorktreeTarget,
        paths: Vec<PathBuf>,
    },
    QuickCommit {
        snapshot: Arc<ChangesSnapshot>,
        scope: CommitScope,
        message: String,
        options: CommitOptions,
    },
    PrepareCommit {
        snapshot: Arc<ChangesSnapshot>,
        diff: Option<Arc<ChangeDiff>>,
        hunks: Vec<usize>,
        message: String,
    },
    PrepareCheckedCommit {
        snapshot: Arc<ChangesSnapshot>,
        include_full: Vec<PathBuf>,
        include_staged_only: Vec<PathBuf>,
        message: String,
    },
    ConfirmCommit {
        id: u64,
        options: CommitOptions,
    },
    LoadBranches,
    SwitchBranch {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
    },
    CreateBranch {
        snapshot: Arc<BranchSnapshot>,
        name: String,
        checkout: bool,
    },
    PrepareDirect {
        summary: Arc<branch_ops::sync::BranchSummary>,
        branch_ref: Option<OsString>,
        kind: RemoteOperation,
    },
    PrepareSidebarPull(Box<super::SidebarPull>),
    PrepareBranchSync {
        summary: Arc<branch_ops::sync::BranchSummary>,
        index: usize,
        kind: RemoteOperation,
    },
    /// List what a branch is missing, even if it cannot be updated from here.
    RetrySyncCommits,
    ReadSyncCommits {
        kind: RemoteOperation,
        summary: Arc<branch_ops::sync::BranchSummary>,
        index: usize,
    },
    PrepareRemote {
        target: WorktreeTarget,
        kind: RemoteOperation,
        branch_ref: Option<OsString>,
    },
    PreparePush {
        target: WorktreeTarget,
        branch_ref: Option<OsString>,
        remote: Option<String>,
        up_to_oid: Option<String>,
    },
    Confirm(u64),
    ConfirmAddresses {
        id: u64,
        indices: Vec<usize>,
    },
    ConfirmRemote {
        id: u64,
        pull: PullStrategy,
        push: PushOptions,
    },
    CancelReview,
}

#[derive(Clone, Debug)]
pub struct DailyReview {
    pub id: u64,
    pub kind: ReviewKind,
}

#[derive(Clone, Debug)]
pub enum ReviewKind {
    Commit {
        preview: Arc<CommitPreview>,
        message: String,
        scope: String,
    },
    Remote(Arc<RemotePreview>),
}

#[derive(Clone, Debug)]
pub struct CommitReceipt {
    pub id: u64,
    pub worktree: WorktreeTarget,
    pub message: String,
    pub oid: String,
}

type WorkingKey = (DiffSide, PathBuf, crate::history::DiffQueryOptions);

/// The commit list of one Pull review. It never decides whether a Pull can run.
#[derive(Clone, Copy, Debug)]
pub enum Incoming<'a> {
    Loading,
    /// There is no local tracking ref to compare with.
    Unavailable,
    Failed(&'a str),
    Ready(&'a Arc<IncomingCommits>),
}

pub(super) struct WorkingDisplay {
    snapshot: Arc<ChangesSnapshot>,
    summary: LocalChangesCount,
    selection: Option<(DiffSide, PathBuf)>,
    preview: Option<Arc<ChangeDiff>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PanelRead {
    Branches,
    Changes,
    WorkingDiff,
    Worktrees,
}

#[derive(Default)]
pub struct DailyState {
    // Never returned as `changes`: cached rows cannot be used for a write.
    display: Option<Arc<ChangesSnapshot>>,
    pub changes: Option<Arc<ChangesSnapshot>>,
    pub changes_summary: LocalChangesCount,
    pub selection: Option<(DiffSide, PathBuf)>,
    pub diff: Option<Arc<ChangeDiff>>,
    // A cached preview is never an execution capability. Only diff may be
    // passed to a staging / partial commit action after fresh validation.
    preview: Option<Arc<ChangeDiff>>,
    previews: Recent<WorkingKey, Arc<ChangeDiff>, 12>,
    preview_read: LatestRead,
    pending_key: Option<WorkingKey>,
    pub diff_full_context: bool,
    pub diff_ignore_whitespace: bool,
    pub branches: Option<Arc<BranchSnapshot>>,
    pub changes_loading: bool,
    pub diff_loading: bool,
    pub branches_loading: bool,
    /// Consumed after the branch reload. Switching worktrees resets this with DailyState.
    pub recheck_tags_after_fetch: bool,
    pub preparing: bool,
    pub review: Option<DailyReview>,
    pub error: Option<String>,
    read_error: Option<PanelRead>,
    pub notice: Option<String>,
    pub(super) changes_request: u64,
    // A background prefetch must still yield to the first foreground request.
    panel_read_in_flight: bool,
    diff_request: u64,
    branch_request: u64,
    branch_stamp: Option<super::refresh::RefStamp>,
    branch_checked: Option<std::time::Instant>,
    pub push_targets: Option<Arc<branch_ops::PushTargets>>,
    review_request: u64,
    direct_summary: Option<Arc<branch_ops::sync::BranchSummary>>,
    review_read: LatestRead,
    incoming: Recent<IncomingRange, Arc<IncomingCommits>, 8>,
    incoming_request: Option<IncomingRange>,
    incoming_error: Option<(IncomingRange, String)>,
    incoming_read: LatestRead,
}

impl DailyState {
    pub fn branch_read_failed(&self) -> bool {
        self.branch_request != 0 && !self.branches_loading && self.branches.is_none()
    }

    pub fn display_changes(&self) -> Option<&Arc<ChangesSnapshot>> {
        self.changes.as_ref().or(self.display.as_ref())
    }
    pub fn awaiting_validation(&self) -> bool {
        self.display.is_some()
    }
    pub fn display_diff(&self) -> Option<&Arc<ChangeDiff>> {
        self.diff.as_ref().or(self.preview.as_ref())
    }
    pub fn direct_request(&self) -> Option<u64> {
        self.direct_summary.as_ref().map(|_| self.review_request)
    }

    pub fn preview_request(&self) -> u64 {
        self.diff_request
    }

    /// Whether closing a review has work or a result to discard.
    pub fn has_review(&self) -> bool {
        self.preparing
            || self.review.is_some()
            || self.incoming_request.is_some()
            || self.push_targets.is_some()
    }

    /// The list for one Pull preview. `None` means that it was never requested.
    pub fn incoming(&self, preview: &RemotePreview) -> Option<Incoming<'_>> {
        match preview.incoming_range() {
            Some(range) => self.incoming_range(&range),
            None => Some(Incoming::Unavailable),
        }
    }

    pub fn incoming_range(&self, range: &IncomingRange) -> Option<Incoming<'_>> {
        if let Some(commits) = self.incoming.peek(range) {
            return Some(Incoming::Ready(commits));
        }
        match &self.incoming_error {
            Some((failed, reason)) if failed == range => Some(Incoming::Failed(reason)),
            _ => (self.incoming_request.as_ref() == Some(range)).then_some(Incoming::Loading),
        }
    }

    /// Keep the single displayed snapshot while leaving Commit, including
    /// when a previous return is still validating it. Neither a late worker
    /// nor a cached Arc may authorize an operation after the switch.
    pub(super) fn suspend_diff(&mut self) {
        let shown = self.diff.take().or_else(|| self.preview.take());
        self.cancel_diff();
        self.preview = shown;
    }

    pub(super) fn refreshing_commit_panel(&self) -> bool {
        self.changes_loading && self.panel_read_in_flight
    }

    pub(super) fn cancel_diff(&mut self) {
        self.preview_read.cancel();
        self.pending_key = None;
        self.preview = None;
        self.diff_loading = false;
        self.diff_request = 0;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteKind {
    Pull,
    Push,
    Commit,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveWrite {
    pub kind: WriteKind,
    pub label: String,
    pub progress: Option<String>,
    pub percent: Option<u8>,
}

pub(super) struct WriteRecord {
    pub(super) target: WorktreeTarget,
    serial: u64,
    active: ActiveWrite,
    addresses: Option<Arc<AddressReport>>,
    // A pending operation has no result. Keep its final feedback with the originating worktree.
    result: Option<Result<String, String>>,
}

impl WriteRecord {
    pub(super) fn running(&self) -> bool {
        self.result.is_none()
    }
}

pub(super) enum Effect {
    AddressResults(Vec<branch_ops::AddressStatus>),
    IndexChanged(String),
    MergeReview {
        status: Box<crate::merge_ops::MergeStatus>,
        message: String,
    },
    FileRestored {
        path: PathBuf,
        message: String,
    },
    Changed(String),
    TagPushed {
        message: String,
        remote: String,
        name: String,
    },
    Conflicted(String),
    Pulled {
        branch_name: String,
        is_current_branch: bool,
        head: Result<String, String>,
        conflict: Option<PullStrategy>,
        fetched: Option<FetchOutcome>,
        at: SystemTime,
    },
    Committed {
        message: String,
        oid: String,
    },
}

pub(super) enum DailyEvent {
    Changes(
        u64,
        Result<(Arc<ChangesSnapshot>, LocalChangesCount), String>,
    ),
    Diff(u64, Result<Arc<ChangeDiff>, String>),
    Branches(
        u64,
        Option<super::refresh::RefStamp>,
        Result<Arc<BranchSnapshot>, String>,
    ),
    PushTargets(u64, Arc<branch_ops::PushTargets>),
    Prepared(u64, Result<ReviewKind, String>),
    Incoming(u64, IncomingRange, Result<Arc<IncomingCommits>, String>),
    AddressProgress {
        id: u64,
        worktree_id: WorktreeId,
        index: usize,
        status: branch_ops::AddressStatus,
    },
    Progress {
        serial: u64,
        worktree_id: WorktreeId,
        progress: String,
        percent: Option<u8>,
    },
    Written {
        serial: u64,
        target: WorktreeTarget,
        result: Result<Effect, String>,
    },
}

fn event(result: DailyEvent) -> Event {
    Event::Daily(Box::new(result))
}

fn same<T>(held: &Option<Arc<T>>, supplied: &Arc<T>) -> bool {
    held.as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, supplied))
}

impl Workspace {
    pub fn writing(&self, id: WorktreeId) -> bool {
        self.writes.get(&id).is_some_and(WriteRecord::running)
    }

    pub fn write_serial(&self, target: &WorktreeTarget) -> Option<u64> {
        self.writes
            .get(&target.id)
            .filter(|r| &r.target == target)
            .map(|r| r.serial)
    }

    /// Only the exact operation that was confirmed may update a review window.
    pub fn write_result(
        &self,
        target: &WorktreeTarget,
        serial: u64,
    ) -> Option<&Result<String, String>> {
        self.writes
            .get(&target.id)
            .filter(|r| &r.target == target && r.serial == serial)?
            .result
            .as_ref()
    }

    pub fn active_write(&self, id: WorktreeId) -> Option<&ActiveWrite> {
        self.writes
            .get(&id)
            .filter(|record| record.running())
            .map(|record| &record.active)
    }

    pub(super) fn reset_daily(&mut self) {
        if let Some(snapshot) = self.daily.changes.as_ref()
            && snapshot.staged.len() + snapshot.unstaged.len() <= 512
            && !self.writing(snapshot.worktree.id)
            && !self
                .repo(snapshot.worktree.id)
                .is_some_and(|r| r.target == snapshot.worktree && r.unavailable())
        {
            let preview = self
                .daily
                .display_diff()
                .filter(|d| {
                    d.worktree == snapshot.worktree
                        && d.text.retained_bytes() <= 128 * 1024
                        && d.hunks.len() <= 512
                })
                .cloned();
            self.browse.working.put(
                snapshot.worktree.clone(),
                WorkingDisplay {
                    snapshot: snapshot.clone(),
                    summary: self.daily.changes_summary,
                    selection: self.daily.selection.clone(),
                    preview,
                },
            );
        }
        self.daily = DailyState {
            diff_ignore_whitespace: self.diff_ignore_whitespace,
            ..Default::default()
        };
        if self.panel == Panel::Commit
            && let Some(target) = self.current_target()
            && !self.writing(target.id)
            && let Some(cached) = self.browse.working.get(&target)
        {
            self.daily.display = Some(cached.snapshot.clone());
            self.daily.changes_summary = cached.summary;
            self.daily.selection = cached.selection.clone();
            self.daily.preview = cached
                .preview
                .as_ref()
                .filter(|d| {
                    d.ignore_whitespace == self.daily.diff_ignore_whitespace && !d.full_context
                })
                .cloned();
        }
        if let Some(result) = self
            .selected
            .and_then(|id| self.writes.get(&id))
            .and_then(|w| w.result.as_ref())
        {
            match result {
                Ok(text) => self.daily.notice = Some(text.clone()),
                Err(text) => self.daily.error = Some(text.clone()),
            }
        }
    }

    pub(super) fn clear_daily_message(&mut self) {
        self.message = None;
        self.daily.error = None;
        self.daily.read_error = None;
        self.daily.notice = None;
        self.cherry_pick.error = None;
        self.repo_ops.error = None;
        if let Some(id) = self.selected
            && !self.writing(id)
        {
            self.writes.remove(&id);
        }
    }

    pub(super) fn daily_error(&mut self, error: impl Into<String>) {
        self.daily.read_error = None;
        let error = error.into();
        self.message = Some(error.clone());
        self.daily.error = Some(error);
    }

    /// A background read may replace an earlier read diagnostic, never a
    /// write failure. Only a successful read of the same kind clears it.
    pub(super) fn panel_read_failed(&mut self, source: PanelRead, error: String) {
        if self.daily.error.is_none() || self.daily.read_error.is_some() {
            self.daily_error(error);
            self.daily.read_error = Some(source);
        }
    }

    pub(super) fn panel_read_succeeded(&mut self, source: PanelRead) {
        if self.daily.read_error == Some(source) {
            self.daily.read_error = None;
            // Preserve a newer message from another operation.
            if self.message == self.daily.error {
                self.message = None;
            }
            self.daily.error = None;
        }
    }

    pub(super) fn cancel_review(&mut self) {
        self.daily.review_read.cancel();
        self.daily.incoming_read.cancel();
        self.daily.incoming_request = None;
        self.daily.incoming_error = None;
        self.daily.direct_summary = None;
        self.daily.push_targets = None;
        self.daily.review_request = self.next_id();
        self.daily.preparing = false;
        self.daily.review = None;
    }

    pub(super) fn load_working_changes(&mut self) {
        let Some(target) = self.current_target().filter(|t| !self.writing(t.id)) else {
            return;
        };
        self.daily.previews = Default::default();
        let serial = self.next_id();
        self.daily.changes_request = serial;
        self.daily.panel_read_in_flight = self.panel == Panel::Commit;
        self.latest_working_changes_request
            .store(serial, Ordering::Relaxed);
        self.daily.changes_loading = true;
        let latest = self.latest_working_changes_request.clone();
        let previous = self.daily.display_changes().cloned();
        let pool = if self.panel == Panel::Commit {
            &self.runtime.detail
        } else {
            &self.runtime.prefetch
        };
        pool.read_latest(
            ReadKey::Working,
            latest,
            serial,
            move |error| event(DailyEvent::Changes(serial, Err(error))),
            move || {
                let result = staging::changes(&target).map(|snapshot| {
                    let summary = summarize_changes_snapshot(&snapshot);
                    let shared = previous
                        .filter(|old| **old == snapshot)
                        .unwrap_or_else(|| Arc::new(snapshot));
                    (shared, summary)
                });
                event(DailyEvent::Changes(serial, result))
            },
        );
    }

    fn close_change(&mut self) {
        self.daily.cancel_diff();
        self.daily.selection = None;
        self.daily.diff = None;
    }

    pub(super) fn open_change(
        &mut self,
        snapshot: Arc<ChangesSnapshot>,
        side: DiffSide,
        path: PathBuf,
    ) {
        if !same(&self.daily.changes, &snapshot) || self.panel != Panel::Commit {
            return;
        }
        let files = match side {
            DiffSide::Staged => &snapshot.staged,
            DiffSide::Unstaged => &snapshot.unstaged,
        };
        let Some(file) = files.iter().find(|f| f.path == path).cloned() else {
            self.close_change();
            return;
        };
        let options = crate::history::DiffQueryOptions {
            full_context: self.daily.diff_full_context,
            ignore_whitespace: self.daily.diff_ignore_whitespace,
        };
        let key = (side, path.clone(), options);
        if self.daily.diff_loading && self.daily.pending_key.as_ref() == Some(&key) {
            return;
        }
        let prior = self
            .daily
            .diff
            .take()
            .or_else(|| self.daily.preview.take())
            .filter(|d| d.worktree == snapshot.worktree && d.side == side && d.file == file);
        let cached = self.daily.previews.get(&key).cloned().or_else(|| {
            prior.filter(|d| {
                d.full_context == options.full_context
                    && d.ignore_whitespace == options.ignore_whitespace
            })
        });
        // Keep the last selection replaceable during the debounce window.
        // Sleeping inside a read would occupy an I/O slot even after cancel.
        let delay_ms = if self.daily.diff_loading && cached.is_some() {
            15
        } else {
            5
        };
        let not_before = std::time::Instant::now() + std::time::Duration::from_millis(delay_ms);
        self.daily.preview = cached.clone();
        self.daily.pending_key = Some(key);
        self.daily.selection = Some((side, path));
        self.daily.diff_loading = true;
        let serial = self.next_id();
        self.daily.diff_request = serial;
        let current = self.daily.preview_read.start();
        self.runtime.detail.replace_read_after(
            ReadKey::WorkingDiff,
            Some(not_before),
            current.clone(),
            move |error| event(DailyEvent::Diff(serial, Err(error))),
            move || {
                if !current() {
                    return Event::Noop;
                }
                let result = staging::preview_if_current(&snapshot, side, &file, options, &current)
                    .map(|diff| {
                        cached
                            .filter(|old| **old == diff)
                            .unwrap_or_else(|| Arc::new(diff))
                    });
                if !current() {
                    return Event::Noop;
                }
                event(DailyEvent::Diff(serial, result))
            },
        );
    }

    /// A visible drawer can start the first read, but receiving a failure
    /// must not trigger another read. Explicit refreshes can always retry.
    pub fn ensure_initial_branch_read(&mut self) -> bool {
        if self.daily.branch_request != 0 || self.daily.branches.is_some() {
            return false;
        }
        self.load_branches();
        self.daily.branches_loading
    }

    pub(super) fn load_branches(&mut self) {
        self.read_branches(false);
    }

    fn read_branches(&mut self, check_stamp: bool) {
        if self.active_repo_unavailable() || (check_stamp && self.daily.branches_loading) {
            return;
        }
        let Some(target) = self.current_target().filter(|t| !self.writing(t.id)) else {
            return;
        };
        let serial = self.next_id();
        self.daily.branch_request = serial;
        self.latest_branches_request
            .store(serial, Ordering::Relaxed);
        self.daily.branches_loading = true;
        let latest = self.latest_branches_request.clone();
        let previous = if check_stamp
            && self
                .daily
                .branch_checked
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(15))
        {
            self.daily
                .branch_stamp
                .clone()
                .zip(self.daily.branches.clone())
        } else {
            None
        };
        self.runtime.prefetch.read_latest(
            ReadKey::Branches,
            latest,
            serial,
            move |error| event(DailyEvent::Branches(serial, None, Err(error))),
            move || {
                let stamp = super::refresh::RefStamp::read(&target.root);
                if let Some((prior, snapshot)) = previous
                    && stamp.as_ref() == Some(&prior)
                    && snapshot.worktree() == &target
                {
                    return event(DailyEvent::Branches(serial, stamp, Ok(snapshot)));
                }
                event(DailyEvent::Branches(
                    serial,
                    stamp,
                    branch_ops::read_branches(&target).map(Arc::new),
                ))
            },
        );
    }

    fn valid_target(&mut self, target: &WorktreeTarget) -> bool {
        let matches_active = self.current_target().as_ref() == Some(target)
            || self.owner_target().as_ref() == Some(target);
        if !matches_active {
            self.daily_error(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
            return false;
        }
        if self.writing(target.id) {
            self.daily_error(tr!(COMMON_GIT_OPERATION_STILL_RUNNING_WORKTREE));
            return false;
        }
        true
    }

    /// A shortcut discovered more than one remote. Keep the current read and
    /// its request ID, but require an explicit confirmation in the review.
    pub fn review_direct_push(&mut self, id: u64) -> bool {
        if self.daily.direct_request() != Some(id)
            || !self
                .daily
                .push_targets
                .as_ref()
                .is_some_and(|t| t.requires_choice() && Some(&t.worktree) == self.active_target())
        {
            return false;
        }
        self.daily.direct_summary = None;
        true
    }

    // A preview is local and disposable. The write queue is deliberately separate.
    fn prepare_remote_review(
        &mut self,
        f: impl FnOnce(&dyn Fn(Arc<branch_ops::PushTargets>)) -> Result<ReviewKind, String>
        + Send
        + 'static,
    ) {
        // First opens and normal clicks are immediate. Only a superseded read
        // needs a short window for in-flight Git processes to wind down.
        let not_before = self
            .daily
            .preparing
            .then(|| std::time::Instant::now() + std::time::Duration::from_millis(24));
        self.cancel_review();
        self.daily.preparing = true;
        self.daily.error = None;
        self.message = None;
        let serial = self.daily.review_request;
        let owner = self.daily.review_read.start_token();
        let live = owner.clone();
        let events = self.runtime.events_sender();
        self.runtime.detail.replace_read_after(
            ReadKey::RemoteReview,
            not_before,
            move || live.strong_count() > 0,
            move |err| event(DailyEvent::Prepared(serial, Err(err))),
            move || {
                let publish = |list| {
                    if owner.strong_count() > 0 {
                        let _ = events
                            .try_send(super::Update(event(DailyEvent::PushTargets(serial, list))));
                    }
                };
                let result = crate::git::auto_fetch::with_timeout(
                    owner.clone(),
                    std::time::Duration::from_secs(10),
                    || f(&publish),
                );
                event(DailyEvent::Prepared(serial, result))
            },
        );
    }

    fn prepare_review(
        &mut self,
        f: impl FnOnce(std::sync::Weak<()>) -> Result<ReviewKind, String> + Send + 'static,
    ) {
        self.cancel_review();
        self.daily.preparing = true;
        self.daily.error = None;
        self.message = None;
        let serial = self.daily.review_request;
        let owner = self.daily.review_read.start_token();
        self.runtime.detail.run(move || {
            if owner.strong_count() == 0 {
                return Event::Noop;
            }
            let result = f(owner.clone());
            if owner.strong_count() == 0 {
                return Event::Noop;
            }
            event(DailyEvent::Prepared(serial, result))
        });
    }

    // Independent of the preview that authorizes a Pull, so a long history or a
    // failed read only affects this list. A finished list stays visible while it
    // is read again, because deepening a shallow clone changes the same range.
    fn load_incoming(&mut self, target: WorktreeTarget, range: IncomingRange) {
        if self.daily.incoming_request.as_ref() == Some(&range) {
            return;
        }
        self.daily.incoming_request = Some(range.clone());
        let review = self.daily.review_request;
        self.daily.incoming_error = None;
        let owner = self.daily.incoming_read.start_token();
        let events = self.runtime.events_sender();
        self.runtime.detail.run(move || {
            if owner.strong_count() == 0 {
                return Event::Noop;
            }
            let result = crate::git::auto_fetch::with_timeout(
                owner.clone(),
                std::time::Duration::from_secs(10),
                || {
                    branch_ops::read_progressive(&target, &range, |page| {
                        if owner.strong_count() > 0 {
                            let partial = DailyEvent::Incoming(
                                review,
                                range.clone(),
                                Ok(Arc::new(page.clone())),
                            );
                            let _ = events.try_send(super::Update(event(partial)));
                        }
                    })
                },
            );
            if owner.strong_count() == 0 {
                return Event::Noop;
            }
            event(DailyEvent::Incoming(review, range, result.map(Arc::new)))
        });
    }

    pub(super) fn write(
        &mut self,
        target: WorktreeTarget,
        f: impl FnOnce() -> Result<Effect, String> + Send + 'static,
    ) {
        self.write_with_progress(
            target,
            WriteKind::Other,
            tr!(WORKING_RUNNING_GIT_OPERATION_ACTION).to_owned(),
            move |_| f(),
        );
    }

    pub(super) fn write_with_progress(
        &mut self,
        target: WorktreeTarget,
        kind: WriteKind,
        label: String,
        f: impl FnOnce(Box<dyn FnMut(String, Option<u8>) + Send>) -> Result<Effect, String>
        + Send
        + 'static,
    ) {
        if !self.valid_target(&target) {
            return;
        }
        if let Err(error) = self.enqueue_write(target, kind, label, f) {
            self.daily_error(error);
        }
    }

    /// All writes share the same locks, fetch barriers, registration checks
    /// and completion path. Batch targets are registered roots, not the tab
    /// that happens to be active when a worker becomes available.
    pub(super) fn enqueue_write(
        &mut self,
        target: WorktreeTarget,
        kind: WriteKind,
        label: String,
        f: impl FnOnce(Box<dyn FnMut(String, Option<u8>) + Send>) -> Result<Effect, String>
        + Send
        + 'static,
    ) -> Result<u64, String> {
        if self
            .repo(target.id)
            .is_some_and(|r| r.target == target && r.unavailable())
        {
            return Err(tr!(GROUP_STATUS_CANNOT_OPEN_WORKTREE_CHECK_ITS_PATH_PERMISSIONS).into());
        }
        let related = self.related_worktrees(&target);
        if self.writing(target.id) || related.iter().any(|id| self.writing(*id)) {
            return Err(tr!(WORKING_LINKED_WORKTREE_RUNNING_GIT_OPERATION_TRY_AGAIN_LATER).into());
        }
        if related
            .iter()
            .any(|id| self.repo(*id).is_some_and(|r| r.fetching))
        {
            return Err(
                tr!(WORKING_REPOSITORY_FETCHING_REMOTE_REFERENCES_WAIT_FETCH_FINISH).into(),
            );
        }
        let serial = self.next_id();
        if self.selected == Some(target.id) {
            self.cancel_review();
            self.cancel_cherry_pick_preview();
            self.cancel_repo_op_preview();
            self.daily.notice = None;
            self.daily.error = None;
            self.message = None;
        }
        let common = self.known_common_dir(target.id);
        self.cancel_queued_auto_fetch_for(target.id, common.as_deref());
        let auto_fetch_barriers = if kind != WriteKind::Commit {
            self.in_flight_auto_fetch_barriers(target.id, common.as_deref())
        } else {
            Vec::new()
        };
        self.writes.insert(
            target.id,
            WriteRecord {
                target: target.clone(),
                serial,
                addresses: None,
                active: ActiveWrite {
                    kind,
                    label,
                    progress: None,
                    percent: None,
                },
                result: None,
            },
        );
        self.bump_board_version();
        let store = self.runtime.store_handle();
        let events = self.runtime.events_sender();
        let worktree_id = target.id;
        let is_linked = self
            .active_linked
            .as_ref()
            .is_some_and(|w| w.owner_id == worktree_id && w.target == target);
        let owner_target = self.owner_target();
        self.runtime.write.run(move || {
            let result = store
                .query(move |db| db.worktree(worktree_id).map_err(|e| e.to_string()))
                .and_then(|current| {
                    let target_valid = if is_linked {
                        owner_target.as_ref().is_some_and(|owner| {
                            current.as_ref() == Some(owner)
                                && crate::git::common_dir(&target.root).ok()
                                    == crate::git::common_dir(&owner.root).ok()
                        })
                    } else {
                        current.as_ref() == Some(&target)
                    };
                    if target_valid {
                        for barrier in &auto_fetch_barriers {
                            barrier.wait();
                        }
                        let reporter: Box<dyn FnMut(String, Option<u8>) + Send> =
                            Box::new(move |progress, percent| {
                                let _ =
                                    events.try_send(super::Update(event(DailyEvent::Progress {
                                        serial,
                                        worktree_id,
                                        progress,
                                        percent,
                                    })));
                            });
                        f(reporter)
                    } else {
                        Err(tr!(WORKING_WORKTREE_REGISTRATION_OR_PATH_CHANGED_SELECT_AGAIN).into())
                    }
                });
            event(DailyEvent::Written {
                serial,
                target,
                result,
            })
        });
        Ok(serial)
    }

    pub(super) fn dispatch_daily(&mut self, action: DailyAction) {
        match action {
            DailyAction::ReloadChanges => self.load_working_changes(),
            DailyAction::OpenChange {
                snapshot,
                side,
                path,
            } => self.open_change(snapshot, side, path),
            DailyAction::CloseChange => self.close_change(),
            DailyAction::SetDiffFullContext(full) => {
                if self.daily.diff_full_context != full {
                    self.daily.diff_full_context = full;
                    if let (Some(snapshot), Some((side, path))) =
                        (self.daily.changes.clone(), self.daily.selection.clone())
                    {
                        self.open_change(snapshot, side, path);
                    }
                }
            }
            DailyAction::LoadBranches => self.read_branches(true),
            DailyAction::CancelReview => self.cancel_review(),
            DailyAction::UpdateIndex { diff, hunks } => {
                if self.panel != Panel::Commit
                    || self.daily.changes_loading
                    || self.daily.diff_loading
                    || !same(&self.daily.diff, &diff)
                {
                    self.daily_error(tr!(
                        WORKING_CHANGE_PREVIEW_WAS_UPDATED_RESELECT_FILES_OR_HUNKS
                    ));
                    return;
                }
                let target = diff.worktree.clone();
                self.write(target.clone(), move || {
                    staging::update_index(&target, &diff, &hunks)?;
                    let verb = match diff.side {
                        DiffSide::Unstaged => tr!(COMMON_STAGED),
                        DiffSide::Staged => tr!(WORKING_UNSTAGED),
                    };
                    let unit = if hunks.is_empty() {
                        String::new()
                    } else {
                        tr_format!(WorkingHunks, count = hunks.len())
                    };
                    Ok(Effect::IndexChanged(format!(
                        "{verb} {}{unit}",
                        diff.file.path.display()
                    )))
                });
            }
            DailyAction::BatchStage { snapshot, paths } => {
                if self.panel != Panel::Commit
                    || self.daily.changes_loading
                    || !same(&self.daily.changes, &snapshot)
                {
                    self.daily_error(tr!(WORKING_TREE_CHANGES_WERE_UPDATED_TRY_AGAIN));
                    return;
                }
                let target = snapshot.worktree.clone();
                self.write(target.clone(), move || {
                    let count = staging::batch_stage_paths(&target, &snapshot, &paths)?;
                    let msg = if count == 1 {
                        tr_format!(WorkingStaged, value = paths[0].display())
                    } else {
                        tr_format!(WorkingStagedFiles, count)
                    };
                    Ok(Effect::IndexChanged(msg))
                });
            }
            DailyAction::BatchUnstage { snapshot, paths } => {
                if self.panel != Panel::Commit
                    || self.daily.changes_loading
                    || !same(&self.daily.changes, &snapshot)
                {
                    self.daily_error(tr!(WORKING_TREE_CHANGES_WERE_UPDATED_TRY_AGAIN));
                    return;
                }
                let target = snapshot.worktree.clone();
                self.write(target.clone(), move || {
                    let count = staging::batch_unstage_paths(&target, &snapshot, &paths)?;
                    let msg = if count == 1 {
                        tr_format!(WorkingUnstagedPath, value = paths[0].display())
                    } else {
                        tr_format!(WorkingUnstagedFiles, count)
                    };
                    Ok(Effect::IndexChanged(msg))
                });
            }
            DailyAction::AddToGitignore { target, paths } => {
                self.write(target.clone(), move || {
                    let added = staging::add_to_gitignore(&target, &paths)?;
                    let msg = if added == 0 {
                        tr!(WORKING_SELECTED_PATHS_ARE_ALREADY_GITIGNORE).to_owned()
                    } else if added == 1 {
                        tr_format!(WorkingAddedGitignore, value = paths[0].display())
                    } else {
                        tr_format!(WorkingAddedPathsGitignore, added)
                    };
                    Ok(Effect::Changed(msg))
                });
            }
            DailyAction::QuickCommit {
                snapshot,
                scope,
                message,
                options,
            } => {
                if self.panel != Panel::Commit
                    || self.daily.changes_loading
                    || !same(&self.daily.changes, &snapshot)
                {
                    self.daily_error(tr!(WORKING_TREE_PREVIEW_CHANGED_CONFIRM_AGAIN));
                    return;
                }
                if message.trim().is_empty() {
                    self.daily_error(tr!(WORKING_ENTER_COMMIT_MESSAGE));
                    return;
                }
                let target = snapshot.worktree.clone();
                self.write(target.clone(), move || {
                    let oid =
                        staging::quick_commit_scope(&target, &snapshot, scope, &message, options)?;
                    Ok(Effect::Committed { message, oid })
                });
            }
            DailyAction::ConfirmCommit { id, options } => {
                self.confirm_commit_with_options(id, options);
            }
            DailyAction::PrepareCommit {
                snapshot,
                diff,
                hunks,
                message,
            } => {
                if !self.valid_target(&snapshot.worktree) {
                    return;
                }
                if self.panel != Panel::Commit
                    || self.daily.changes_loading
                    || !same(&self.daily.changes, &snapshot)
                    || diff
                        .as_ref()
                        .is_some_and(|d| self.daily.diff_loading || !same(&self.daily.diff, d))
                {
                    self.daily_error(tr!(WORKING_TREE_PREVIEW_CHANGED_REVIEW_SELECTION));
                    return;
                }
                if message.trim().is_empty() {
                    self.daily_error(tr!(WORKING_ENTER_COMMIT_MESSAGE));
                    return;
                }
                if diff.is_none() && !hunks.is_empty() {
                    self.daily_error(tr!(WORKING_SELECT_HUNKS_SPECIFIC_FILE));
                    return;
                }
                self.prepare_review(move |_| {
                    let (scope, label) = match diff {
                        None => (
                            CommitScope::AllStaged,
                            tr!(WORKING_ALL_STAGED_CHANGES).to_owned(),
                        ),
                        Some(diff) => {
                            let path = diff.file.path.display();
                            let side = match diff.side {
                                DiffSide::Staged => tr!(COMMON_STAGED),
                                DiffSide::Unstaged => tr!(COMMON_UNSTAGED),
                            };
                            let (item, label) = if hunks.is_empty() {
                                (
                                    CommitSelection::File((*diff).clone()),
                                    tr_format!(WorkingChangesOnly, path, side),
                                )
                            } else {
                                let label =
                                    tr_format!(WorkingHunksOnly, path, count = hunks.len(), side);
                                (
                                    CommitSelection::Hunks {
                                        diff: (*diff).clone(),
                                        hunk_ids: hunks,
                                    },
                                    label,
                                )
                            };
                            (CommitScope::Selected(vec![item]), label)
                        }
                    };
                    let preview = staging::prepare_commit(&snapshot.worktree, &snapshot, scope)?;
                    Ok(ReviewKind::Commit {
                        preview: Arc::new(preview),
                        message,
                        scope: label,
                    })
                });
            }
            DailyAction::PrepareCheckedCommit {
                snapshot,
                include_full,
                include_staged_only,
                message,
            } => {
                if !self.valid_target(&snapshot.worktree) {
                    return;
                }
                if self.panel != Panel::Commit
                    || self.daily.changes_loading
                    || !same(&self.daily.changes, &snapshot)
                {
                    self.daily_error(tr!(WORKING_TREE_PREVIEW_CHANGED_REVIEW_SELECTION));
                    return;
                }
                if message.trim().is_empty() {
                    self.daily_error(tr!(WORKING_ENTER_COMMIT_MESSAGE));
                    return;
                }
                if include_full.is_empty() && include_staged_only.is_empty() {
                    self.daily_error(tr!(WORKING_SELECT_FILES_COMMIT));
                    return;
                }
                self.prepare_review(move |_| {
                    let total = include_full.len() + include_staged_only.len();
                    let label = if include_staged_only.is_empty() {
                        tr_format!(WorkingSelectedFiles, total)
                    } else {
                        tr_format!(
                            WorkingSelectedFilesPartiallyStaged,
                            total,
                            count = include_staged_only.len()
                        )
                    };
                    let scope = CommitScope::CheckedPaths {
                        include_full,
                        include_staged_only,
                    };
                    let preview = staging::prepare_commit(&snapshot.worktree, &snapshot, scope)?;
                    Ok(ReviewKind::Commit {
                        preview: Arc::new(preview),
                        message,
                        scope: label,
                    })
                });
            }
            DailyAction::PrepareDirect {
                summary,
                branch_ref,
                kind,
            } => {
                if !self.can_review_summary(&summary) || self.daily.preparing {
                    return;
                }
                let Some(branch) = summary.for_action(branch_ref.as_deref()) else {
                    return;
                };
                if branch.current != branch_ref.is_none() {
                    return;
                }
                let branch = branch.clone();
                let target = summary.target.clone();
                self.prepare_remote_review(move |publish| {
                    let preview = if kind == RemoteOperation::Push {
                        branch_ops::preview_push_review(
                            &target,
                            branch_ref.as_deref(),
                            None,
                            None,
                            publish,
                        )?
                    } else {
                        preview_branch(&target, kind, branch_ref.as_deref())?
                    };
                    if !preview.push_targets().is_some_and(|t| t.requires_choice()) {
                        branch_ops::check_direct(&preview, &branch)?;
                    }
                    Ok(ReviewKind::Remote(Arc::new(preview)))
                });
                self.daily.direct_summary = Some(summary);
            }
            DailyAction::RetrySyncCommits => {
                if let Some((range, _)) = self.daily.incoming_error.take()
                    && self.daily.incoming_request.as_ref() == Some(&range)
                    && let Some(target) = self.current_target()
                {
                    self.daily.incoming_request = None;
                    self.load_incoming(target, range);
                }
            }
            DailyAction::ReadSyncCommits {
                summary,
                index,
                kind,
            } => {
                if self.can_review_summary(&summary)
                    && let Some(range) = summary
                        .branches
                        .get(index)
                        .and_then(|branch| branch.review_range(kind))
                {
                    self.load_incoming(summary.target.clone(), range);
                }
            }
            DailyAction::PrepareBranchSync {
                summary,
                index,
                kind,
            } => {
                let Some(branch) = summary.branches.get(index) else {
                    return;
                };
                if !self.can_review_summary(&summary)
                    || branch.count(kind) == 0
                    || branch.occupied
                    || (kind == RemoteOperation::Push && branch.push_diverged)
                {
                    self.daily_error(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
                    return;
                }
                self.prepare_remote_review(move |_| {
                    let branch = &summary.branches[index];
                    let target = &summary.target;
                    let preview = preview_branch(
                        target,
                        kind,
                        (!branch.current).then_some(branch.reference.as_os_str()),
                    )?;
                    if !branch.matches(&preview) {
                        return Err(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).to_owned());
                    }
                    Ok(ReviewKind::Remote(Arc::new(preview)))
                });
            }
            DailyAction::PrepareSidebarPull(request) => {
                if self.active_target() != Some(request.target())
                    || self.sidebar_pull(request.target().id).as_ref() != Some(request.as_ref())
                {
                    self.daily_error(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
                    return;
                }
                self.prepare_remote_review(move |_| {
                    // Read HEAD and its upstream on the worker. Never fall back to
                    // another branch if either changed during the tab switch.
                    let preview = branch_ops::preview_pull(request.target())?;
                    if !request.matches_preview(&preview) {
                        return Err(
                            tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).to_owned()
                        );
                    }
                    Ok(ReviewKind::Remote(Arc::new(preview)))
                });
            }
            DailyAction::PrepareRemote {
                target,
                kind,
                branch_ref,
            } => {
                if !self.valid_target(&target) {
                    return;
                }
                self.prepare_remote_review(move |publish| {
                    let preview = if kind == RemoteOperation::Push {
                        branch_ops::preview_push_review(
                            &target,
                            branch_ref.as_deref(),
                            None,
                            None,
                            publish,
                        )?
                    } else {
                        preview_branch(&target, kind, branch_ref.as_deref())?
                    };
                    Ok(ReviewKind::Remote(Arc::new(preview)))
                });
            }
            DailyAction::PreparePush {
                target,
                branch_ref,
                remote,
                up_to_oid,
            } => {
                if !self.valid_target(&target) {
                    return;
                }
                self.prepare_remote_review(move |publish| {
                    let preview = branch_ops::preview_push_review(
                        &target,
                        branch_ref.as_deref(),
                        remote.as_deref().map(std::ffi::OsStr::new),
                        up_to_oid.as_deref(),
                        publish,
                    )?;
                    Ok(ReviewKind::Remote(Arc::new(preview)))
                });
            }
            DailyAction::ConfirmAddresses { id, indices } => self.confirm_addresses(id, indices),
            DailyAction::Confirm(id) => {
                self.confirm_review_with_options(
                    id,
                    PullStrategy::FastForwardOnly,
                    PushOptions::default(),
                );
            }
            DailyAction::ConfirmRemote { id, pull, push } => {
                self.confirm_review_with_options(id, pull, push);
            }
            DailyAction::SwitchBranch {
                snapshot,
                reference,
            } => {
                if !same(&self.daily.branches, &snapshot) {
                    self.daily_error(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                self.write(snapshot.worktree().clone(), move || {
                    branch_ops::switch_branch(&snapshot, &reference)?;
                    Ok(Effect::Changed(tr_format!(
                        WorkingSwitched,
                        value = reference
                            .to_string_lossy()
                            .trim_start_matches("refs/heads/")
                    )))
                });
            }
            DailyAction::CreateBranch {
                snapshot,
                name,
                checkout,
            } => {
                if !same(&self.daily.branches, &snapshot) {
                    self.daily_error(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                self.write(snapshot.worktree().clone(), move || {
                    branch_ops::create_branch(&snapshot, &name, None, checkout)?;
                    let verb = if checkout {
                        tr!(COMMON_CREATED_SWITCHED)
                    } else {
                        tr!(COMMON_CREATED_BRANCH)
                    };
                    Ok(Effect::Changed(format!("{verb} {name}")))
                });
            }
        }
    }

    fn confirm_commit_with_options(&mut self, id: u64, options: CommitOptions) {
        let Some(review) = self.daily.review.as_ref().filter(|v| v.id == id).cloned() else {
            return;
        };
        if let ReviewKind::Commit {
            preview, message, ..
        } = review.kind
        {
            let target = preview.worktree.clone();
            self.write_with_progress(
                target.clone(),
                WriteKind::Commit,
                tr!(WORKING_COMMITTING_ACTION).to_owned(),
                move |_| {
                    let oid = staging::commit_with_options(&target, &preview, &message, options)?;
                    Ok(Effect::Committed { message, oid })
                },
            );
        }
    }

    fn confirm_review_with_options(&mut self, id: u64, pull: PullStrategy, push: PushOptions) {
        let Some(review) = self.daily.review.as_ref().filter(|v| v.id == id).cloned() else {
            return;
        };
        match review.kind {
            ReviewKind::Commit {
                preview, message, ..
            } => {
                let target = preview.worktree.clone();
                self.write_with_progress(
                    target.clone(),
                    WriteKind::Commit,
                    tr!(WORKING_COMMITTING_ACTION).to_owned(),
                    move |_| {
                        let oid = staging::commit(&target, &preview, &message)?;
                        Ok(Effect::Committed { message, oid })
                    },
                );
            }
            ReviewKind::Remote(preview) => {
                if !preview.push_addresses().is_empty() {
                    self.daily_error(tr!(PUSH_URL_PICK));
                    return;
                }
                let direct = self.daily.direct_summary.is_some();
                if let Some(summary) = &self.daily.direct_summary
                    && (!self.can_review_summary(summary)
                        || pull != PullStrategy::FastForwardOnly
                        || preview.push_targets().is_some_and(|t| t.requires_choice())
                        || push != PushOptions::default())
                {
                    self.cancel_review();
                    self.daily_error(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                let is_current_branch = preview.is_current_branch();
                let local_short = preview
                    .branch_ref()
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned();
                let pull = if !is_current_branch && preview.kind() == RemoteOperation::Pull {
                    PullStrategy::FastForwardOnly
                } else {
                    pull
                };
                let remote_name = preview.remote().to_string_lossy();
                let short_ref = preview
                    .remote_ref()
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned();
                let target_desc = if remote_name == "." {
                    short_ref
                } else {
                    format!("{remote_name}/{short_ref}")
                };
                let (kind, label) = match preview.kind() {
                    RemoteOperation::Pull => (
                        WriteKind::Pull,
                        match is_current_branch {
                            true => tr_format!(WorkingPulling, target_desc),
                            false => tr_format!(WorkingFastForwarding, local_short, target_desc),
                        },
                    ),
                    RemoteOperation::Push => (
                        WriteKind::Push,
                        match is_current_branch {
                            true => tr_format!(WorkingPushing, target_desc),
                            false => tr_format!(
                                WorkingPushingLocalShortTargetDesc,
                                local_short,
                                target_desc
                            ),
                        },
                    ),
                };
                self.write_with_progress(
                    preview.worktree().clone(),
                    kind,
                    label,
                    move |mut report| {
                        let mut cb = |progress: branch_ops::RemoteProgress| {
                            report(progress.detail, progress.percent);
                        };
                        let outcome = if direct {
                            branch_ops::run_direct(&preview, &mut cb)
                        } else {
                            branch_ops::run_remote_with_progress(&preview, pull, &push, &mut cb)
                        };
                        match outcome {
                            Ok(RemoteOutcome::Pulled { head_oid, fetched }) => Ok(Effect::Pulled {
                                branch_name: local_short.clone(),
                                is_current_branch,
                                head: Ok(head_oid),
                                conflict: None,
                                fetched,
                                at: SystemTime::now(),
                            }),
                            Ok(RemoteOutcome::PulledWithConflict { strategy, fetched }) => {
                                Ok(Effect::Pulled {
                                    branch_name: local_short.clone(),
                                    is_current_branch,
                                    head: Ok(String::new()),
                                    conflict: Some(strategy),
                                    fetched,
                                    at: SystemTime::now(),
                                })
                            }
                            Ok(RemoteOutcome::Pushed) => {
                                let mode = if push.force_with_lease {
                                    tr!(WORKING_FORCE_LEASE)
                                } else {
                                    ""
                                };
                                let suffix = push
                                    .up_to_oid
                                    .as_deref()
                                    .map(|oid| tr_format!(WorkingUp, commit = short_oid(oid)))
                                    .unwrap_or_default();
                                let text = if is_current_branch {
                                    tr_format!(
                                        WorkingPushed,
                                        mode,
                                        value = preview.remote().to_string_lossy(),
                                        value_other = preview.remote_ref().to_string_lossy(),
                                        suffix
                                    )
                                } else {
                                    tr_format!(
                                        WorkingPushedBranch,
                                        local_short,
                                        mode,
                                        value = preview.remote().to_string_lossy(),
                                        value_other = preview.remote_ref().to_string_lossy(),
                                        suffix
                                    )
                                };
                                Ok(Effect::Changed(text))
                            }
                            Err(error) if error.fetched.is_some() => Ok(Effect::Pulled {
                                branch_name: local_short.clone(),
                                is_current_branch,
                                head: Err(error.message),
                                conflict: None,
                                fetched: error.fetched,
                                at: SystemTime::now(),
                            }),
                            Err(error) => Err(error.message),
                        }
                    },
                );
            }
        }
    }

    pub(super) fn apply_daily(&mut self, e: DailyEvent) {
        match e {
            DailyEvent::Changes(tag, result) if tag == self.daily.changes_request => {
                self.daily.changes_loading = false;
                self.browse.indicators.current.changes = result
                    .as_ref()
                    .ok()
                    .map(|(s, c)| (*c, s.staged.len(), s.unstaged.len()));
                self.daily.display = None;
                self.daily.suspend_diff();
                self.daily.previews = Default::default();
                if let Some(d) = self
                    .daily
                    .preview
                    .as_ref()
                    .filter(|d| d.text.retained_bytes() <= 128 * 1024 && d.hunks.len() <= 512)
                {
                    let options = crate::history::DiffQueryOptions {
                        full_context: d.full_context,
                        ignore_whitespace: d.ignore_whitespace,
                    };
                    self.daily
                        .previews
                        .put((d.side, d.file.path.clone(), options), d.clone());
                }
                match result {
                    Ok((s, summary)) => {
                        self.panel_read_succeeded(PanelRead::Changes);
                        let target = s.worktree.clone();
                        self.daily.changes = Some(s.clone());
                        self.daily.changes_summary = summary;
                        self.sync_row_local_changes(&target, summary);
                        if let Some((side, path)) = self.daily.selection.clone() {
                            if self.panel == Panel::Commit {
                                self.open_change(s, side, path);
                            } else {
                                let files = match side {
                                    DiffSide::Unstaged => &s.unstaged,
                                    DiffSide::Staged => &s.staged,
                                };
                                if !files.iter().any(|f| f.path == path) {
                                    self.close_change();
                                }
                            }
                        }
                    }
                    Err(error) => {
                        self.daily.changes = None;
                        self.daily.changes_summary = LocalChangesCount::default();
                        self.close_change();
                        if self.panel == Panel::Commit {
                            self.panel_read_failed(PanelRead::Changes, error);
                        }
                    }
                }
            }
            DailyEvent::Diff(tag, result) if tag == self.daily.diff_request => {
                let key = self.daily.pending_key.take();
                self.daily.cancel_diff();
                match result {
                    Ok(diff) => {
                        self.panel_read_succeeded(PanelRead::WorkingDiff);
                        if diff.text.retained_bytes() <= 128 * 1024
                            && diff.hunks.len() <= 512
                            && let Some(key) = key
                        {
                            self.daily.previews.put(key, diff.clone());
                        }
                        self.daily.diff = Some(diff);
                    }
                    Err(error) => {
                        if let Some(key) = key {
                            self.daily.previews.take(&key);
                        }
                        self.daily.diff = None;
                        self.panel_read_failed(PanelRead::WorkingDiff, error);
                    }
                }
            }
            DailyEvent::Branches(tag, stamp, result) if tag == self.daily.branch_request => {
                self.daily.branch_stamp = stamp;
                self.daily.branches_loading = false;
                match result {
                    Ok(b) => {
                        self.panel_read_succeeded(PanelRead::Branches);
                        if !same(&self.daily.branches, &b) {
                            self.daily.branch_checked = Some(std::time::Instant::now());
                        }
                        self.daily.branches = Some(b);
                    }
                    Err(error) => {
                        self.daily.branches = None;
                        self.panel_read_failed(PanelRead::Branches, error);
                        self.check_active_root_after_error();
                    }
                }
            }
            DailyEvent::PushTargets(tag, targets)
                if tag == self.daily.review_request
                    && self.daily.preparing
                    && self.active_target() == Some(&targets.worktree) =>
            {
                self.daily.push_targets = Some(targets);
            }
            DailyEvent::Prepared(tag, result) if tag == self.daily.review_request => {
                self.daily.preparing = false;
                match result {
                    Ok(kind) => {
                        if let ReviewKind::Remote(p) = &kind {
                            self.daily.push_targets = p.push_targets().cloned();
                        }
                        // A direct Pull has no review to show.
                        if self.daily.direct_summary.is_none()
                            && let ReviewKind::Remote(preview) = &kind
                            && let Some(range) = preview.incoming_range()
                        {
                            self.load_incoming(preview.worktree().clone(), range);
                        }
                        self.daily.review = Some(DailyReview { id: tag, kind });
                    }
                    Err(error) => self.daily_error(error),
                }
            }
            DailyEvent::Incoming(tag, range, result)
                if tag == self.daily.review_request
                    && self.daily.incoming_request.as_ref() == Some(&range) =>
            {
                match result {
                    Ok(commits) => self.daily.incoming.put(range, commits),
                    Err(error) => {
                        // The earlier list may no longer be right.
                        self.daily.incoming.take(&range);
                        self.daily.incoming_error = Some((range, error));
                    }
                }
            }
            DailyEvent::AddressProgress {
                id,
                worktree_id,
                index,
                status,
            } => self.address_progress(id, worktree_id, index, status),
            DailyEvent::Progress {
                serial,
                worktree_id,
                progress,
                percent,
            } => {
                if let Some(record) = self
                    .writes
                    .get_mut(&worktree_id)
                    .filter(|w| w.serial == serial && w.running())
                {
                    record.active.progress = Some(progress);
                    record.active.percent = percent;
                }
            }
            DailyEvent::Written {
                serial,
                target,
                result,
            } => {
                let id = target.id;
                self.finish_write(serial, target, result);
                if self.repo_batch.as_ref().is_some_and(|b| b.owns(serial)) {
                    let outcome = self
                        .writes
                        .get(&id)
                        .filter(|r| r.serial == serial)
                        .and_then(|r| r.result.clone())
                        .unwrap_or_else(|| {
                            Err(
                                tr!(WORKING_WORKTREE_REGISTRATION_OR_PATH_CHANGED_SELECT_AGAIN)
                                    .into(),
                            )
                        });
                    self.finish_batch_write(serial, outcome);
                }
            }
            _ => {}
        }
    }

    fn finish_write(
        &mut self,
        serial: u64,
        target: WorktreeTarget,
        result: Result<Effect, String>,
    ) {
        let Some(record) = self
            .writes
            .get_mut(&target.id)
            .filter(|w| w.serial == serial && w.target == target)
        else {
            return;
        };
        let local_only = matches!(
            result,
            Ok(Effect::IndexChanged(_) | Effect::FileRestored { .. } | Effect::MergeReview { .. })
        );
        let mut merge_review = None;
        let mut restored = None;
        let mut conflicted = false;
        let mut pulled = None;
        if result.is_err()
            && let Some(report) = record.addresses.as_mut()
        {
            for row in &mut Arc::make_mut(report).rows {
                row.status = branch_ops::AddressStatus::Stopped;
            }
        }
        let feedback = result.and_then(|effect| match effect {
            Effect::AddressResults(states) => record.finish_addresses(states),
            Effect::Pulled {
                branch_name,
                is_current_branch,
                head,
                conflict,
                fetched,
                at,
            } => {
                pulled = fetched.map(|f| (f, at));
                conflicted = conflict.is_some();
                match conflict {
                    Some(PullStrategy::Merge) => {
                        Ok(tr!(WORKING_PULL_CAUSED_MERGE_CONFLICTS_USE_TOP_BANNER).to_owned())
                    }
                    Some(PullStrategy::Rebase) => {
                        Ok(tr!(WORKING_PULL_CAUSED_REBASE_CONFLICTS_USE_TOP_BANNER).to_owned())
                    }
                    _ => head.map(|oid| {
                        let short = short_oid(&oid);
                        match is_current_branch {
                            true => tr_format!(WorkingPulledHead, branch_name, short),
                            false => tr_format!(
                                WorkingFastForwardedWorkingTreeUnchanged,
                                branch_name,
                                short
                            ),
                        }
                    }),
                }
            }
            Effect::MergeReview { status, message } => {
                merge_review = Some(status);
                Ok(message)
            }
            Effect::Conflicted(text) => {
                conflicted = true;
                Ok(text)
            }
            Effect::TagPushed {
                message,
                remote,
                name,
            } => {
                self.last_tag_push = Some((target.clone(), remote, name));
                Ok(message)
            }
            Effect::Changed(text) | Effect::IndexChanged(text) => Ok(text),
            Effect::FileRestored { path, message } => {
                restored = Some(path);
                Ok(message)
            }
            Effect::Committed { message, oid } => {
                let text = tr_format!(WorkingCommitted, commit = short_oid(&oid));
                self.last_commit = Some(CommitReceipt {
                    id: serial,
                    worktree: target.clone(),
                    message,
                    oid,
                });
                Ok(text)
            }
        });
        record.result = Some(feedback.clone());
        self.bump_board_version();
        let current = self.current_target().as_ref() == Some(&target)
            || (merge_review.is_none() && self.owner_target().as_ref() == Some(&target));
        let affected = if !current && merge_review.is_some() {
            vec![target.id]
        } else if local_only {
            Vec::new()
        } else if let Some((receipt, at)) = pulled {
            let common = self.known_common_dir(target.id);
            self.record_fetch_outcome(&target, common.as_deref(), receipt, at)
        } else {
            self.related_worktrees(&target)
        };
        if current {
            if conflicted || merge_review.is_some() {
                self.repo_ops.conflict_attention_seq =
                    self.repo_ops.conflict_attention_seq.wrapping_add(1);
                self.repo_ops.conflict_attention_target = Some(target.clone());
            }
            if let Some(status) = merge_review {
                // HEAD and refs did not change. Invalidate the old selection
                // immediately, but keep that worktree's rows for continuity.
                self.install_merge_review(status);
                self.close_change();
                self.daily.display = self
                    .daily
                    .changes
                    .take()
                    .or_else(|| self.daily.display.take());
                self.load_working_changes();
                self.reload_open_project_files_silently();
                if self.panel == Panel::ProjectFiles {
                    self.refresh_tree_silently();
                } else if self.active_project_file.is_some() {
                    self.load_project_git_status();
                }
            } else if !local_only {
                self.load_cherry_pick_state();
                self.load_repo_op_states();
                if self
                    .repo_ops
                    .remotes
                    .as_ref()
                    .is_some_and(|(t, _)| t == &target)
                {
                    self.dispatch_repo_op(super::RepoOpAction::LoadRemotes {
                        target: target.clone(),
                    });
                }
                if self.repo_ops.worktrees_owner == Some(target.id) {
                    self.load_worktrees(self.panel == Panel::Worktrees);
                }
                if self.active_linked.is_some() {
                    self.load_active_linked_status();
                }
                if self
                    .repo_ops
                    .tags
                    .as_ref()
                    .is_some_and(|(t, _)| t == &target)
                {
                    self.dispatch_repo_op(super::RepoOpAction::LoadTags {
                        target: target.clone(),
                    });
                }
                self.daily.branches = None;
                self.load_history();
                if self.panel == Panel::ProjectFiles {
                    self.refresh_tree_silently();
                } else if self.active_project_file.is_some() {
                    self.load_project_git_status();
                }
                self.reload_open_project_files_silently();
                self.load_branches();
                self.load_working_changes();
                self.load_stashes();
                self.load_shelves();
            } else {
                // A single-file restore also leaves history, refs and shelves intact.
                if let Some(path) = restored
                    && self.current_target().as_ref() == Some(&target)
                    && self.open_project_files.iter().any(|f| f.path == path)
                {
                    self.queue_project_file(target.root.clone(), path, false);
                }
                if self.cherry_pick.status.is_some() {
                    self.load_cherry_pick_state();
                }
                if self.repo_ops.merge_status.is_some()
                    || self.repo_ops.revert_status.is_some()
                    || self.repo_ops.rebase_status.is_some()
                {
                    self.load_repo_op_states();
                }
                if self.panel == Panel::ProjectFiles || self.active_project_file.is_some() {
                    self.load_project_git_status();
                }
                self.load_working_changes();
            }
            match feedback {
                Ok(text) => {
                    self.daily.notice = Some(text.clone());
                    self.daily.error = None;
                    self.message = Some(text);
                }
                Err(error) => self.daily_error(error),
            }
        } else if merge_review.is_none() && self.selected.is_some_and(|id| affected.contains(&id)) {
            self.load_history();
            self.load_working_changes();
            self.load_stashes();
            self.load_shelves();
        }
        for id in affected {
            self.start_status(id);
            if Some(id) != self.selected {
                self.start_dirty_check(id);
            }
        }
    }
}

fn preview_branch(
    target: &WorktreeTarget,
    kind: RemoteOperation,
    branch: Option<&std::ffi::OsStr>,
) -> Result<RemotePreview, String> {
    match (kind, branch) {
        (RemoteOperation::Pull, None) => branch_ops::preview_pull(target),
        (RemoteOperation::Pull, Some(reference)) => {
            branch_ops::preview_pull_branch(target, reference)
        }
        (RemoteOperation::Push, None) => branch_ops::preview_push(target),
        (RemoteOperation::Push, Some(reference)) => {
            branch_ops::preview_push_branch(target, reference)
        }
    }
}

fn summarize_changes_snapshot(snap: &ChangesSnapshot) -> LocalChangesCount {
    let mut unique = std::collections::BTreeSet::new();
    let mut has_conflicts = false;
    for file in snap.staged.iter().chain(snap.unstaged.iter()) {
        unique.insert(file.path.as_path());
        if matches!(file.kind, crate::staging::ChangeKind::Conflicted(_)) {
            has_conflicts = true;
        }
    }
    LocalChangesCount {
        files: unique.len(),
        has_conflicts,
    }
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Action, RepoRow};

    #[test]
    fn a_successful_retry_only_clears_its_own_read_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("workspace.sqlite3"));
        for source in [
            PanelRead::Branches,
            PanelRead::Changes,
            PanelRead::WorkingDiff,
            PanelRead::Worktrees,
        ] {
            ws.panel_read_failed(source, "offline".into());
            ws.panel_read_succeeded(if source == PanelRead::Branches {
                PanelRead::Worktrees
            } else {
                PanelRead::Branches
            });
            assert_eq!(ws.daily.error.as_deref(), Some("offline"));
            ws.panel_read_succeeded(source);
            assert!(ws.daily.error.is_none() && ws.message.is_none());
        }
        ws.panel_read_failed(PanelRead::Changes, "offline".into());
        ws.message = Some("new notice".into());
        ws.panel_read_succeeded(PanelRead::Changes);
        assert_eq!(ws.message.as_deref(), Some("new notice"));
        ws.panel_read_failed(PanelRead::Branches, "offline".into());
        ws.daily_error("write rejected");
        ws.panel_read_failed(PanelRead::Changes, "another failure".into());
        ws.panel_read_succeeded(PanelRead::Branches);
        assert_eq!(ws.daily.error.as_deref(), Some("write rejected"));
        assert_eq!(ws.message, ws.daily.error);
    }

    #[test]
    fn tab_bursts_join_foreground_work_but_do_not_swallow_refresh_or_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: tmp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        ws.panel = Panel::Repositories;
        ws.load_working_changes();
        let prefetch = ws.daily.changes_request;
        ws.dispatch(Action::ShowPanel(Panel::Commit));
        let first = ws.daily.changes_request;
        assert_ne!(prefetch, first);
        for _ in 0..30 {
            ws.dispatch(Action::ShowPanel(Panel::Repositories));
            ws.dispatch(Action::ShowPanel(Panel::Commit));
        }
        assert_eq!(first, ws.daily.changes_request);
        ws.dispatch(Action::Daily(DailyAction::ReloadChanges));
        let reload = ws.daily.changes_request;
        assert_ne!(first, reload);
        ws.apply_daily(DailyEvent::Changes(first, Err("late".into())));
        assert!(ws.daily.refreshing_commit_panel());
        ws.apply_daily(DailyEvent::Changes(reload, Err("offline".into())));
        assert!(!ws.daily.refreshing_commit_panel());
        assert_eq!(ws.daily.error.as_deref(), Some("offline"));
        ws.dispatch(Action::ShowPanel(Panel::Commit));
        assert_ne!(reload, ws.daily.changes_request);
    }

    #[test]
    fn a_visible_drawer_does_not_retry_a_failed_branch_read_on_every_update() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(tmp.path().join("workspace.sqlite3"));
        let id = WorktreeId::new(1).unwrap();
        ws.repos.push(RepoRow::new(WorktreeTarget {
            id,
            root: tmp.path().to_owned(),
            path_revision: 1,
        }));
        ws.selected = Some(id);
        assert!(ws.ensure_initial_branch_read());
        let request = ws.daily.branch_request;
        assert!(!ws.ensure_initial_branch_read());
        ws.apply_daily(DailyEvent::Branches(request, None, Err("offline".into())));
        for _ in 0..100 {
            assert!(!ws.ensure_initial_branch_read());
        }
        assert_eq!(ws.daily.branch_request, request);
        assert!(ws.daily.branch_read_failed());
        ws.dispatch(Action::Daily(DailyAction::LoadBranches));
        assert!(ws.daily.branches_loading);
        assert_ne!(ws.daily.branch_request, request);
        ws.apply_daily(DailyEvent::Branches(request, None, Err("late".into())));
        assert!(ws.daily.branches_loading);
    }
}
