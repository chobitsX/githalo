mod schedule;
use super::runtime::ReadKey;
use super::*;
use crate::branch_ops::sync::{BranchSummary, read_summary};
use crate::i18n::AutoFetchScope;
use crate::registry::HistoricalCounts;
use crate::tr;
use crate::tr_format;
use crate::worktree::{SyncCounts, SyncStatus, UpstreamStatus};
use schedule::Kind;
pub(super) use schedule::Schedule;
use std::ffi::OsStr;
use std::sync::{Condvar, Mutex, atomic::AtomicBool};

const AUTO_FETCH_MAX_IN_FLIGHT: usize = 2;
const AUTO_FETCH_EXTRA_LIMIT: usize = 24;
const AUTO_FETCH_MIN_ATTEMPT_GAP: Duration = Duration::from_secs(15);
const AUTO_FETCH_MAX_BACKOFF: Duration = Duration::from_secs(60 * 60);
const AUTO_FETCH_ACTIVATION_BACKOFF_RESET: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub(super) struct AutoFetchBarrier(Arc<(Mutex<bool>, Condvar)>);

impl AutoFetchBarrier {
    fn new() -> Self {
        Self(Arc::new((Mutex::new(false), Condvar::new())))
    }

    pub(super) fn wait(&self) {
        let (lock, cvar) = &*self.0;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = cvar.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn release(&self) {
        let (lock, cvar) = &*self.0;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        *done = true;
        cvar.notify_all();
    }
}

struct AutoFetchBarrierGuard(AutoFetchBarrier);

impl Drop for AutoFetchBarrierGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[derive(Clone, Debug)]
pub(super) struct AutoFetchRecord {
    pub(super) last_attempt: Instant,
    pub(super) last_success: Option<SystemTime>,
    pub(super) consecutive_failures: u32,
    pub(super) next_allowed_at: Instant,
    pub(super) has_no_remotes: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct AutoFetchJob {
    id: WorktreeId,
    revision: u64,
    full: bool,
}

/// A burst of failures across independent repositories can indicate an
/// outage. Pause additional probes briefly, then let one through at a time.
/// The selected repository and explicit operations keep their own priority.
#[derive(Default)]
pub(super) struct OutageGuard {
    failures: BTreeMap<WorktreeId, Instant>,
    next_probe: Option<Instant>,
}

impl OutageGuard {
    fn failed(&mut self, id: WorktreeId, now: Instant) {
        const FAILURE_THRESHOLD: usize = 4;
        self.failures
            .retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(180));
        if self.failures.len() < FAILURE_THRESHOLD {
            self.failures.insert(id, now);
        }
        if self.next_probe.is_some() || self.failures.len() >= FAILURE_THRESHOLD {
            self.next_probe = Some(now + Duration::from_secs(60));
        }
    }

    fn allow_extra(&self, now: Instant) -> bool {
        self.next_probe.is_none_or(|next| now >= next)
    }

    fn limit(&self) -> usize {
        if self.next_probe.is_some() {
            1
        } else {
            AUTO_FETCH_EXTRA_LIMIT
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct AutoFetchFlight {
    pub(super) common: Option<PathBuf>,
    pub(super) barrier: AutoFetchBarrier,
    owner: Option<Arc<()>>,
    on_focus: bool,
}

/// A focus event reserves a single round during the foreground delay.
/// Its waiting list is independent of periodic eligibility, but both use the
/// same two slots, cancellation barriers, failure backoff and silent results.
#[derive(Default)]
pub(super) struct FocusFetch {
    queue: Option<VecDeque<AutoFetchJob>>,
    excluded: BTreeSet<WorktreeId>,
    excluded_dirs: BTreeSet<PathBuf>,
}

impl FocusFetch {
    fn exclude(&mut self, id: WorktreeId, common: Option<&Path>) {
        self.excluded.insert(id);
        if let Some(dir) = common {
            self.excluded_dirs.insert(dir.to_owned());
        }
    }

    fn excludes(&self, row: &RepoRow) -> bool {
        self.excluded.contains(&row.target.id)
            || row
                .common
                .as_ref()
                .is_some_and(|d| self.excluded_dirs.contains(d))
    }
}

/// Snapshot of an in-flight manual batch fetch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchFetchProgress {
    pub all_repositories: bool,
    pub label: String,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub cancelling: bool,
}

#[derive(PartialEq, Eq)]
pub(super) enum BatchScope {
    All,
    Named(String),
    Multiple,
}

pub(super) struct BatchFetchTracker {
    scope: BatchScope,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) pending: BTreeSet<WorktreeId>,
    pub(super) total: usize,
    pub(super) completed: usize,
    pub(super) failed: usize,
    pub(super) skipped: usize,
    pub(super) cancelled_count: usize,
    pub(super) cancelling: bool,
}

impl BatchFetchTracker {
    pub(super) fn snapshot(&self) -> BatchFetchProgress {
        BatchFetchProgress {
            all_repositories: self.scope == BatchScope::All,
            label: match &self.scope {
                BatchScope::All => tr!(SYNC_ALL_REPOSITORIES).to_owned(),
                BatchScope::Named(label) => label.clone(),
                BatchScope::Multiple => tr!(SYNC_MULTIPLE_GROUPS).to_owned(),
            },
            total: self.total,
            completed: self.completed,
            failed: self.failed,
            skipped: self.skipped,
            cancelling: self.cancelling,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RepoRow {
    pub target: WorktreeTarget,
    pub name: String,
    pub name_lower: String,
    pub path_lower: String,
    pub branch: String,
    pub upstream: Option<String>,
    pub upstream_is_local: bool,
    pub counts: Option<SyncCounts>,
    /// Current branch counts remain separate from the repository-wide summary.
    pub branch_summary: Option<Arc<BranchSummary>>,
    pub summary_failed: bool,
    summary_request: u64,
    summary_owner: Option<Arc<()>>,
    summary_checked: Option<Instant>,
    /// 工作区本地未提交改动数（由后台轻量 `dirty` 池或当前选中仓的 `staging::changes` 异步更新）。
    pub local_changes: Option<git::LocalChangesCount>,
    /// 该仓库关联的额外 linked worktree 数量（由状态读出的 `<common_dir>/worktrees` 零子进程维护）。
    pub linked_worktree_count: usize,
    pub issue: Option<String>,
    pub historical: bool,
    pub historical_at: Option<SystemTime>,
    pub loading: bool,
    pub fetching: bool,
    auto_fetching: bool,
    pub stale: bool,
    pub last_fetch: Option<SystemTime>,
    fetch_time_loaded: bool,
    snapshot: Option<SyncSnapshot>,
    // A clone may already have a Git directory while HEAD is still unreadable.
    awaiting_head: bool,
    read_limited_at: Option<Instant>,
    common: Option<PathBuf>,
    stamp: Option<git::RepoStateStamp>,
    db_lookup_key: Option<(OsString, UpstreamConfig, OsString)>,
    read_again: Option<StatusRead>,
    dirty_loading: bool,
    dirty_read_again: bool,
    pub(super) dirty_stale: bool,
    failure: Option<(SyncStatus, String)>,
    confirmed: Option<HistoricalCounts>,
    receipt: Option<Receipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusRead {
    CheckStamp,
    Full,
}

#[derive(Clone, Debug)]
struct Receipt {
    config: UpstreamConfig,
    tracking: OsString,
    oid: String,
    at: SystemTime,
}

type Source<'a> = (&'a OsStr, &'a UpstreamConfig, Option<&'a OsStr>);

fn source(status: &SyncStatus) -> Option<Source<'_>> {
    let SyncStatus::Branch {
        branch_ref,
        upstream,
        ..
    } = status
    else {
        return None;
    };
    let (config, tracking) = match upstream {
        UpstreamStatus::Resolved {
            config,
            tracking_ref,
            ..
        } => (config, Some(tracking_ref.as_os_str())),
        UpstreamStatus::Unavailable {
            config,
            tracking_ref,
        }
        | UpstreamStatus::Deleted {
            config,
            tracking_ref,
        } => (config, tracking_ref.as_deref()),
        _ => return None,
    };
    Some((branch_ref.as_os_str(), config, tracking))
}

fn tracking(status: &SyncStatus) -> Option<(&UpstreamConfig, &OsStr)> {
    source(status).and_then(|(_, config, tracking)| tracking.map(|r| (config, r)))
}

fn display_ref(reference: &OsStr) -> String {
    let text = reference.to_string_lossy();
    text.strip_prefix("refs/heads/")
        .or_else(|| text.strip_prefix("refs/remotes/"))
        .unwrap_or(&text)
        .to_owned()
}

struct ParsedSyncStatus {
    branch: String,
    upstream: Option<String>,
    upstream_is_local: bool,
    counts: Option<SyncCounts>,
    issue: Option<String>,
}

fn parse_sync_status(snapshot: &SyncSnapshot) -> ParsedSyncStatus {
    let counts = snapshot.status.counts();
    let mut upstream_out = None;
    let mut upstream_is_local = false;
    let (branch, issue) = match &snapshot.status {
        SyncStatus::Branch {
            branch_ref,
            upstream,
            ..
        } => {
            if let Some((_, config, reference)) = source(&snapshot.status) {
                upstream_is_local = config.remote == ".";
                upstream_out = Some(reference.map(display_ref).unwrap_or_else(|| {
                    let name = display_ref(&config.merge_ref);
                    if config.remote == "." {
                        name
                    } else {
                        format!("{}/{name}", config.remote.to_string_lossy())
                    }
                }));
            }
            (
                display_ref(branch_ref),
                match upstream {
                    UpstreamStatus::NotConfigured => Some(tr!(COMMON_NO_UPSTREAM).to_owned()),
                    UpstreamStatus::Unavailable { .. } => {
                        Some(tr!(SYNC_UPSTREAM_REFERENCE_UNAVAILABLE).into())
                    }
                    UpstreamStatus::Deleted { .. } => Some(tr!(SYNC_UPSTREAM_DELETED).into()),
                    UpstreamStatus::ReadFailed { reason } => Some(reason.clone()),
                    UpstreamStatus::Resolved { comparison, .. } => {
                        comparison.as_ref().err().cloned()
                    }
                },
            )
        }
        SyncStatus::DetachedHead { head_oid } => (
            head_oid.chars().take(8).collect(),
            Some(tr!(COMMON_DETACHED_HEAD).into()),
        ),
        SyncStatus::UnbornBranch { branch_ref, .. } => {
            (display_ref(branch_ref), Some(tr!(COMMON_NO_COMMITS).into()))
        }
        SyncStatus::WorktreeUnavailable { reason } => (
            "—".into(),
            Some(tr_format!(SyncCannotAccessWorktree, reason)),
        ),
        SyncStatus::ReadFailed { reason } => ("—".into(), Some(reason.clone())),
    };
    ParsedSyncStatus {
        branch,
        upstream: upstream_out,
        upstream_is_local,
        counts,
        issue,
    }
}

/// The exact branch and upstream the user saw when requesting a Pull review.
/// Display labels and cached ahead/behind counts cannot identify a Git ref.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SidebarPull {
    target: WorktreeTarget,
    branch: OsString,
    upstream: UpstreamConfig,
}

impl SidebarPull {
    pub fn target(&self) -> &WorktreeTarget {
        &self.target
    }

    pub(super) fn matches_preview(&self, preview: &crate::branch_ops::RemotePreview) -> bool {
        preview.worktree() == &self.target
            && preview.is_current_branch()
            && preview.branch_ref() == self.branch
            && preview.remote() == self.upstream.remote
            && preview.remote_ref() == self.upstream.merge_ref
    }
}

/// Why the worktree has no reliable live ahead/behind counts. A status
/// still being read is not a failure and has no issue yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComparisonIssue {
    NoUpstream,
    MissingUpstream,
    DeletedUpstream,
    Detached,
    Unborn,
    Unavailable,
    FetchFailed,
    ReadFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryPhase {
    Missing,
    AwaitingHead,
    FollowUp,
}

impl RepoRow {
    pub fn unavailable(&self) -> bool {
        self.awaiting_head
            || matches!(
                self.snapshot.as_ref().map(|s| &s.status),
                Some(SyncStatus::WorktreeUnavailable { .. })
            )
    }

    pub fn repository_counts(&self) -> Option<SyncCounts> {
        self.branch_summary
            .as_ref()
            .map(|s| s.totals)
            .or_else(|| (self.summary_request == 0).then_some(self.counts).flatten())
    }

    pub fn branch_counts_stale(&self) -> bool {
        self.summary_failed || self.historical || self.failure.is_some()
    }

    pub fn summary_pending(&self) -> bool {
        self.summary_owner.is_some()
    }

    pub fn read_limit_issue(&self) -> Option<&str> {
        self.read_limited_at?;
        match &self.snapshot.as_ref()?.status {
            SyncStatus::WorktreeUnavailable { reason } => Some(reason),
            _ => None,
        }
    }

    fn can_auto_recheck(&self) -> bool {
        // Leave time for explicit retry and for a disconnected mount to settle.
        self.read_limited_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
    }

    pub fn comparison_issue(&self) -> Option<ComparisonIssue> {
        if self.read_limited_at.is_some() {
            return Some(ComparisonIssue::ReadFailed);
        }
        if self.historical || self.failure.is_some() {
            return Some(ComparisonIssue::FetchFailed);
        }
        if self.summary_failed && self.issue.is_none() {
            return Some(ComparisonIssue::ReadFailed);
        }
        if self.issue.is_none() && (self.counts.is_some() || !self.has_status()) {
            return None;
        }
        Some(match self.snapshot.as_ref().map(|s| &s.status) {
            Some(SyncStatus::Branch { upstream, .. }) => match upstream {
                UpstreamStatus::NotConfigured => ComparisonIssue::NoUpstream,
                UpstreamStatus::Unavailable { .. } => ComparisonIssue::MissingUpstream,
                UpstreamStatus::Deleted { .. } => ComparisonIssue::DeletedUpstream,
                _ => ComparisonIssue::ReadFailed,
            },
            Some(SyncStatus::DetachedHead { .. }) => ComparisonIssue::Detached,
            Some(SyncStatus::UnbornBranch { .. }) => ComparisonIssue::Unborn,
            Some(SyncStatus::WorktreeUnavailable { .. }) => ComparisonIssue::Unavailable,
            _ => ComparisonIssue::ReadFailed,
        })
    }

    /// Whether at least one sync snapshot has been loaded for this repository.
    pub fn has_status(&self) -> bool {
        self.snapshot.is_some()
    }

    pub(super) fn verified_head(&self) -> Option<&str> {
        match &self.snapshot.as_ref()?.status {
            SyncStatus::Branch { head_oid, .. } | SyncStatus::DetachedHead { head_oid } => {
                Some(head_oid)
            }
            _ => None,
        }
    }

    pub(super) fn matches_recovery_tip(&self, tip: &Commit) -> bool {
        if self.verified_head() != Some(tip.oid.as_str()) {
            return false;
        }
        let name = match self.snapshot.as_ref().map(|s| &s.status) {
            Some(SyncStatus::Branch { branch_ref, .. }) => branch_ref
                .to_str()
                .and_then(|s| s.strip_prefix("refs/heads/")),
            Some(SyncStatus::DetachedHead { .. }) => Some("HEAD"),
            _ => None,
        };
        tip.refs
            .first()
            .is_some_and(|r| r.kind == CommitRefKind::Head && Some(r.name.as_str()) == name)
    }

    /// 仓库是否正在后台统计本地未提交改动数。
    pub fn is_dirty_loading(&self) -> bool {
        self.dirty_loading
    }

    /// 仓库的本地改动数是否尚未扫描或已过期待按需补扫。
    pub fn is_dirty_unscanned(&self) -> bool {
        !self.unavailable()
            && !self.dirty_loading
            && (self.dirty_stale || self.local_changes.is_none())
    }

    /// 仓库是否正在后台静默自动获取远端更新。
    pub fn is_auto_fetching(&self) -> bool {
        self.auto_fetching
    }

    #[doc(hidden)]
    pub fn test_stub(target: WorktreeTarget) -> Self {
        Self::new(target)
    }

    #[doc(hidden)]
    pub fn test_with_status(target: WorktreeTarget, status: SyncStatus) -> Self {
        let mut row = Self::new(target.clone());
        row.snapshot = Some(SyncSnapshot {
            worktree: target,
            status,
        });
        row.publish();
        row
    }

    pub(super) fn new(target: WorktreeTarget) -> Self {
        let name = target
            .root
            .file_name()
            .unwrap_or(target.root.as_os_str())
            .to_string_lossy()
            .into_owned();
        let name_lower = name.to_lowercase();
        let path_lower = target.root.to_string_lossy().to_lowercase();
        Self {
            target,
            name,
            name_lower,
            path_lower,
            branch: "—".into(),
            upstream: None,
            upstream_is_local: false,
            counts: None,
            branch_summary: None,
            summary_failed: false,
            summary_request: 0,
            summary_owner: None,
            summary_checked: None,
            local_changes: None,
            linked_worktree_count: 0,
            issue: None,
            historical: false,
            historical_at: None,
            loading: false,
            fetching: false,
            auto_fetching: false,
            stale: false,
            last_fetch: None,
            fetch_time_loaded: false,
            snapshot: None,
            awaiting_head: false,
            read_limited_at: None,
            common: None,
            stamp: None,
            db_lookup_key: None,
            read_again: None,
            dirty_loading: false,
            dirty_read_again: false,
            dirty_stale: false,
            failure: None,
            confirmed: None,
            receipt: None,
        }
    }

    fn publish(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let parsed = parse_sync_status(snapshot);
        self.counts = parsed.counts;
        self.upstream = parsed.upstream;
        self.upstream_is_local = parsed.upstream_is_local;
        self.historical = false;
        self.historical_at = None;
        self.branch = parsed.branch;
        self.issue = parsed.issue;
        // A fetch attempted during a rebuild can fail before it contacts any
        // remote. Keep the local diagnosis and do not revive previous counts.
        if self.unavailable() {
            self.failure = None;
            self.branch_summary = None;
            self.local_changes = None;
            return;
        }
        if let Some((previous, message)) = &self.failure {
            if *previous == snapshot.status
                || (source(previous).is_some() && source(previous) == source(&snapshot.status))
            {
                self.issue = Some(tr_format!(SyncFetchFailed, message));
                self.counts = self.confirmed.as_ref().map(|c| c.counts);
                self.historical_at = self.confirmed.as_ref().map(|c| c.at);
                self.historical = self.counts.is_some();
            } else {
                self.failure = None;
            }
        }
    }
}

impl Workspace {
    /// Refresh labels once per language change. Dismiss transient notices but
    /// keep operation failures and their original Git diagnostics available.
    pub fn on_language_changed(&mut self) {
        self.message = None;
        self.daily.notice = None;
        if let Some(group) = self.groups.iter_mut().find(|group| group.id.is_none()) {
            group.name = tr!(UNGROUPED).into();
        }
        let mut retry = Vec::new();
        for repo in &mut self.repos {
            match repo.comparison_issue() {
                // Some read errors already contain formatted paths and OS errors.
                // Retry only these local reads on the existing status pool.
                Some(ComparisonIssue::Unavailable | ComparisonIssue::ReadFailed) => {
                    retry.push(repo.target.id);
                }
                Some(_) => repo.publish(),
                None => {}
            }
        }
        for id in retry {
            self.start_status(id);
        }
        if let Some(linked) = &mut self.active_linked
            && let Some(snapshot) = &linked.snapshot
        {
            if matches!(
                snapshot.status,
                SyncStatus::WorktreeUnavailable { .. } | SyncStatus::ReadFailed { .. }
            ) {
                self.load_active_linked_status();
            } else {
                linked.issue = parse_sync_status(snapshot).issue;
            }
        }
        self.bump_board_version();
    }

    pub(super) fn start_status(&mut self, id: WorktreeId) {
        self.start_status_inner(id, StatusRead::Full);
    }

    /// A linked checkout has an independent root despite sharing its owner's id.
    pub fn active_repo_unavailable(&self) -> bool {
        self.active_linked.is_none()
            && self
                .selected
                .and_then(|id| self.repo(id))
                .is_some_and(RepoRow::unavailable)
    }

    pub fn recheck_unavailable(&mut self, id: WorktreeId) {
        if self.repo(id).is_some_and(|r| r.unavailable() && !r.loading) {
            self.start_status(id);
        }
    }

    pub fn recovery_phase(&self) -> Option<RecoveryPhase> {
        if self.active_linked.is_some() {
            return None;
        }
        let row = self.repo(self.selected?)?;
        if row.awaiting_head {
            Some(RecoveryPhase::AwaitingHead)
        } else if row.unavailable() {
            Some(RecoveryPhase::Missing)
        } else if !self.refresh.recovering.is_empty() {
            Some(RecoveryPhase::FollowUp)
        } else {
            None
        }
    }

    // A build may finish the active checkout before its siblings. Capture
    // the affected registrations once, then only revisit outstanding paths.
    fn recheck_missing_siblings(&mut self, id: WorktreeId) {
        self.refresh.recovering = self
            .nested
            .values()
            .filter(|parent| parent.children.contains(&id))
            .flat_map(|parent| parent.children.iter().copied())
            .filter_map(|child| {
                self.repo(child)
                    .filter(|r| r.unavailable())
                    .map(|r| (child, r.target.clone()))
            })
            .collect();
        self.recheck_recovery();
    }

    pub fn recheck_recovery(&mut self) {
        if self.active_linked.is_some() {
            return;
        }
        if let Some(id) = self.selected
            && self.active_repo_unavailable()
        {
            if self.repo(id).is_some_and(RepoRow::can_auto_recheck) {
                self.recheck_unavailable(id);
            }
            return;
        }
        let pending = self.refresh.recovering.keys().copied().collect::<Vec<_>>();
        for id in pending {
            match self.repo(id) {
                Some(row) if self.refresh.recovering.get(&id) == Some(&row.target) => {
                    if !row.loading && row.can_auto_recheck() {
                        self.start_status_if_changed(id);
                    }
                }
                _ => {
                    self.refresh.recovering.remove(&id);
                }
            }
        }
    }

    fn checkout_recovered(&mut self, target: &WorktreeTarget, unborn: bool) {
        if self.active_target() == Some(target) {
            self.resume_checkout();
            self.recheck_missing_siblings(target.id);
            // A real empty repository should open immediately. A clone can
            // also look unborn just before its first branch is installed.
            if unborn {
                self.refresh.recovering.insert(target.id, target.clone());
            }
        } else {
            self.start_dirty_check(target.id);
        }
    }

    // The checkout may have disappeared between the last sidebar check and
    // opening a tab. Resolve that on the status worker, never from error text.
    pub(super) fn check_active_root_after_error(&mut self) {
        if self.active_linked.is_none()
            && let Some(id) = self.selected
            && self
                .repo(id)
                .is_some_and(|r| !r.unavailable() && !r.loading)
        {
            self.start_status(id);
        }
    }

    /// 在独立低并发 `dirty` 线程池异步统计仓库本地改动数，避免阻塞 UI 与核心同步池。
    pub(super) fn start_dirty_check(&mut self, id: WorktreeId) {
        let Some(row) = self.repo_mut(id) else {
            return;
        };
        // Recovery schedules this once the status worker confirms the root.
        if row.unavailable() {
            return;
        }
        row.dirty_stale = false;
        if row.dirty_loading {
            row.dirty_read_again = true;
            return;
        }
        row.dirty_loading = true;
        let revision = row.target.path_revision;
        self.enqueue_row(Kind::Dirty, id, revision);
    }

    fn run_dirty(&mut self, id: WorktreeId) {
        let row = self.repo_mut(id).expect("queued worktree");
        row.dirty_read_again = false;
        let target = row.target.clone();
        let expired = target.clone();
        self.runtime.dirty.read_guarded(
            runtime::STATUS_LIMIT,
            move |reason| Event::DirtyCount {
                target: expired,
                result: Err(reason),
            },
            move || {
                let result = git::read_local_changes_count(&target.root);
                Event::DirtyCount { target, result }
            },
        );
    }

    /// 将待补扫仓库入队并以极低并发滑窗（至多同时 2 个）在后台静默检查，避免冷启动或切回时争抢线程池。
    pub(super) fn enqueue_background_dirty(
        &mut self,
        ids: impl IntoIterator<Item = WorktreeId>,
        notify_on_start: bool,
    ) {
        let was_scanning = self.is_background_dirty_scanning();
        let selected = self.selected;
        for id in ids {
            if Some(id) == selected {
                continue;
            }
            if !self.repo(id).is_some_and(RepoRow::is_dirty_unscanned) {
                continue;
            }
            if self.background_dirty_in_flight.contains(&id)
                || !self.background_dirty_queued.insert(id)
            {
                continue;
            }
            self.background_dirty_queue.push_back(id);
        }
        self.pump_background_dirty();
        if notify_on_start && was_scanning != self.is_background_dirty_scanning() {
            self.bump_board_version();
        }
    }

    fn pump_background_dirty(&mut self) {
        let selected = self.selected;
        while self.background_dirty_in_flight.len() < BACKGROUND_DIRTY_MAX_IN_FLIGHT {
            let Some(id) = self.background_dirty_queue.pop_front() else {
                break;
            };
            self.background_dirty_queued.remove(&id);
            if Some(id) == selected {
                continue;
            }
            if !self.repo(id).is_some_and(RepoRow::is_dirty_unscanned) {
                continue;
            }
            self.background_dirty_in_flight.insert(id);
            self.start_dirty_check(id);
        }
    }

    pub(super) fn apply_dirty_count(
        &mut self,
        target: WorktreeTarget,
        result: Result<git::LocalChangesCount, String>,
    ) {
        let was_bg = self.background_dirty_in_flight.remove(&target.id);
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            if was_bg {
                self.pump_background_dirty();
                if !self.is_background_dirty_scanning() {
                    self.last_background_dirty_sweep = Some(Instant::now());
                    self.bump_board_version();
                }
            }
            return;
        };
        row.dirty_loading = false;
        row.dirty_stale = false;
        if std::mem::take(&mut row.dirty_read_again) {
            self.start_dirty_check(target.id);
            if was_bg {
                self.pump_background_dirty();
                if !self.is_background_dirty_scanning() {
                    self.last_background_dirty_sweep = Some(Instant::now());
                    self.bump_board_version();
                }
            }
            return;
        }
        let next = result.ok().filter(|_| !row.unavailable());
        let prev_visible = row.local_changes.filter(|c| c.files > 0);
        let next_visible = next.filter(|c| c.files > 0);
        row.local_changes = next;
        if was_bg {
            self.pump_background_dirty();
        }
        let finished_bg = was_bg && !self.is_background_dirty_scanning();
        if finished_bg {
            self.last_background_dirty_sweep = Some(Instant::now());
        }
        // 仅当视觉可见的本地改动数或冲突状态发生变化时才触发侧边栏缓存重建与重绘，
        // 避免数百个干净子仓扫描完成时引发无谓 UI 刷新；滑窗全部收尾时统一刷新一次。
        if prev_visible != next_visible || finished_bg {
            self.bump_board_version();
        }
    }

    /// 将当前选中仓或关联工作树已精确读取的 `ChangesSnapshot` 改动数零成本同步至侧边栏与 Worktree 面板缓存。
    pub(super) fn sync_row_local_changes(
        &mut self,
        target: &WorktreeTarget,
        count: git::LocalChangesCount,
    ) {
        if self.repo_ops.worktrees_owner == Some(target.id) {
            self.repo_ops
                .worktree_metrics
                .entry(target.root.clone())
                .or_default()
                .local_changes = Some(count);
        }
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == *target) else {
            return;
        };
        row.dirty_stale = false;
        let prev_visible = row.local_changes.filter(|c| c.files > 0);
        let next_visible = (count.files > 0).then_some(count);
        row.local_changes = Some(count);
        if prev_visible != next_visible {
            self.bump_board_version();
        }
    }

    pub(super) fn load_active_linked_status(&mut self) {
        let Some(target) = self
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.selected)
            .map(|w| w.target.clone())
        else {
            return;
        };
        let request = self.next_id();
        self.latest_active_linked_status_request
            .store(request, Ordering::Relaxed);
        if let Some(linked) = &mut self.active_linked {
            linked.loading = true;
        }
        let latest = self.latest_active_linked_status_request.clone();
        let expired = target.clone();
        self.runtime.active.read_latest(
            ReadKey::LinkedStatus,
            latest,
            request,
            move |reason| Event::ActiveLinkedStatus {
                request,
                target: expired.clone(),
                snapshot: SyncSnapshot {
                    worktree: expired,
                    status: SyncStatus::ReadFailed { reason },
                },
            },
            move || {
                let snapshot = git::read_sync(&target);
                Event::ActiveLinkedStatus {
                    request,
                    target,
                    snapshot,
                }
            },
        );
    }

    pub(super) fn apply_active_linked_status(
        &mut self,
        request: u64,
        target: WorktreeTarget,
        snapshot: SyncSnapshot,
    ) {
        if self
            .latest_active_linked_status_request
            .load(Ordering::Relaxed)
            != request
        {
            return;
        }
        let Some(linked) = self
            .active_linked
            .as_mut()
            .filter(|w| Some(w.owner_id) == self.selected && w.target == target)
        else {
            return;
        };
        linked.loading = false;
        let parsed = parse_sync_status(&snapshot);
        linked.branch = parsed.branch;
        linked.upstream = parsed.upstream;
        linked.upstream_is_local = parsed.upstream_is_local;
        linked.counts = parsed.counts;
        linked.issue = parsed.issue;
        linked.snapshot = Some(snapshot);
    }

    /// Refreshes `id` only if its lightweight `.git` fingerprint changed since the last read.
    pub(super) fn start_status_if_changed(&mut self, id: WorktreeId) {
        self.start_status_inner(id, StatusRead::CheckStamp);
    }

    fn start_status_inner(&mut self, id: WorktreeId, mode: StatusRead) {
        let Some(row) = self.repo_mut(id) else {
            return;
        };
        row.stale = false;
        if row.loading {
            // Merge repeated focus checks without turning them into forced Git
            // reads. A refresh requested by a write or fetch must still win.
            if row.read_again != Some(StatusRead::Full) {
                row.read_again = Some(mode);
            }
            return;
        }
        row.loading = true;
        row.read_again = Some(mode);
        let revision = row.target.path_revision;
        let recovering = row.unavailable() || self.refresh.recovering.contains_key(&id);
        self.enqueue_row(
            if recovering {
                Kind::Recover
            } else {
                Kind::Status
            },
            id,
            revision,
        );
    }

    fn run_status(&mut self, id: WorktreeId, recovering: bool) {
        let selected = self.selected == Some(id);
        let row = self.repo_mut(id).expect("queued worktree");
        let mode = row.read_again.take().expect("queued status mode");
        let target = row.target.clone();
        let stamp = if mode == StatusRead::CheckStamp && row.has_status() {
            row.stamp.clone()
        } else {
            None
        };
        let combine = !selected && recovering && row.unavailable() && !row.fetching;
        if selected && recovering && row.unavailable() && row.read_limit_issue().is_none() {
            self.prepare_recovery_history(&target);
        }
        let pool = if selected {
            &self.runtime.active
        } else if recovering {
            &self.runtime.recovery
        } else {
            &self.runtime.status
        };
        let expired = target.clone();
        pool.read_guarded(
            runtime::STATUS_LIMIT,
            move |reason| Event::Status {
                summary: None,
                limited: true,
                snapshot: SyncSnapshot {
                    worktree: expired,
                    status: SyncStatus::WorktreeUnavailable { reason },
                },
                common: None,
                stamp: None,
                linked_worktree_count: 0,
            },
            move || {
                if let Some(prev_stamp) = stamp
                    && prev_stamp.is_unchanged()
                {
                    return Event::StatusUnchanged { target };
                }
                let (result, summary) =
                    if combine && let Some((result, summary)) = git::read_recovered(&target) {
                        (result, Some(Arc::new(summary)))
                    } else {
                        (git::read_sync_with_common(&target), None)
                    };
                Event::Status {
                    summary,
                    limited: false,
                    common: result.common,
                    snapshot: result.snapshot,
                    stamp: result.stamp,
                    linked_worktree_count: result.linked_worktree_count,
                }
            },
        );
    }

    pub(super) fn load_branch_counts(&mut self, id: WorktreeId) {
        let request = self.next_id();
        let Some(row) = self.repo_mut(id) else { return };
        // The root check has already failed on the status worker. Running
        // another Git command here would enqueue one failure per missing
        // checkout, delay live repositories and leave a stale summary usable
        // until that command returns. Invalidate any in-flight summary now.
        if row.unavailable() {
            row.summary_request = request;
            row.summary_owner = None;
            row.summary_failed = true;
            row.summary_checked = None;
            return;
        }
        if row.fetching {
            return;
        }
        row.summary_request = request;
        row.summary_owner = Some(Arc::new(()));
        self.enqueue_row(Kind::Counts, id, request);
    }

    fn run_branch_counts(&self, id: WorktreeId) {
        let row = self.repo(id).expect("queued worktree");
        let request = row.summary_request;
        let target = row.target.clone();
        let previous = row.branch_summary.clone();
        let weak = Arc::downgrade(row.summary_owner.as_ref().expect("queued summary"));
        let expired = target.clone();
        self.runtime.branch_counts.read_guarded(
            runtime::STATUS_LIMIT,
            move |_| Event::BranchCounts {
                target: expired,
                request,
                summary: None,
            },
            move || {
                // Superseded summaries still release their ticket. The request ID
                // prevents a late result from updating the current summary.
                let summary =
                    git::auto_fetch::with_timeout(weak.clone(), Duration::from_secs(5), || {
                        if weak.strong_count() == 0 {
                            None
                        } else {
                            read_summary(&target, previous.as_deref())
                        }
                    });
                let summary = summary.map(|next| match previous {
                    Some(old) if *old == next => old,
                    _ => Arc::new(next),
                });
                Event::BranchCounts {
                    target,
                    request,
                    summary,
                }
            },
        );
    }

    pub(super) fn apply_branch_counts(
        &mut self,
        target: WorktreeTarget,
        request: u64,
        summary: Option<Arc<BranchSummary>>,
    ) {
        let Some(row) = self
            .repo_mut(target.id)
            .filter(|r| r.target == target && r.summary_request == request)
        else {
            return;
        };
        row.summary_owner = None;
        row.summary_checked = Some(Instant::now());
        let was_failed = row.summary_failed;
        row.summary_failed = summary.is_none();
        if let Some(next) = summary {
            if !was_failed
                && row
                    .branch_summary
                    .as_ref()
                    .is_some_and(|old| Arc::ptr_eq(old, &next))
            {
                return;
            }
            row.branch_summary = Some(next);
        }
        self.bump_board_version();
    }

    pub(super) fn apply_status_unchanged(&mut self, target: WorktreeTarget) {
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            return;
        };
        row.loading = false;
        row.stale = false;
        if let Some(mode) = row.read_again.take() {
            self.start_status_inner(target.id, mode);
        } else if !row.summary_pending()
            && row
                .summary_checked
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(15))
        {
            self.load_branch_counts(target.id);
        }
        self.resume_refresh_probe(target.id);
    }

    pub(super) fn apply_status(
        &mut self,
        snapshot: SyncSnapshot,
        common: Option<PathBuf>,
        stamp: Option<git::RepoStateStamp>,
        linked_worktree_count: usize,
        limited: bool,
        summary: Option<Arc<BranchSummary>>,
    ) {
        let target = snapshot.worktree.clone();
        let Some(index) = self.repo_index(target.id) else {
            return;
        };
        let row = &mut self.repos[index];
        if row.target != target {
            return;
        }
        let location_changed = row.common != common;
        let linked_changed = row.linked_worktree_count != linked_worktree_count;
        if location_changed {
            self.worktrees_by_common.take();
        }
        row.loading = false;
        row.stale = false;
        row.linked_worktree_count = linked_worktree_count;
        if common.is_some() {
            row.common = common.clone();
        }
        if row
            .read_again
            .take()
            .is_some_and(|mode| !limited || mode == StatusRead::Full)
        {
            // The stamp did not match. Don't compare against the old stamp
            // again after an actual change, even for a pending focus check.
            self.start_status(target.id);
            return;
        }
        let was_unavailable = row.unavailable();
        let limit_changed = row.read_limited_at.is_some() != limited;
        row.read_limited_at = limited.then(Instant::now);
        if was_unavailable
            && !limit_changed
            && self.selected != Some(target.id)
            && row.snapshot.as_ref() == Some(&snapshot)
            && !location_changed
            && !linked_changed
            && row.receipt.is_none()
        {
            // An unchanged failed sibling has no visible progress indicator.
            // Keep its diagnostic and leave the rest of the board intact.
            return;
        }
        row.awaiting_head =
            was_unavailable && matches!(snapshot.status, SyncStatus::ReadFailed { .. });
        let unborn = matches!(snapshot.status, SyncStatus::UnbornBranch { .. });
        let tracking_changed =
            row.snapshot.as_ref().and_then(|s| tracking(&s.status)) != tracking(&snapshot.status);
        if tracking_changed {
            row.last_fetch = None;
            row.fetch_time_loaded = false;
        }
        if row.snapshot.as_ref().and_then(|s| source(&s.status)) != source(&snapshot.status) {
            row.confirmed = None;
        }
        let verified = match (row.receipt.take(), &snapshot.status) {
            (
                Some(receipt),
                SyncStatus::Branch {
                    upstream:
                        UpstreamStatus::Resolved {
                            config,
                            tracking_ref,
                            oid,
                            comparison: Ok(counts),
                        },
                    ..
                },
            ) if receipt.config == *config
                && receipt.tracking == *tracking_ref
                && receipt.oid == *oid =>
            {
                Some(HistoricalCounts {
                    at: receipt.at,
                    counts: *counts,
                })
            }
            _ => None,
        };
        let lookup = source(&snapshot.status)
            .and_then(|(branch, c, r)| r.map(|r| (branch.to_owned(), c.clone(), r.to_owned())));
        row.common = common;
        row.stamp = stamp;
        row.snapshot = Some(snapshot);
        row.publish();
        let unavailable = row.unavailable();
        let combined = if let Some(summary) = summary
            .filter(|s| was_unavailable && !unavailable && !row.fetching && s.target == target)
        {
            row.branch_summary = Some(summary);
            row.summary_checked = Some(Instant::now());
            row.summary_failed = false;
            true
        } else {
            false
        };
        if unavailable && self.selected == Some(target.id) {
            self.cancel_recovery_history();
        }
        if tracking_changed {
            self.auto_fetch_records.remove(&target.id);
        }
        self.bump_board_version();
        if !combined {
            self.load_branch_counts(target.id);
        }
        let finished =
            !unavailable && !unborn && self.refresh.recovering.remove(&target.id).is_some();
        if unavailable && !was_unavailable {
            self.browse.invalidate_checkout(&target);
            if self.active_target() == Some(&target) {
                self.suspend_checkout();
            }
        } else if !unavailable && was_unavailable {
            self.checkout_recovered(&target, unborn);
        } else if finished && self.active_target() == Some(&target) {
            self.probe_refresh(false);
            self.load_working_changes();
        }
        self.resume_refresh_probe(target.id);
        match lookup {
            Some(key) => {
                let needs_db = verified.is_some()
                    || self
                        .repo(target.id)
                        .is_none_or(|r| r.db_lookup_key.as_ref() != Some(&key));
                if needs_db {
                    if let Some(row) = self.repo_mut(target.id) {
                        row.db_lookup_key = Some(key.clone());
                        row.fetch_time_loaded = false;
                    }
                    let (branch, config, tracking) = key;
                    self.runtime.store(move |db| {
                        if let Some(sample) = verified {
                            db.record_comparison(
                                &target,
                                &branch,
                                &config,
                                &tracking,
                                sample.at,
                                sample.counts,
                            )
                            .map_err(|e| e.to_string())?;
                        }
                        let at = db
                            .last_fetch_success(&target, &config, &tracking)
                            .map_err(|e| e.to_string())?;
                        let comparison = db
                            .last_comparison(&target, &branch, &config, &tracking)
                            .map_err(|e| e.to_string())?
                            .map(|sample| (branch, sample));
                        Ok(Event::FetchTime {
                            target,
                            config,
                            tracking,
                            at,
                            comparison,
                        })
                    });
                } else if self.selected == Some(target.id)
                    && self.repo(target.id).is_some_and(|r| r.fetch_time_loaded)
                {
                    self.maybe_auto_fetch_selected();
                }
            }
            None => {
                if let Some(row) = self.repo_mut(target.id) {
                    row.db_lookup_key = None;
                    row.fetch_time_loaded = true;
                }
                if self.selected == Some(target.id) {
                    self.maybe_auto_fetch_selected();
                }
            }
        }
    }

    pub(super) fn apply_time(
        &mut self,
        target: WorktreeTarget,
        config: UpstreamConfig,
        reference: OsString,
        at: Option<SystemTime>,
        comparison: Option<(OsString, HistoricalCounts)>,
    ) {
        let mut matched = false;
        if let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target)
            && row.snapshot.as_ref().and_then(|s| tracking(&s.status))
                == Some((&config, reference.as_os_str()))
        {
            matched = true;
            row.fetch_time_loaded = true;
            let prev_fetch = row.last_fetch;
            let prev_confirmed = row.confirmed;
            row.last_fetch = row.last_fetch.max(at);
            if let Some((branch, sample)) = comparison
                && row
                    .snapshot
                    .as_ref()
                    .and_then(|s| source(&s.status))
                    .is_some_and(|(b, _, _)| b == branch)
                && row.confirmed.as_ref().is_none_or(|old| old.at <= sample.at)
            {
                row.confirmed = Some(sample);
            }
            if row.last_fetch != prev_fetch || row.confirmed != prev_confirmed {
                row.publish();
                self.bump_board_version();
            }
        }
        if matched && self.selected == Some(target.id) {
            self.maybe_auto_fetch_selected();
        }
    }

    pub fn can_review_summary(&self, summary: &Arc<BranchSummary>) -> bool {
        self.active_target() == Some(&summary.target) && self.summary_is_current(summary)
    }

    pub fn summary_is_current(&self, summary: &Arc<BranchSummary>) -> bool {
        self.repo(summary.target.id).is_some_and(|row| {
            row.target == summary.target
                && !row.fetching
                && !row.branch_counts_stale()
                && !self.writing(row.target.id)
                && row
                    .branch_summary
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, summary))
        })
    }

    pub fn sidebar_pull(&self, id: WorktreeId) -> Option<SidebarPull> {
        let row = self.repo(id)?;
        if row.fetching || self.writing(id) || (self.selected == Some(id) && self.daily.preparing) {
            return None;
        }
        let (branch, upstream, _) = source(&row.snapshot.as_ref()?.status)?;
        Some(SidebarPull {
            target: row.target.clone(),
            branch: branch.to_owned(),
            upstream: upstream.clone(),
        })
    }

    pub fn batch_fetch_progress(&self) -> Option<BatchFetchProgress> {
        self.batch_fetch.as_ref().map(BatchFetchTracker::snapshot)
    }

    pub fn can_fetch_all_repositories(&self) -> bool {
        self.ready && !self.repos.is_empty() && self.batch_fetch.is_none()
    }

    pub fn can_extend_batch_fetch(&self) -> bool {
        self.batch_fetch
            .as_ref()
            .is_none_or(|batch| !batch.cancelling && batch.scope != BatchScope::All)
    }

    pub(super) fn start_batch_fetch(&mut self, scope: BatchScope, ids: Vec<WorktreeId>) {
        if ids.is_empty() || !self.can_extend_batch_fetch() {
            return;
        }
        // A manual batch supersedes any delayed or queued foreground work.
        self.cancel_focus_fetch();
        let cancel = self
            .batch_fetch
            .as_ref()
            .map(|batch| batch.cancel.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let (queued, skipped) = self.enqueue_fetches(ids, Some(cancel.clone()));
        if queued.is_empty() {
            if scope == BatchScope::All {
                self.message = Some(tr!(SYNC_NO_REPOSITORIES_TO_FETCH).to_owned());
            }
            return;
        }

        if let Some(tracker) = self.batch_fetch.as_mut() {
            if tracker.scope != scope {
                tracker.scope = BatchScope::Multiple;
            }
            for id in queued {
                if tracker.pending.insert(id) {
                    tracker.total += 1;
                }
            }
            tracker.skipped += skipped;
        } else {
            self.batch_fetch = Some(BatchFetchTracker {
                scope,
                cancel,
                total: queued.len(),
                pending: queued.into_iter().collect(),
                completed: 0,
                failed: 0,
                skipped,
                cancelled_count: 0,
                cancelling: false,
            });
        }
    }

    pub(super) fn cancel_batch_fetch(&mut self) {
        let Some(tracker) = self.batch_fetch.as_mut() else {
            return;
        };
        if tracker.cancelling {
            return;
        }
        tracker.cancelling = true;
        tracker.cancel.store(true, Ordering::Relaxed);
        self.bump_board_version();
    }

    pub(super) fn apply_fetch_cancelled(&mut self, target: WorktreeTarget) {
        if let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) {
            row.fetching = false;
        }
        self.record_batch_fetch_settlement(target.id, false, true);
        self.bump_board_version();
    }

    fn record_batch_fetch_settlement(&mut self, id: WorktreeId, failed: bool, cancelled: bool) {
        let finished_notice = if let Some(tracker) = self.batch_fetch.as_mut() {
            if !tracker.pending.remove(&id) {
                return;
            }
            if cancelled {
                tracker.cancelled_count += 1;
            } else {
                tracker.completed += 1;
                if failed {
                    tracker.failed += 1;
                }
            }
            if tracker.pending.is_empty() {
                let notice = tracker.cancelling.then(|| {
                    tr_format!(
                        SyncCancelledBatchFetchFinishedSkipped,
                        completed = tracker.completed,
                        total = tracker.total,
                        cancelled_count = tracker.cancelled_count
                    )
                });
                Some(notice)
            } else {
                None
            }
        } else {
            return;
        };
        if let Some(notice) = finished_notice {
            self.batch_fetch = None;
            if let Some(text) = notice {
                self.message = Some(text);
            }
        }
    }

    pub(super) fn start_fetch(&mut self, id: WorktreeId) {
        self.enqueue_fetches([id], None);
    }

    /// 对单个仓库执行全量远端获取（拉取所有远端分支与标签，并清理远端已删除分支）。
    pub(super) fn start_fetch_all(&mut self, id: WorktreeId) {
        let common = self.repo(id).and_then(|row| row.common.as_ref()).cloned();
        if self.writes.iter().any(|(other, write)| {
            write.running()
                && (*other == id
                    || common.is_some()
                        && self.repo(*other).and_then(|r| r.common.as_ref()) == common.as_ref())
        }) {
            if self.selected == Some(id) {
                self.message = Some(tr!(SYNC_FETCH_AGAIN_WHEN_WRITE_OPERATION_FINISHES).into());
            }
            return;
        }
        // Prevent concurrent `git fetch --prune` across linked worktrees sharing a common Git dir.
        if let Some(ref common_dir) = common
            && self
                .repos
                .iter()
                .any(|r| r.target.id != id && r.fetching && r.common.as_ref() == Some(common_dir))
        {
            if self.selected == Some(id) {
                self.message =
                    Some(tr!(SYNC_LINKED_WORKTREE_FETCHING_REMOTE_REFERENCES_PLEASE_WAIT).into());
            }
            return;
        }
        let Some(row) = self.repo(id) else {
            return;
        };
        if row.fetching {
            return;
        }
        let target = row.target.clone();
        self.cancel_queued_auto_fetch_for(id, common.as_deref());
        let auto_fetch_barriers = self.in_flight_auto_fetch_barriers(id, common.as_deref());
        if let Some(row) = self.repo_mut(id) {
            row.fetching = true;
        }
        self.bump_board_version();
        let fetch = self.runtime.fetch.clone();
        self.runtime.status.execute(move || {
            let result = git::read_sync_with_common(&target);
            let mut before = result.snapshot;
            let mut common = result.common;
            fetch.run(move || {
                if !auto_fetch_barriers.is_empty() {
                    for barrier in &auto_fetch_barriers {
                        barrier.wait();
                    }
                    let refreshed = git::read_sync_with_common(&target);
                    before = refreshed.snapshot;
                    common = refreshed.common;
                }
                let result = git::fetch_all_remotes(&before);
                Event::FetchedAll {
                    before,
                    common,
                    result,
                    at: SystemTime::now(),
                    silent: false,
                }
            });
        });
    }

    /// A batch fetch writes all configured tracking refs. Reserve each common
    /// directory once, even for worktrees tracking different branches.
    fn enqueue_fetches(
        &mut self,
        ids: impl IntoIterator<Item = WorktreeId>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> (Vec<WorktreeId>, usize) {
        let writing: BTreeSet<_> = self
            .writes
            .iter()
            .filter(|(_, write)| write.running())
            .filter_map(|(&id, _)| self.repo(id)?.common.as_deref())
            .collect();
        let mut reserved: BTreeSet<&Path> = self
            .repos
            .iter()
            .filter(|row| row.fetching)
            .filter_map(|row| row.common.as_deref())
            .collect();
        let mut seen = BTreeSet::new();
        let mut queued = Vec::new();
        let mut skipped = 0;
        let mut selected_busy = false;
        for id in ids {
            if !seen.insert(id) {
                continue;
            }
            let Some(row) = self.repo(id) else {
                continue;
            };
            if self.writing(id)
                || row
                    .common
                    .as_deref()
                    .is_some_and(|dir| writing.contains(dir))
            {
                selected_busy |= self.selected == Some(id);
                skipped += 1;
                continue;
            }
            if row.fetching
                || row
                    .common
                    .as_deref()
                    .is_some_and(|dir| !reserved.insert(dir))
            {
                skipped += 1;
                continue;
            }
            queued.push(id);
        }

        if selected_busy {
            self.message = Some(tr!(SYNC_FETCH_AGAIN_WHEN_WRITE_OPERATION_FINISHES).into());
        }
        for &id in &queued {
            let row = self.repo_mut(id).expect("registered worktree");
            row.fetching = true;
            let target = row.target.clone();
            let common = row.common.clone();
            self.cancel_queued_auto_fetch_for(id, common.as_deref());
            let barriers = self.in_flight_auto_fetch_barriers(id, common.as_deref());
            let cancel = cancel.clone();
            // Keep a large batch out of the local status pool. Read the branch
            // only once a fetch worker is available, after any automatic job exits.
            self.runtime.fetch.run(move || {
                let cancelled = || cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed));
                if cancelled() {
                    return Event::FetchCancelled { target };
                }
                for barrier in barriers {
                    barrier.wait();
                }
                if cancelled() {
                    return Event::FetchCancelled { target };
                }
                let read = git::read_sync_with_common(&target);
                if cancelled() {
                    return Event::FetchCancelled { target };
                }
                if cancel.is_some() {
                    // Match single-repository Fetch, preserving FETCH_HEAD in batches.
                    let result = git::fetch_all_remotes_silent(&read.snapshot);
                    return Event::FetchedAll {
                        before: read.snapshot,
                        common: read.common,
                        result,
                        at: SystemTime::now(),
                        silent: false,
                    };
                }
                let result = git::fetch_upstream(&read.snapshot);
                Event::Fetched {
                    before: read.snapshot,
                    common: read.common,
                    result,
                    at: SystemTime::now(),
                    silent: false,
                }
            });
        }
        if !queued.is_empty() {
            self.bump_board_version();
        }
        (queued, skipped)
    }

    // A batch may deliver many results in the same frame. Only visit the
    // linked worktrees of each result, not the entire board for each one.
    fn common_members(&self, common: &Path) -> &[WorktreeId] {
        self.worktrees_by_common
            .get_or_init(|| {
                let mut members = BTreeMap::<PathBuf, Vec<WorktreeId>>::new();
                for row in &self.repos {
                    if let Some(dir) = &row.common {
                        members.entry(dir.clone()).or_default().push(row.target.id);
                    }
                }
                members
            })
            .get(common)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub(super) fn related_worktrees(&self, target: &WorktreeTarget) -> Vec<WorktreeId> {
        // An active linked checkout shares its registered owner's ID but
        // has its own root and path revision. Include that owner's Git locks.
        let Some(row) = self.repo(target.id) else {
            return Vec::new();
        };
        match row.common.as_deref() {
            Some(common) => self.common_members(common).to_vec(),
            None if row.target == *target || self.active_target() == Some(target) => {
                vec![target.id]
            }
            None => Vec::new(),
        }
    }

    // A command reporting "up to date" can still follow an external fetch
    // or a branch switch. Refresh on a stale displayed snapshot too, keeping
    // the previous rows visible until the verified replacement arrives.
    fn refresh_fetch_results(&mut self, affected: Vec<WorktreeId>) {
        if self.selected.is_some_and(|id| affected.contains(&id)) {
            self.load_history();
            self.load_branches();
            if self.active_linked.is_some() {
                self.load_active_linked_status();
            }
        }
        for id in affected {
            self.start_status(id);
        }
        self.bump_board_version();
    }

    pub(super) fn apply_fetch(
        &mut self,
        before: SyncSnapshot,
        common: Option<PathBuf>,
        result: Result<FetchOutcome, String>,
        at: SystemTime,
        silent: bool,
    ) {
        let target = before.worktree.clone();
        if silent {
            let cancelled = self
                .auto_fetch_in_flight
                .remove(&target.id)
                .is_some_and(|flight| flight.owner.is_none());
            let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
                self.pump_auto_fetch();
                return;
            };
            row.auto_fetching = false;
            let stale = row.snapshot.as_ref() != Some(&before);
            match result {
                Err(_) if cancelled => {}
                Err(_) => {
                    self.record_auto_fetch_failure(target.id);
                }
                Ok(outcome) => {
                    let oid_changed = matches!(
                        &outcome,
                        FetchOutcome::Fetched { oid, .. }
                            if snapshot_upstream_oid(&before) != Some(oid.as_str())
                    );
                    let affected =
                        self.record_fetch_outcome(&target, common.as_deref(), outcome, at);
                    if stale || oid_changed {
                        self.refresh_fetch_results(affected);
                    }
                }
            }
            self.pump_auto_fetch();
            return;
        }

        let failed = result.is_err();
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            self.record_batch_fetch_settlement(target.id, failed, false);
            self.pump_auto_fetch();
            return;
        };
        row.fetching = false;
        row.failure = None;
        let mut affected = vec![target.id];
        match result {
            Err(err) => {
                if source(&before.status).is_none() {
                    self.message = Some(err.clone());
                }
                if let Some(row) = self.repo_mut(target.id) {
                    row.failure = Some((before.status, err));
                    row.publish();
                }
            }
            Ok(outcome) => {
                affected = self.record_fetch_outcome(&target, common.as_deref(), outcome, at);
            }
        }
        self.record_batch_fetch_settlement(target.id, failed, false);
        self.refresh_fetch_results(affected);
        self.pump_auto_fetch();
    }

    pub(super) fn apply_fetch_all(
        &mut self,
        before: SyncSnapshot,
        common: Option<PathBuf>,
        result: Result<FetchAllOutcome, String>,
        at: SystemTime,
        silent: bool,
    ) {
        let target = before.worktree.clone();
        if silent {
            let cancelled = self
                .auto_fetch_in_flight
                .remove(&target.id)
                .is_some_and(|flight| flight.owner.is_none());
            let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
                self.pump_auto_fetch();
                return;
            };
            row.auto_fetching = false;
            let stale = row.snapshot.as_ref() != Some(&before);
            match result {
                Err(_) if cancelled => {}
                Err(_) => {
                    self.record_auto_fetch_failure(target.id);
                }
                Ok(outcome) => {
                    if outcome.remote_count == 0 {
                        self.record_auto_fetch_no_remotes(target.id);
                        self.pump_auto_fetch();
                        return;
                    }
                    let upstream_oid_changed = matches!(
                        &outcome.upstream,
                        FetchOutcome::Fetched { oid, .. }
                            if snapshot_upstream_oid(&before) != Some(oid.as_str())
                    );
                    let refs_changed = outcome.new_branches > 0
                        || outcome.updated_branches > 0
                        || outcome.pruned_branches > 0
                        || outcome.updated_tags > 0
                        || upstream_oid_changed;
                    let affected =
                        self.record_full_fetch(&target, common.as_deref(), outcome, at, true);
                    if stale || refs_changed {
                        self.refresh_fetch_results(affected);
                    }
                }
            }
            self.pump_auto_fetch();
            return;
        }

        let batch = self
            .batch_fetch
            .as_ref()
            .is_some_and(|b| b.pending.contains(&target.id));
        let failed = !result
            .as_ref()
            .is_ok_and(|outcome| outcome.warnings.is_empty());
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            self.record_batch_fetch_settlement(target.id, failed, false);
            self.pump_auto_fetch();
            return;
        };
        row.fetching = false;
        row.failure = None;
        let mut affected = vec![target.id];
        match result {
            Err(err) => {
                if !batch {
                    self.message = Some(tr_format!(SyncFetchFailedErr, err));
                }
                if let Some(row) = self.repo_mut(target.id) {
                    row.failure = Some((before.status, err));
                    row.publish();
                }
            }
            Ok(outcome) => {
                if !batch {
                    self.message = Some(format_fetch_all_summary(&outcome));
                }
                let fetched = outcome.remote_count > 0 && outcome.warnings.is_empty();
                let warnings = outcome.warnings.join(tr!(WARNING_SEPARATOR));
                affected = self.record_full_fetch(&target, common.as_deref(), outcome, at, false);
                // A manual batch shares one tag comparison with the active checkout.
                // Silent fetches and unrelated repositories never request one.
                if fetched && self.selected.is_some_and(|id| affected.contains(&id)) {
                    self.daily.recheck_tags_after_fetch = true;
                }
                if !warnings.is_empty()
                    && let Some(row) = self.repo_mut(target.id)
                {
                    row.failure = Some((before.status, warnings));
                    row.publish();
                }
            }
        }
        self.record_batch_fetch_settlement(target.id, failed, false);
        self.refresh_fetch_results(affected);
        self.pump_auto_fetch();
    }

    fn record_full_fetch(
        &mut self,
        target: &WorktreeTarget,
        common: Option<&Path>,
        outcome: FetchAllOutcome,
        at: SystemTime,
        silent: bool,
    ) -> Vec<WorktreeId> {
        // A full fetch can change refs in every linked worktree. Only give
        // credit for the upstream we actually verified, even on partial success.
        if matches!(outcome.upstream, FetchOutcome::Fetched { .. }) {
            self.record_fetch_outcome(target, common, outcome.upstream, at);
        } else if outcome.remote_count > 0 && outcome.warnings.is_empty() {
            // A detached HEAD or a pruned upstream still needs a cooldown.
            self.record_auto_fetch_success(target.id, at);
            if let Some(row) = self.repo_mut(target.id)
                && row
                    .snapshot
                    .as_ref()
                    .and_then(|s| tracking(&s.status))
                    .is_none()
                && row.last_fetch.is_none_or(|time| time < at)
            {
                row.last_fetch = Some(at);
                // With no tracking ref there is no FetchTime event, and an
                // unchanged silent fetch won't trigger a new status read.
                if row.failure.take().is_some() {
                    row.publish();
                }
                self.bump_board_version();
            }
        }
        // A healthy upstream must not cause another configured remote
        // with a credential or network failure to be retried on every return.
        if silent && !outcome.warnings.is_empty() {
            self.record_auto_fetch_failure(target.id);
        }
        self.related_worktrees(target)
    }

    // Standalone Fetch and the network phase of Pull share exactly the same timestamp rules.
    pub(super) fn record_fetch_outcome(
        &mut self,
        target: &WorktreeTarget,
        common: Option<&Path>,
        outcome: FetchOutcome,
        at: SystemTime,
    ) -> Vec<WorktreeId> {
        let mut affected = vec![target.id];
        let FetchOutcome::Fetched {
            config,
            tracking_ref,
            oid,
        } = outcome
        else {
            return affected;
        };
        let reftext = tracking_ref.to_string_lossy();
        let shared = !["refs/bisect/", "refs/worktree/", "refs/rewritten/"]
            .iter()
            .any(|s| reftext.starts_with(s));
        let mut save = vec![target.clone()];
        if shared && let Some(common) = common {
            for &id in self.common_members(common) {
                let Some(sibling) = self.repo(id).filter(|r| r.target != *target) else {
                    continue;
                };
                affected.push(id);
                if sibling.snapshot.as_ref().and_then(|s| tracking(&s.status))
                    == Some((&config, tracking_ref.as_os_str()))
                {
                    save.push(sibling.target.clone());
                }
            }
        }
        for worktree in save {
            let config = config.clone();
            let reference = tracking_ref.clone();
            if let Some(row) = self.repo_mut(worktree.id) {
                row.receipt = Some(Receipt {
                    config: config.clone(),
                    tracking: reference.clone(),
                    oid: oid.clone(),
                    at,
                });
                if row.snapshot.as_ref().and_then(|s| tracking(&s.status))
                    == Some((&config, reference.as_os_str()))
                {
                    row.failure = None;
                    self.record_auto_fetch_success(worktree.id, at);
                }
            }
            self.runtime.store(move |db| {
                let stored = db
                    .record_fetch_success(&worktree, &config, &reference, at)
                    .map_err(|e| e.to_string())?;
                Ok(Event::FetchTime {
                    target: worktree,
                    config,
                    tracking: reference,
                    at: stored.then_some(at),
                    comparison: None,
                })
            });
        }
        affected
    }

    pub(super) fn known_common_dir(&self, id: WorktreeId) -> Option<PathBuf> {
        self.repo(id).and_then(|row| row.common.clone())
    }

    /// Window activity is a scheduling gate, separate from the saved interval.
    /// Existing work retains its barrier until the worker has actually stopped.
    pub fn set_auto_fetch_activity(&mut self, active: bool, background: bool) {
        self.auto_fetch_paused = !active && !background;
        if !active && self.focus_fetch.as_ref().is_some_and(|r| r.queue.is_none()) {
            self.focus_fetch = None;
        }
        if self.auto_fetch_paused {
            self.focus_fetch = None;
            self.auto_fetch_queue.clear();
        }
    }

    /// Called on the activation edge, before any periodic resume. Never queue
    /// another round behind an existing batch, even while cancellation drains.
    pub fn reserve_focus_fetch(&mut self) -> bool {
        if !self.can_fetch_all_repositories() || self.auto_fetch_paused || self.focus_fetch_active()
        {
            return false;
        }
        let mut round = FocusFetch::default();
        for (&id, flight) in &self.auto_fetch_in_flight {
            round.exclude(id, flight.common.as_deref());
        }
        for row in self
            .repos
            .iter()
            .filter(|row| row.fetching || self.writing(row.target.id))
        {
            round.exclude(row.target.id, row.common.as_deref());
        }
        self.focus_fetch = Some(round);
        true
    }

    pub fn focus_fetch_active(&self) -> bool {
        self.focus_fetch.is_some()
            || self
                .auto_fetch_in_flight
                .values()
                .any(|flight| flight.on_focus)
    }

    pub fn cancel_focus_fetch(&mut self) {
        self.focus_fetch = None;
        for flight in self
            .auto_fetch_in_flight
            .values_mut()
            .filter(|f| f.on_focus)
        {
            flight.owner.take();
        }
    }

    /// After the foreground delay, prioritize the selection and the actual
    /// visible sidebar rows, then cover the rest of the registry once.
    pub fn start_focus_fetch(&mut self, visible: &[WorktreeId]) {
        if !self
            .focus_fetch
            .as_ref()
            .is_some_and(|round| round.queue.is_none())
        {
            return;
        }
        let Some(mut round) = self.focus_fetch.take() else {
            return;
        };
        if !self.can_fetch_all_repositories() || self.auto_fetch_paused {
            return;
        }
        round.queue = Some(self.plan_focus_fetch(visible, &round, Instant::now()));
        self.auto_fetch_queue.clear();
        self.focus_fetch = Some(round);
        self.pump_auto_fetch();
    }

    fn plan_focus_fetch(
        &self,
        visible: &[WorktreeId],
        round: &FocusFetch,
        now: Instant,
    ) -> VecDeque<AutoFetchJob> {
        let mut queue = VecDeque::new();
        let mut seen = BTreeSet::new();
        let mut dirs = BTreeSet::new();
        let priority = self
            .selected
            .iter()
            .chain(visible)
            .filter_map(|&id| self.repo(id));
        for row in priority.chain(&self.repos) {
            let id = row.target.id;
            if !seen.insert(id)
                || round.excludes(row)
                || row.common.as_deref().is_some_and(|dir| !dirs.insert(dir))
                || !self.eligible_on_focus(row, now)
            {
                continue;
            }
            queue.push_back(AutoFetchJob {
                id,
                revision: row.target.path_revision,
                full: true,
            });
        }
        queue
    }

    fn eligible_on_focus(&self, row: &RepoRow, now: Instant) -> bool {
        // Bypass only the success cooldown, never the failure circuit breaker.
        !row.fetching
            && !row.auto_fetching
            && self.auto_fetch_outage.allow_extra(now)
            && !matches!(
                row.snapshot.as_ref().map(|s| &s.status),
                Some(SyncStatus::WorktreeUnavailable { .. } | SyncStatus::ReadFailed { .. })
            )
            && self
                .auto_fetch_records
                .get(&row.target.id)
                .is_none_or(|rec| {
                    !rec.has_no_remotes
                        && (rec.consecutive_failures == 0 || now >= rec.next_allowed_at)
                })
            && !self.has_repo_conflict_for_auto_fetch(row.target.id, row.common.as_deref())
    }

    fn auto_fetch_interval(&self) -> Option<Duration> {
        if !self.ready || self.auto_fetch_paused || self.focus_fetch_active() {
            return None;
        }
        self.auto_fetch.interval.duration()
    }

    pub(super) fn configure_auto_fetch(&mut self, config: AutoFetchConfig) {
        if config != self.auto_fetch {
            self.auto_fetch_queue.clear();
            self.auto_fetch = config;
            self.rebuild_auto_fetch_scope();
        }
    }

    /// Rebuild only when membership, expansion or the scope changes. Selection
    /// is handled separately so switching repositories does not rebuild the set.
    pub(super) fn rebuild_auto_fetch_scope(&mut self) {
        self.auto_fetch_top_level.clear();
        let scope = self.auto_fetch.scope;
        if scope != AutoFetchScope::ActiveRepo {
            for group in &self.groups {
                if group.expanded || scope == AutoFetchScope::ActiveAndAllTopLevel {
                    let view = self
                        .directories
                        .views
                        .get(&super::DirectoryScope::Group(group.id));
                    self.auto_fetch_top_level
                        .extend(group.members.iter().copied().filter(|id| {
                            scope == AutoFetchScope::ActiveAndAllTopLevel
                                || view.is_none_or(|v| v.path_visible(*id))
                        }));
                }
            }
            for child in self.nested.values().flat_map(|n| &n.children) {
                self.auto_fetch_top_level.remove(child);
            }
        }
        self.auto_fetch_queue
            .retain(|job| job.full || self.auto_fetch_top_level.contains(&job.id));
    }

    /// Registrations covered by the policy. Eligibility and due time are
    /// evaluated later, without probing a remote to render Preferences.
    pub fn auto_fetch_scope_count(&self) -> usize {
        self.auto_fetch_top_level.len()
            + usize::from(
                self.selected
                    .is_some_and(|id| !self.auto_fetch_top_level.contains(&id)),
            )
    }

    /// Resuming the window must not bypass the initial startup delay.
    pub fn resume_auto_fetch(&mut self) {
        if self.auto_fetch_armed {
            self.check_due_auto_fetches();
        }
    }

    /// Revoke process ownership immediately. The returned join runs on a
    /// background executor so shutdown never waits on Git on the UI thread.
    pub fn stop_auto_fetch(&mut self) -> impl FnOnce() + Send + 'static {
        self.set_auto_fetch_activity(false, false);
        let flights = std::mem::take(&mut self.auto_fetch_in_flight);
        let barriers: Vec<_> = flights.into_values().map(|flight| flight.barrier).collect();
        move || {
            for barrier in barriers {
                barrier.wait();
            }
        }
    }

    pub fn check_due_auto_fetches(&mut self) {
        self.auto_fetch_tick(false);
    }

    pub(super) fn auto_fetch_tick(&mut self, reset_stale_backoff: bool) {
        self.auto_fetch_armed = self.auto_fetch.interval.duration().is_some();
        let Some(interval) = self.auto_fetch_interval() else {
            return;
        };
        let now = Instant::now();
        let wall = SystemTime::now();
        if reset_stale_backoff {
            for rec in self.auto_fetch_records.values_mut() {
                if rec.consecutive_failures > 0
                    && now.saturating_duration_since(rec.last_attempt)
                        >= AUTO_FETCH_ACTIVATION_BACKOFF_RESET
                {
                    rec.next_allowed_at = now;
                }
            }
        }

        // Replace the bounded waiting list. Repeated ticks cannot accumulate
        // a backlog, and a new selection always gets the first free slot.
        self.auto_fetch_queue = self.plan_auto_fetch(interval, now, wall);
        self.pump_auto_fetch();
    }

    fn plan_auto_fetch(
        &self,
        interval: Duration,
        now: Instant,
        wall: SystemTime,
    ) -> VecDeque<AutoFetchJob> {
        let mut queue = VecDeque::new();
        let mut seen_common = BTreeSet::new();
        let due = |row: &RepoRow, full| {
            row_eligible_for_auto_fetch(row, full)
                && is_auto_fetch_due(
                    interval,
                    now,
                    wall,
                    row.last_fetch,
                    self.auto_fetch_records.get(&row.target.id),
                )
        };
        if let Some(id) = self.selected
            && let Some(row) = self.repo(id)
            && due(row, true)
            && !self.has_repo_conflict_for_auto_fetch(id, row.common.as_deref())
        {
            if let Some(common) = row.common.as_deref() {
                seen_common.insert(common);
            }
            queue.push_back(AutoFetchJob {
                id,
                revision: row.target.path_revision,
                full: true,
            });
        }
        if self.auto_fetch_top_level.is_empty()
            || self.batch_fetch.is_some()
            || !self.auto_fetch_outage.allow_extra(now)
        {
            return queue;
        }

        // Index busy shared directories once, instead of scanning every row
        // and every writer for each eligible repository.
        for row in &self.repos {
            if (row.fetching || row.is_auto_fetching() || self.writing(row.target.id))
                && let Some(common) = row.common.as_deref()
            {
                seen_common.insert(common);
            }
        }
        for flight in self.auto_fetch_in_flight.values() {
            if let Some(common) = flight.common.as_deref() {
                seen_common.insert(common);
            }
        }
        let mut candidates = Vec::new();
        for &id in &self.auto_fetch_top_level {
            if Some(id) == self.selected
                || self.writing(id)
                || self.auto_fetch_in_flight.contains_key(&id)
            {
                continue;
            }
            let Some(row) = self.repo(id) else { continue };
            if !due(row, false) {
                continue;
            }
            let last = row.last_fetch.max(
                self.auto_fetch_records
                    .get(&id)
                    .and_then(|rec| rec.last_success),
            );
            candidates.push((last, id, row));
        }
        // Choose the oldest tracking reference before deduplicating linked
        // worktrees. A group heading's position must not determine priority.
        candidates.sort_unstable_by_key(|&(last, id, _)| (last, id));
        for (_, id, row) in candidates {
            if row
                .common
                .as_deref()
                .is_some_and(|common| !seen_common.insert(common))
            {
                continue;
            }
            queue.push_back(AutoFetchJob {
                id,
                revision: row.target.path_revision,
                full: false,
            });
            if queue.len() >= self.auto_fetch_outage.limit() + usize::from(queue[0].full) {
                break;
            }
        }
        queue
    }

    pub(super) fn maybe_auto_fetch_selected(&mut self) {
        let Some(interval) = self.auto_fetch_interval() else {
            return;
        };
        if !self.auto_fetch_armed {
            return;
        }
        let Some(id) = self.selected else { return };
        let Some(row) = self.repo(id) else { return };
        if !row_eligible_for_auto_fetch(row, true)
            || !is_auto_fetch_due(
                interval,
                Instant::now(),
                SystemTime::now(),
                row.last_fetch,
                self.auto_fetch_records.get(&id),
            )
            || self.has_repo_conflict_for_auto_fetch(id, row.common.as_deref())
        {
            return;
        }
        let revision = row.target.path_revision;
        self.auto_fetch_queue
            .retain(|job| !job.full && job.id != id);
        self.auto_fetch_queue.push_front(AutoFetchJob {
            id,
            revision,
            full: true,
        });
        self.pump_auto_fetch();
    }

    pub(super) fn cancel_queued_auto_fetch_for(&mut self, id: WorktreeId, common: Option<&Path>) {
        if let Some(round) = &mut self.focus_fetch {
            // O(log n) tombstones avoid rescanning a large foreground queue
            // for every explicit operation or linked worktree.
            round.exclude(id, common);
        }
        if self.auto_fetch_queue.is_empty() {
            return;
        }
        // The automatic queue is bounded. Look up its entries instead of
        // scanning all registered worktrees for every manual fetch.
        let repos = &self.repos;
        self.auto_fetch_queue.retain(|job| {
            job.id != id
                && common.is_none_or(|dir| {
                    repos
                        .binary_search_by_key(&job.id, |r| r.target.id)
                        .ok()
                        .is_none_or(|index| repos[index].common.as_deref() != Some(dir))
                })
        });
    }

    // Revoke ownership first. Manual operations still wait on the worker's
    // barrier until Git has released its locks and the old process has exited.
    pub(super) fn in_flight_auto_fetch_barriers(
        &mut self,
        id: WorktreeId,
        common: Option<&Path>,
    ) -> Vec<AutoFetchBarrier> {
        self.auto_fetch_in_flight
            .iter_mut()
            .filter(|&(&flight_id, ref flight)| {
                flight_id == id || (common.is_some() && flight.common.as_deref() == common)
            })
            .map(|(_, flight)| {
                flight.owner.take();
                flight.barrier.clone()
            })
            .collect()
    }

    pub fn auto_fetch_failed(&self, id: WorktreeId) -> bool {
        self.auto_fetch_records
            .get(&id)
            .is_some_and(|rec| rec.consecutive_failures > 0)
    }

    fn record_auto_fetch_success(&mut self, id: WorktreeId, at: SystemTime) {
        self.auto_fetch_outage = OutageGuard::default();
        let now = Instant::now();
        let rec = self
            .auto_fetch_records
            .entry(id)
            .or_insert(AutoFetchRecord {
                last_attempt: now,
                last_success: Some(at),
                consecutive_failures: 0,
                next_allowed_at: now,
                has_no_remotes: false,
            });
        rec.last_attempt = now;
        rec.last_success = rec.last_success.max(Some(at));
        rec.consecutive_failures = 0;
        rec.next_allowed_at = now;
        rec.has_no_remotes = false;
    }

    fn record_auto_fetch_no_remotes(&mut self, id: WorktreeId) {
        let now = Instant::now();
        let rec = self
            .auto_fetch_records
            .entry(id)
            .or_insert(AutoFetchRecord {
                last_attempt: now,
                last_success: None,
                consecutive_failures: 0,
                next_allowed_at: now,
                has_no_remotes: true,
            });
        rec.consecutive_failures = 0;
        rec.next_allowed_at = now;
        rec.has_no_remotes = true;
    }

    fn record_auto_fetch_failure(&mut self, id: WorktreeId) {
        self.auto_fetch_outage.failed(id, Instant::now());
        let base = self
            .auto_fetch
            .interval
            .duration()
            .unwrap_or(Duration::from_secs(10 * 60));
        let now = Instant::now();
        let rec = self
            .auto_fetch_records
            .entry(id)
            .or_insert(AutoFetchRecord {
                last_attempt: now,
                last_success: None,
                consecutive_failures: 0,
                next_allowed_at: now,
                has_no_remotes: false,
            });
        rec.last_attempt = now;
        rec.consecutive_failures = rec.consecutive_failures.saturating_add(1);
        rec.next_allowed_at = now + compute_auto_fetch_backoff(base, rec.consecutive_failures);
    }

    fn has_repo_conflict_for_auto_fetch(&self, id: WorktreeId, common: Option<&Path>) -> bool {
        if self.batch_fetch.is_some() && Some(id) != self.selected {
            return true;
        }
        let busy = |id| self.writing(id) || self.repo(id).is_some_and(|row| row.fetching);
        if busy(id) || common.is_some_and(|dir| self.common_members(dir).iter().copied().any(busy))
        {
            return true;
        }
        self.auto_fetch_in_flight.iter().any(|(&other, flight)| {
            other == id || (common.is_some() && flight.common.as_deref() == common)
        })
    }

    fn pump_auto_fetch(&mut self) {
        if self.auto_fetch_paused {
            return;
        }
        while self.auto_fetch_in_flight.len() < AUTO_FETCH_MAX_IN_FLIGHT {
            let on_focus = self.focus_fetch.is_some();
            let job = if let Some(round) = self.focus_fetch.as_mut() {
                let Some(queue) = round.queue.as_mut() else {
                    return;
                };
                let Some(job) = queue.pop_front() else {
                    self.focus_fetch = None;
                    return;
                };
                job
            } else {
                let Some(job) = self.auto_fetch_queue.pop_front() else {
                    break;
                };
                job
            };
            let Some(row) = self.repo(job.id) else {
                continue;
            };
            if job.revision != row.target.path_revision {
                continue;
            }
            let now = Instant::now();
            let full = on_focus || Some(job.id) == self.selected;
            if on_focus {
                if self
                    .focus_fetch
                    .as_ref()
                    .is_some_and(|round| round.excludes(row))
                    || !self.eligible_on_focus(row, now)
                {
                    continue;
                }
            } else {
                let Some(interval) = self.auto_fetch_interval() else {
                    return;
                };
                if (!full
                    && (job.full
                        || !self.auto_fetch_top_level.contains(&job.id)
                        || !self.auto_fetch_outage.allow_extra(now)))
                    || !row_eligible_for_auto_fetch(row, full)
                    || !is_auto_fetch_due(
                        interval,
                        now,
                        SystemTime::now(),
                        row.last_fetch,
                        self.auto_fetch_records.get(&job.id),
                    )
                    || self.has_repo_conflict_for_auto_fetch(job.id, row.common.as_deref())
                {
                    continue;
                }
            }
            let common = row.common.clone();
            let target = row.target.clone();
            if let Some(round) = &mut self.focus_fetch {
                // A cold worktree can discover its shared directory after planning.
                round.exclude(job.id, common.as_deref());
            }
            if (on_focus || !full) && self.auto_fetch_outage.next_probe.is_some() {
                self.auto_fetch_outage.next_probe = Some(now + Duration::from_secs(60));
            }
            let rec = self
                .auto_fetch_records
                .entry(job.id)
                .or_insert(AutoFetchRecord {
                    last_attempt: now,
                    last_success: None,
                    consecutive_failures: 0,
                    next_allowed_at: now,
                    has_no_remotes: false,
                });
            rec.last_attempt = now;
            rec.next_allowed_at = now + AUTO_FETCH_MIN_ATTEMPT_GAP;

            if let Some(row) = self.repo_mut(job.id) {
                row.auto_fetching = true;
            }
            let barrier = AutoFetchBarrier::new();
            let owner = Arc::new(());
            let token = Arc::downgrade(&owner);
            self.auto_fetch_in_flight.insert(
                job.id,
                AutoFetchFlight {
                    on_focus,
                    owner: Some(owner),
                    common,
                    barrier: barrier.clone(),
                },
            );

            self.runtime.auto_fetch.run(move || {
                let _guard = AutoFetchBarrierGuard(barrier);
                git::auto_fetch::with_budget(token, || {
                    let result = git::read_sync_with_common(&target);
                    let before = result.snapshot;
                    let common = result.common;
                    if full {
                        let result = git::fetch_all_remotes_silent(&before);
                        Event::FetchedAll {
                            before,
                            common,
                            result,
                            at: SystemTime::now(),
                            silent: true,
                        }
                    } else {
                        let result = git::fetch_upstream(&before);
                        Event::Fetched {
                            before,
                            common,
                            result,
                            at: SystemTime::now(),
                            silent: true,
                        }
                    }
                })
            });
        }
    }
}

fn snapshot_upstream_oid(snapshot: &SyncSnapshot) -> Option<&str> {
    match &snapshot.status {
        SyncStatus::Branch {
            upstream: UpstreamStatus::Resolved { oid, .. },
            ..
        } => Some(oid.as_str()),
        _ => None,
    }
}

fn row_eligible_for_auto_fetch(row: &RepoRow, full: bool) -> bool {
    if !row.has_status() || !row.fetch_time_loaded || row.fetching || row.auto_fetching {
        return false;
    }
    let Some(snapshot) = row.snapshot.as_ref() else {
        return false;
    };
    match &snapshot.status {
        SyncStatus::WorktreeUnavailable { .. } | SyncStatus::ReadFailed { .. } => false,
        SyncStatus::Branch { upstream, .. } => {
            if full {
                true
            } else {
                match upstream {
                    UpstreamStatus::Resolved { config, .. }
                    | UpstreamStatus::Unavailable {
                        config,
                        tracking_ref: Some(_),
                    }
                    | UpstreamStatus::Deleted {
                        config,
                        tracking_ref: Some(_),
                    } => config.remote != ".",
                    _ => false,
                }
            }
        }
        SyncStatus::DetachedHead { .. } | SyncStatus::UnbornBranch { .. } => full,
    }
}

fn compute_auto_fetch_backoff(base: Duration, consecutive_failures: u32) -> Duration {
    if consecutive_failures == 0 {
        return base;
    }
    let shift = consecutive_failures.saturating_sub(1).min(4);
    let multiplier = 1u32 << shift;
    base.saturating_mul(multiplier)
        .clamp(base, AUTO_FETCH_MAX_BACKOFF)
}

fn is_auto_fetch_due(
    interval: Duration,
    now_inst: Instant,
    now_sys: SystemTime,
    last_fetch: Option<SystemTime>,
    record: Option<&AutoFetchRecord>,
) -> bool {
    if let Some(rec) = record {
        if rec.has_no_remotes {
            return false;
        }
        if now_inst < rec.next_allowed_at {
            return false;
        }
        if now_inst.saturating_duration_since(rec.last_attempt) < AUTO_FETCH_MIN_ATTEMPT_GAP {
            return false;
        }
    }
    let effective_last = match (last_fetch, record.and_then(|r| r.last_success)) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    match effective_last {
        None => true,
        Some(ts) => now_sys
            .duration_since(ts)
            .is_ok_and(|elapsed| elapsed >= interval),
    }
}

fn format_fetch_all_summary(outcome: &FetchAllOutcome) -> String {
    if outcome.remote_count == 0 {
        return tr!(SYNC_NO_REMOTES_CONFIGURED_REPOSITORY).into();
    }
    let mut parts = Vec::new();
    if outcome.new_branches > 0 {
        parts.push(tr_format!(
            SyncNewBranch,
            new_branches = outcome.new_branches
        ));
    }
    if outcome.updated_branches > 0 {
        parts.push(tr_format!(
            SyncUpdated,
            updated_branches = outcome.updated_branches
        ));
    }
    if outcome.pruned_branches > 0 {
        parts.push(tr_format!(
            SyncPruned,
            pruned_branches = outcome.pruned_branches
        ));
    }
    if outcome.updated_tags > 0 {
        parts.push(tr_format!(SyncTag, updated_tags = outcome.updated_tags));
    }
    let mut message = if parts.is_empty() {
        tr_format!(
            SyncFetchedRemoteAlreadyUpDate,
            remote_count = outcome.remote_count
        )
    } else {
        tr_format!(
            SyncFetchedRemotes,
            summary = parts.join(tr!(LIST_SEPARATOR))
        )
    };
    if !outcome.warnings.is_empty() {
        let warning = outcome.warnings.join(tr!(WARNING_SEPARATOR));
        message.push_str(&tr_format!(SyncPartialFailures, warning))
    }
    message
}

#[cfg(test)]
mod refresh_tests {
    use super::*;

    fn target(root: &Path, n: i64) -> WorktreeTarget {
        WorktreeTarget {
            id: WorktreeId::new(n).unwrap(),
            root: root.join(n.to_string()),
            path_revision: 1,
        }
    }

    #[test]
    fn repeated_focus_checks_coalesce_without_downgrading_a_forced_read() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("board"));
        let t = target(dir.path(), 1);
        ws.repos.push(RepoRow::new(t.clone()));
        ws.repos[0].loading = true;
        for _ in 0..100 {
            ws.start_status_if_changed(t.id);
        }
        assert_eq!(ws.repos[0].read_again, Some(StatusRead::CheckStamp));
        ws.start_status(t.id);
        ws.start_status_if_changed(t.id);
        assert_eq!(ws.repos[0].read_again, Some(StatusRead::Full));
        ws.apply_status_unchanged(t);
        assert!(ws.repos[0].loading && ws.repos[0].read_again.is_none());
    }

    #[test]
    fn timed_out_status_leaves_room_for_manual_retry_before_automatic_checks() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("board"));
        let t = target(dir.path(), 1);
        ws.selected = Some(t.id);
        ws.repos.push(RepoRow::new(t.clone()));
        ws.repos[0].loading = true;
        ws.start_status_if_changed(t.id);
        ws.apply_status(
            SyncSnapshot {
                worktree: t.clone(),
                status: SyncStatus::WorktreeUnavailable {
                    reason: "timeout".into(),
                },
            },
            None,
            None,
            0,
            true,
            None,
        );
        assert_eq!(ws.repos[0].read_limit_issue(), Some("timeout"));
        assert_eq!(
            ws.repos[0].comparison_issue(),
            Some(ComparisonIssue::ReadFailed)
        );
        ws.recheck_recovery();
        assert!(!ws.repos[0].loading);
        ws.recheck_unavailable(t.id);
        assert!(ws.repos[0].loading);
        ws.apply_status(
            SyncSnapshot {
                worktree: t.clone(),
                status: SyncStatus::DetachedHead {
                    head_oid: "a".repeat(40),
                },
            },
            None,
            None,
            0,
            false,
            None,
        );
        assert!(!ws.active_repo_unavailable());
        assert_eq!(ws.repos[0].read_limit_issue(), None);
    }

    #[test]
    fn inactive_confirmations_do_not_invalidate_the_window_but_changes_do() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("board"));
        let active = target(dir.path(), 1);
        ws.selected = Some(active.id);
        ws.repos.push(RepoRow::new(active));
        let version = ws.board_version;
        for n in 2..=104 {
            let t = target(dir.path(), n);
            let mut row = RepoRow::test_with_status(
                t.clone(),
                SyncStatus::DetachedHead {
                    head_oid: "a".repeat(40),
                },
            );
            row.loading = true;
            row.summary_checked = Some(Instant::now());
            row.dirty_loading = true;
            row.local_changes = Some(git::LocalChangesCount::default());
            ws.repos.push(row);
            assert!(!ws.apply_to_view(Update(Event::StatusUnchanged { target: t.clone() })));
            assert!(!ws.apply_to_view(Update(Event::DirtyCount {
                target: t.clone(),
                result: Ok(git::LocalChangesCount::default()),
            })));
            let row = ws.repo(t.id).unwrap();
            assert!(!row.loading && !row.dirty_loading);
        }
        assert_eq!(ws.board_version, version);
        let t = ws.repos[1].target.clone();
        assert!(ws.apply_to_view(Update(Event::DirtyCount {
            target: t.clone(),
            result: Ok(git::LocalChangesCount {
                files: 1,
                has_conflicts: false
            }),
        })));
        let missing = |reason: &str| {
            Update(Event::Status {
                summary: None,
                limited: false,
                snapshot: SyncSnapshot {
                    worktree: t.clone(),
                    status: SyncStatus::WorktreeUnavailable {
                        reason: reason.to_owned(),
                    },
                },
                common: None,
                stamp: None,
                linked_worktree_count: 0,
            })
        };
        assert!(ws.apply_to_view(missing("gone")));
        ws.repos[1].loading = true;
        assert!(!ws.apply_to_view(missing("gone")));
        assert!(!ws.repos[1].loading && ws.repos[1].unavailable());
        assert!(ws.apply_to_view(missing("access denied")));
        ws.selected = Some(t.id);
        ws.repos[1].loading = true;
        assert!(ws.apply_to_view(missing("access denied")));
        assert!(!ws.repos[1].loading);
    }
}

#[cfg(test)]
mod auto_fetch_tests {
    use super::*;
    use crate::i18n::AutoFetchInterval;

    fn id(n: i64) -> WorktreeId {
        WorktreeId::new(n).unwrap()
    }

    fn populate(ws: &mut Workspace, count: i64) {
        ws.ready = true;
        ws.selected = Some(id(count));
        ws.repos = (1..=count)
            .map(|n| {
                let target = WorktreeTarget {
                    id: id(n),
                    root: format!("repo-{n}").into(),
                    path_revision: 1,
                };
                let mut row = RepoRow::test_with_status(
                    target,
                    SyncStatus::Branch {
                        branch_ref: "refs/heads/main".into(),
                        head_oid: "a".repeat(40),
                        upstream: UpstreamStatus::Resolved {
                            config: UpstreamConfig {
                                remote: "origin".into(),
                                merge_ref: "refs/heads/main".into(),
                            },
                            tracking_ref: "refs/remotes/origin/main".into(),
                            oid: "b".repeat(40),
                            comparison: Ok(SyncCounts::from_left_right(0, 1)),
                        },
                    },
                );
                row.common = Some(row.target.root.join(".git"));
                row.fetch_time_loaded = true;
                row
            })
            .collect();
        ws.groups = vec![GroupView {
            id: None,
            name: String::new(),
            expanded: false,
            members: (1..=count).map(id).collect(),
        }];
        ws.configure_auto_fetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes10,
            scope: AutoFetchScope::ActiveAndAllTopLevel,
        });
        ws.rebuild_auto_fetch_scope();
    }

    #[test]
    fn focus_fetch_prioritizes_visible_rows_and_deduplicates_before_scheduling() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        populate(&mut ws, 500);
        ws.configure_auto_fetch(AutoFetchConfig {
            interval: AutoFetchInterval::Off,
            scope: AutoFetchScope::ActiveRepo,
        });
        ws.repo_mut(id(13)).unwrap().common = ws.known_common_dir(id(8));
        ws.repo_mut(id(10)).unwrap().fetching = true;
        ws.record_auto_fetch_success(id(42), SystemTime::now());
        ws.record_auto_fetch_failure(id(17));
        ws.record_auto_fetch_no_remotes(id(19));
        assert!(ws.reserve_focus_fetch());
        assert!(!ws.reserve_focus_fetch());
        ws.repo_mut(id(10)).unwrap().fetching = false;
        let plan = ws.plan_focus_fetch(
            &[id(42), id(500), id(13), id(42)],
            ws.focus_fetch.as_ref().unwrap(),
            Instant::now(),
        );
        let ids: Vec<_> = plan.iter().map(|job| job.id).collect();
        assert_eq!(ids.len(), 496);
        assert_eq!(ids[..4], [id(500), id(42), id(13), id(1)]);
        for skipped in [8, 10, 17, 19] {
            assert!(!ids.contains(&id(skipped)));
        }
        assert!(plan.iter().all(|job| job.full));
        ws.set_auto_fetch_activity(false, true);
        assert!(!ws.focus_fetch_active());
        ws.start_focus_fetch(&[]);
        assert!(ws.auto_fetch_in_flight.is_empty());
    }

    #[test]
    fn focus_fetch_shares_automatic_slots_and_drops_obsolete_work() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        populate(&mut ws, 5);
        for n in 1..=2 {
            ws.auto_fetch_in_flight.insert(
                id(n),
                AutoFetchFlight {
                    common: ws.known_common_dir(id(n)),
                    barrier: AutoFetchBarrier::new(),
                    owner: Some(Arc::new(())),
                    on_focus: false,
                },
            );
        }
        assert!(ws.reserve_focus_fetch());
        ws.start_focus_fetch(&[id(3)]);
        ws.check_due_auto_fetches();
        ws.maybe_auto_fetch_selected();
        assert!(ws.auto_fetch_queue.is_empty());
        assert_eq!(
            ws.focus_fetch
                .as_ref()
                .unwrap()
                .queue
                .as_ref()
                .unwrap()
                .len(),
            3
        );
        ws.repo_mut(id(3)).unwrap().target.path_revision += 1;
        let dir = ws.known_common_dir(id(4));
        ws.cancel_queued_auto_fetch_for(id(4), dir.as_deref());
        ws.repo_mut(id(5)).unwrap().fetching = true;
        ws.auto_fetch_in_flight.clear();
        ws.pump_auto_fetch();
        assert!(!ws.focus_fetch_active());
        assert!(ws.auto_fetch_in_flight.is_empty());
        for n in 1..=4 {
            ws.record_auto_fetch_failure(id(n));
        }
        assert!(ws.reserve_focus_fetch());
        ws.start_focus_fetch(&[]);
        assert!(!ws.focus_fetch_active());
    }

    #[test]
    fn auto_fetch_fair_bounded_rounds_cover_large_collapsed_groups() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        let interval = Duration::from_secs(600);
        let start = Instant::now();
        let wall = SystemTime::now();
        for count in [65, 100, 500] {
            populate(&mut ws, count);
            // Duplicate memberships must not consume slots, even when collapsed.
            ws.groups.push(ws.groups[0].clone());
            ws.rebuild_auto_fetch_scope();
            assert_eq!(ws.auto_fetch_scope_count(), count as usize);
            let mut visited = BTreeSet::new();
            let mut first_pass = None;
            for minute in 0..30 {
                let delta = Duration::from_secs(60 * minute);
                let queue = ws.plan_auto_fetch(interval, start + delta, wall + delta);
                assert!(queue.iter().filter(|job| !job.full).count() <= AUTO_FETCH_EXTRA_LIMIT);
                if minute % 10 == 0 {
                    assert_eq!(
                        queue.front().map(|job| (job.id, job.full)),
                        Some((id(count), true))
                    );
                }
                let mut batch = BTreeSet::new();
                for job in queue {
                    assert!(batch.insert(job.id));
                    visited.insert(job.id);
                    ws.repo_mut(job.id).unwrap().last_fetch = Some(wall + delta);
                }
                if visited.len() == count as usize {
                    first_pass.get_or_insert(minute + 1);
                }
            }
            assert_eq!(
                first_pass,
                Some((count as u64 - 1).div_ceil(AUTO_FETCH_EXTRA_LIMIT as u64))
            );
        }
    }

    #[test]
    fn auto_fetch_rechecks_activity_scope_priority_and_revision_before_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        populate(&mut ws, 65);
        // Hold both slots so repeated timer and selection events exercise the
        // real queue without executing any Git command.
        for n in 1..=2 {
            ws.auto_fetch_in_flight.insert(
                id(n),
                AutoFetchFlight {
                    on_focus: false,
                    common: ws.known_common_dir(id(n)),
                    barrier: AutoFetchBarrier::new(),
                    owner: Some(Arc::new(())),
                },
            );
        }
        for _ in 0..10 {
            ws.check_due_auto_fetches();
        }
        assert_eq!(ws.auto_fetch_queue.len(), AUTO_FETCH_EXTRA_LIMIT + 1);
        ws.selected = Some(id(35));
        ws.maybe_auto_fetch_selected();
        assert_eq!(ws.auto_fetch_queue[0].id, id(35));
        assert_eq!(ws.auto_fetch_queue.iter().filter(|job| job.full).count(), 1);
        ws.set_auto_fetch_activity(false, false);
        ws.check_due_auto_fetches();
        ws.maybe_auto_fetch_selected();
        assert!(ws.auto_fetch_queue.is_empty());
        ws.set_auto_fetch_activity(false, true);
        ws.check_due_auto_fetches();
        assert!(!ws.auto_fetch_queue.is_empty());
        ws.configure_auto_fetch(AutoFetchConfig {
            interval: AutoFetchInterval::Minutes10,
            scope: AutoFetchScope::ActiveAndVisibleTopLevel,
        });
        assert!(ws.auto_fetch_queue.is_empty());
        ws.check_due_auto_fetches();
        assert_eq!(ws.auto_fetch_queue.len(), 1);
        ws.repo_mut(id(35)).unwrap().target.path_revision += 1;
        ws.auto_fetch_in_flight.clear();
        ws.pump_auto_fetch();
        assert!(ws.auto_fetch_in_flight.is_empty());
        ws.configure_auto_fetch(AutoFetchConfig::default());
        ws.set_auto_fetch_activity(true, true);
        ws.check_due_auto_fetches();
        ws.maybe_auto_fetch_selected();
        assert!(ws.auto_fetch_in_flight.is_empty());
    }

    #[test]
    fn auto_fetch_outage_limits_probes_and_recovers_on_success() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ws, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        populate(&mut ws, 12);
        let now = Instant::now();
        let wall = SystemTime::now();
        let interval = Duration::from_secs(600);
        for n in [1, 1, 2, 3] {
            ws.auto_fetch_outage.failed(id(n), now);
        }
        assert!(ws.auto_fetch_outage.allow_extra(now));
        ws.auto_fetch_outage.failed(id(4), now);
        let queue = ws.plan_auto_fetch(interval, now, wall);
        assert_eq!(queue.len(), 1);
        assert!(queue[0].full);
        assert_eq!(
            ws.plan_auto_fetch(interval, now + Duration::from_secs(60), wall)
                .len(),
            2
        );
        ws.record_auto_fetch_success(id(1), wall);
        assert_eq!(ws.plan_auto_fetch(interval, now, wall).len(), 11);
    }

    #[test]
    fn auto_fetch_backoff_doubles_and_caps_at_one_hour() {
        let base = Duration::from_secs(600);
        assert_eq!(
            compute_auto_fetch_backoff(base, 0),
            Duration::from_secs(600)
        );
        assert_eq!(
            compute_auto_fetch_backoff(base, 1),
            Duration::from_secs(600)
        );
        assert_eq!(
            compute_auto_fetch_backoff(base, 2),
            Duration::from_secs(1200)
        );
        assert_eq!(
            compute_auto_fetch_backoff(base, 3),
            Duration::from_secs(2400)
        );
        assert_eq!(
            compute_auto_fetch_backoff(base, 4),
            Duration::from_secs(3600)
        );
        assert_eq!(
            compute_auto_fetch_backoff(base, 10),
            Duration::from_secs(3600)
        );
    }

    #[test]
    fn auto_fetch_due_respects_interval_backoff_gap_and_no_remotes() {
        let interval = Duration::from_secs(600);
        let now_inst = Instant::now();
        let now_sys = SystemTime::now();

        assert!(is_auto_fetch_due(interval, now_inst, now_sys, None, None));

        let recent_sys = now_sys - Duration::from_secs(120);
        assert!(!is_auto_fetch_due(
            interval,
            now_inst,
            now_sys,
            Some(recent_sys),
            None
        ));

        let stale_sys = now_sys - Duration::from_secs(601);
        assert!(is_auto_fetch_due(
            interval,
            now_inst,
            now_sys,
            Some(stale_sys),
            None
        ));

        let no_remotes_rec = AutoFetchRecord {
            last_attempt: now_inst - Duration::from_secs(1200),
            last_success: None,
            consecutive_failures: 0,
            next_allowed_at: now_inst,
            has_no_remotes: true,
        };
        assert!(!is_auto_fetch_due(
            interval,
            now_inst,
            now_sys,
            Some(stale_sys),
            Some(&no_remotes_rec)
        ));

        let backed_off_rec = AutoFetchRecord {
            last_attempt: now_inst - Duration::from_secs(60),
            last_success: None,
            consecutive_failures: 2,
            next_allowed_at: now_inst + Duration::from_secs(300),
            has_no_remotes: false,
        };
        assert!(!is_auto_fetch_due(
            interval,
            now_inst,
            now_sys,
            Some(stale_sys),
            Some(&backed_off_rec)
        ));

        let min_gap_rec = AutoFetchRecord {
            last_attempt: now_inst - Duration::from_secs(5),
            last_success: None,
            consecutive_failures: 0,
            next_allowed_at: now_inst - Duration::from_secs(1),
            has_no_remotes: false,
        };
        assert!(!is_auto_fetch_due(
            interval,
            now_inst,
            now_sys,
            Some(stale_sys),
            Some(&min_gap_rec)
        ));
    }
}

#[cfg(test)]
mod comparison_issue_tests {
    use super::*;

    #[test]
    fn issue_comes_from_the_snapshot_not_translated_text() {
        let worktree = WorktreeTarget {
            id: WorktreeId::new(42).unwrap(),
            root: "/sample".into(),
            path_revision: 1,
        };
        let mut repo = RepoRow::test_stub(worktree.clone());
        repo.loading = true;
        assert_eq!(repo.comparison_issue(), None);
        repo.loading = false;
        let branch = |upstream| SyncStatus::Branch {
            branch_ref: "refs/heads/example".into(),
            head_oid: "ab".repeat(20),
            upstream,
        };
        let config = UpstreamConfig {
            remote: "origin".into(),
            merge_ref: "refs/heads/example".into(),
        };
        for (status, expected) in [
            (
                branch(UpstreamStatus::NotConfigured),
                ComparisonIssue::NoUpstream,
            ),
            (
                branch(UpstreamStatus::Deleted {
                    config: config.clone(),
                    tracking_ref: None,
                }),
                ComparisonIssue::DeletedUpstream,
            ),
            (
                branch(UpstreamStatus::Unavailable {
                    config: config.clone(),
                    tracking_ref: None,
                }),
                ComparisonIssue::MissingUpstream,
            ),
            (
                SyncStatus::DetachedHead {
                    head_oid: "cd".repeat(20),
                },
                ComparisonIssue::Detached,
            ),
            (
                SyncStatus::UnbornBranch {
                    branch_ref: "refs/heads/example".into(),
                    upstream: None,
                },
                ComparisonIssue::Unborn,
            ),
            (
                SyncStatus::WorktreeUnavailable {
                    reason: "unavailable".into(),
                },
                ComparisonIssue::Unavailable,
            ),
            (
                SyncStatus::ReadFailed {
                    reason: "未设置上游".into(),
                },
                ComparisonIssue::ReadFailed,
            ),
        ] {
            repo.snapshot = Some(SyncSnapshot {
                worktree: worktree.clone(),
                status,
            });
            repo.publish();
            repo.issue = Some("same label".into());
            assert_eq!(repo.comparison_issue(), Some(expected));
        }
        let resolved = branch(UpstreamStatus::Resolved {
            config,
            tracking_ref: "refs/remotes/origin/example".into(),
            oid: "ef".repeat(20),
            comparison: Ok(SyncCounts::from_left_right(1, 2)),
        });
        repo.snapshot = Some(SyncSnapshot {
            worktree,
            status: resolved.clone(),
        });
        repo.failure = Some((resolved, "offline".into()));
        repo.publish();
        assert_eq!(repo.comparison_issue(), Some(ComparisonIssue::FetchFailed));
        repo.failure = None;
        repo.publish();
        assert_eq!(repo.comparison_issue(), None);
    }
}
