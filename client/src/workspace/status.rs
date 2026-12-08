use super::*;
use crate::registry::HistoricalCounts;
use crate::worktree::{SyncCounts, SyncStatus, UpstreamStatus};
use std::ffi::OsStr;
use std::sync::atomic::AtomicBool;

/// Snapshot of an in-flight group or parent+nested batch fetch operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchFetchProgress {
    pub label: String,
    pub total: usize,
    pub completed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub cancelling: bool,
}

pub(super) struct BatchFetchTracker {
    pub(super) label: String,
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
            label: self.label.clone(),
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
    /// 工作区本地未提交改动数（由后台轻量 `dirty` 池或当前选中仓的 `staging::changes` 异步更新）。
    pub local_changes: Option<git::LocalChangesCount>,
    /// 该仓库关联的额外 linked worktree 数量（由状态读出的 `<common_dir>/worktrees` 零子进程维护）。
    pub linked_worktree_count: usize,
    pub issue: Option<String>,
    pub historical: bool,
    pub historical_at: Option<SystemTime>,
    pub loading: bool,
    pub fetching: bool,
    pub stale: bool,
    pub last_fetch: Option<SystemTime>,
    snapshot: Option<SyncSnapshot>,
    common: Option<PathBuf>,
    stamp: Option<git::RepoStateStamp>,
    db_lookup_key: Option<(OsString, UpstreamConfig, OsString)>,
    read_again: bool,
    dirty_loading: bool,
    dirty_read_again: bool,
    pub(super) dirty_stale: bool,
    failure: Option<(SyncStatus, String)>,
    confirmed: Option<HistoricalCounts>,
    receipt: Option<Receipt>,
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
                    UpstreamStatus::NotConfigured => Some("未设置上游".to_owned()),
                    UpstreamStatus::Unavailable { .. } => Some("上游引用不可用".into()),
                    UpstreamStatus::Deleted { .. } => Some("上游已删除".into()),
                    UpstreamStatus::ReadFailed { reason } => Some(reason.clone()),
                    UpstreamStatus::Resolved { comparison, .. } => {
                        comparison.as_ref().err().cloned()
                    }
                },
            )
        }
        SyncStatus::DetachedHead { head_oid } => {
            (head_oid.chars().take(8).collect(), Some("分离 HEAD".into()))
        }
        SyncStatus::UnbornBranch { branch_ref, .. } => {
            (display_ref(branch_ref), Some("尚无提交".into()))
        }
        SyncStatus::WorktreeUnavailable { reason } => {
            ("—".into(), Some(format!("工作树不可访问（{reason}）")))
        }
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

impl RepoRow {
    /// Whether at least one sync snapshot has been loaded for this repository.
    pub fn has_status(&self) -> bool {
        self.snapshot.is_some()
    }

    /// 仓库是否正在后台统计本地未提交改动数。
    pub fn is_dirty_loading(&self) -> bool {
        self.dirty_loading
    }

    /// 仓库的本地改动数是否尚未扫描或已过期待按需补扫。
    pub fn is_dirty_unscanned(&self) -> bool {
        !self.dirty_loading && (self.dirty_stale || self.local_changes.is_none())
    }

    #[doc(hidden)]
    pub fn test_stub(target: WorktreeTarget) -> Self {
        Self::new(target)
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
            local_changes: None,
            linked_worktree_count: 0,
            issue: None,
            historical: false,
            historical_at: None,
            loading: false,
            fetching: false,
            stale: false,
            last_fetch: None,
            snapshot: None,
            common: None,
            stamp: None,
            db_lookup_key: None,
            read_again: false,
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
        if let Some((previous, message)) = &self.failure {
            if source(previous).is_some() && source(previous) == source(&snapshot.status) {
                self.issue = Some(format!("Fetch 失败（{message}）"));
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
    pub(super) fn start_status(&mut self, id: WorktreeId) {
        self.start_status_inner(id, false);
    }

    /// 在独立低并发 `dirty` 线程池异步统计仓库本地改动数，避免阻塞 UI 与核心同步池。
    pub(super) fn start_dirty_check(&mut self, id: WorktreeId) {
        let Some(row) = self.repo_mut(id) else {
            return;
        };
        row.dirty_stale = false;
        if row.dirty_loading {
            row.dirty_read_again = true;
            return;
        }
        row.dirty_loading = true;
        let target = row.target.clone();
        self.runtime.dirty.run(move || {
            let result = git::read_local_changes_count(&target.root);
            Event::DirtyCount { target, result }
        });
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
        let next = result.ok();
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
        self.runtime.status.run(move || {
            if latest.load(Ordering::Relaxed) != request {
                return Event::Noop;
            }
            let snapshot = git::read_sync(&target);
            Event::ActiveLinkedStatus {
                request,
                target,
                snapshot,
            }
        });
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
        self.start_status_inner(id, true);
    }

    fn start_status_inner(&mut self, id: WorktreeId, skip_if_unchanged: bool) {
        let Some(row) = self.repo_mut(id) else {
            return;
        };
        row.stale = false;
        if row.loading {
            row.read_again = true;
            return;
        }
        row.loading = true;
        let target = row.target.clone();
        let stamp = if skip_if_unchanged && row.has_status() {
            row.stamp.clone()
        } else {
            None
        };
        self.runtime.status.run(move || {
            if let Some(prev_stamp) = stamp
                && prev_stamp.is_unchanged()
            {
                return Event::StatusUnchanged { target };
            }
            let result = git::read_sync_with_common(&target);
            Event::Status {
                common: result.common,
                snapshot: result.snapshot,
                stamp: result.stamp,
                linked_worktree_count: result.linked_worktree_count,
            }
        });
    }

    pub(super) fn apply_status_unchanged(&mut self, target: WorktreeTarget) {
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            return;
        };
        row.loading = false;
        row.stale = false;
        if std::mem::take(&mut row.read_again) {
            self.start_status(target.id);
        }
    }

    pub(super) fn apply_status(
        &mut self,
        snapshot: SyncSnapshot,
        common: Option<PathBuf>,
        stamp: Option<git::RepoStateStamp>,
        linked_worktree_count: usize,
    ) {
        let target = snapshot.worktree.clone();
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            return;
        };
        row.loading = false;
        row.stale = false;
        row.linked_worktree_count = linked_worktree_count;
        if common.is_some() {
            row.common = common.clone();
        }
        if std::mem::take(&mut row.read_again) {
            self.start_status(target.id);
            return;
        }
        if row.snapshot.as_ref().and_then(|s| tracking(&s.status)) != tracking(&snapshot.status) {
            row.last_fetch = None;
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
        self.bump_board_version();
        match lookup {
            Some(key) => {
                let needs_db = verified.is_some()
                    || self
                        .repo(target.id)
                        .is_none_or(|r| r.db_lookup_key.as_ref() != Some(&key));
                if needs_db {
                    if let Some(row) = self.repo_mut(target.id) {
                        row.db_lookup_key = Some(key.clone());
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
                }
            }
            None => {
                if let Some(row) = self.repo_mut(target.id) {
                    row.db_lookup_key = None;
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
        if let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target)
            && row.snapshot.as_ref().and_then(|s| tracking(&s.status))
                == Some((&config, reference.as_os_str()))
        {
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
    }

    /// Current group/nested batch fetch progress, if any batch fetch is running.
    pub fn batch_fetch_progress(&self) -> Option<BatchFetchProgress> {
        self.batch_fetch.as_ref().map(BatchFetchTracker::snapshot)
    }

    /// Starts a tracked batch fetch for `ids` (group or parent + nested sub-repos), skipping
    /// repositories known to be detached or without an upstream and supporting one-click cancel.
    pub(super) fn start_batch_fetch(&mut self, label: String, ids: Vec<WorktreeId>) {
        if ids.is_empty() {
            return;
        }
        // Deduplicate while preserving order.
        let mut unique = Vec::with_capacity(ids.len());
        let mut seen = BTreeSet::new();
        for id in ids {
            if seen.insert(id) {
                unique.push(id);
            }
        }

        if let Some(tracker) = self.batch_fetch.as_ref()
            && tracker.cancelling
        {
            self.message = Some(
                crate::i18n::tr(
                    "正在取消上一批刷新，请稍候完成后再启动新批次",
                    "Previous batch fetch is still cancelling; wait for it to settle",
                )
                .to_owned(),
            );
            return;
        }

        let reuse_active = self.batch_fetch.is_some();
        let cancel = if reuse_active {
            self.batch_fetch.as_ref().unwrap().cancel.clone()
        } else {
            Arc::new(AtomicBool::new(false))
        };

        let mut queued = Vec::new();
        let mut skipped = 0usize;
        for id in unique {
            let skip_fetch = self
                .repo(id)
                .and_then(|row| row.snapshot.as_ref())
                .is_some_and(|snap| {
                    matches!(
                        snap.status,
                        SyncStatus::DetachedHead { .. }
                            | SyncStatus::Branch {
                                upstream: UpstreamStatus::NotConfigured,
                                ..
                            }
                            | SyncStatus::UnbornBranch { upstream: None, .. }
                    )
                });
            if skip_fetch {
                skipped += 1;
                self.start_status_if_changed(id);
            } else if self.start_fetch_inner(id, Some(cancel.clone())) {
                queued.push(id);
            }
        }

        if queued.is_empty() {
            return;
        }

        if let Some(tracker) = self.batch_fetch.as_mut().filter(|t| !t.cancelling) {
            if tracker.label != label {
                tracker.label = crate::i18n::tr("多个分组", "Multiple Groups").to_owned();
            }
            for id in queued {
                if tracker.pending.insert(id) {
                    tracker.total += 1;
                }
            }
            tracker.skipped += skipped;
        } else {
            let total = queued.len();
            self.batch_fetch = Some(BatchFetchTracker {
                label,
                cancel,
                pending: queued.into_iter().collect(),
                total,
                completed: 0,
                failed: 0,
                skipped,
                cancelled_count: 0,
                cancelling: false,
            });
        }
        self.bump_board_version();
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
                    if crate::i18n::is_zh() {
                        format!(
                            "已取消批量刷新（已完成 {}/{}，跳过剩余 {} 个）",
                            tracker.completed, tracker.total, tracker.cancelled_count
                        )
                    } else {
                        format!(
                            "Cancelled batch fetch ({}/{} finished, {} skipped)",
                            tracker.completed, tracker.total, tracker.cancelled_count
                        )
                    }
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
        let _ = self.start_fetch_inner(id, None);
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
                self.message = Some("当前仓库的写操作结束后可再次获取".into());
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
                self.message = Some("同仓库的关联工作树正在获取远端引用，请稍候".into());
            }
            return;
        }
        let Some(row) = self.repo_mut(id) else {
            return;
        };
        if row.fetching {
            return;
        }
        row.fetching = true;
        let target = row.target.clone();
        self.bump_board_version();
        let fetch = self.runtime.fetch.clone();
        self.runtime.status.execute(move || {
            let result = git::read_sync_with_common(&target);
            let before = result.snapshot;
            let common = result.common;
            fetch.run(move || {
                let result = git::fetch_all_remotes(&before);
                Event::FetchedAll {
                    before,
                    common,
                    result,
                    at: SystemTime::now(),
                }
            });
        });
    }

    fn start_fetch_inner(&mut self, id: WorktreeId, cancel: Option<Arc<AtomicBool>>) -> bool {
        let common = self.repo(id).and_then(|row| row.common.as_ref()).cloned();
        let target_tracking = self
            .repo(id)
            .and_then(|row| row.snapshot.as_ref())
            .and_then(|s| tracking(&s.status))
            .map(|(c, r)| (c.clone(), r.to_owned()));
        if self.writes.iter().any(|(other, write)| {
            write.running()
                && (*other == id
                    || common.is_some()
                        && self.repo(*other).and_then(|r| r.common.as_ref()) == common.as_ref())
        }) {
            if self.selected == Some(id) {
                self.message = Some("当前仓库的写操作结束后可再次刷新".into());
            }
            return false;
        }
        // Avoid concurrent fetches writing the exact same remote-tracking ref in a shared common_dir.
        if let Some(ref common_dir) = common
            && self.repos.iter().any(|r| {
                r.target.id != id
                    && r.fetching
                    && r.common.as_ref() == Some(common_dir)
                    && (target_tracking.is_none()
                        || r.snapshot
                            .as_ref()
                            .and_then(|s| tracking(&s.status))
                            .map(|(c, rf)| (c.clone(), rf.to_owned()))
                            == target_tracking)
            })
        {
            return false;
        }
        let Some(row) = self.repo_mut(id) else {
            return false;
        };
        if row.fetching {
            return false;
        }
        row.fetching = true;
        let target = row.target.clone();
        self.bump_board_version();
        let fetch = self.runtime.fetch.clone();
        let events = self.runtime.events_sender();
        self.runtime.status.execute(move || {
            if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                let _ = events.send_blocking(Update(Event::FetchCancelled { target }));
                return;
            }
            let result = git::read_sync_with_common(&target);
            let before = result.snapshot;
            let common = result.common;
            fetch.run(move || {
                if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                    return Event::FetchCancelled {
                        target: before.worktree,
                    };
                }
                let result = git::fetch_upstream(&before);
                Event::Fetched {
                    before,
                    common,
                    result,
                    at: SystemTime::now(),
                }
            });
        });
        true
    }

    pub(super) fn related_worktrees(&self, target: &WorktreeTarget) -> Vec<WorktreeId> {
        let common = self.repo(target.id).and_then(|row| row.common.as_ref());
        self.repos
            .iter()
            .filter(|row| {
                row.target == *target || (common.is_some() && row.common.as_ref() == common)
            })
            .map(|row| row.target.id)
            .collect()
    }

    pub(super) fn apply_fetch(
        &mut self,
        before: SyncSnapshot,
        common: Option<PathBuf>,
        result: Result<FetchOutcome, String>,
        at: SystemTime,
    ) {
        let target = before.worktree;
        let failed = result.is_err();
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            self.record_batch_fetch_settlement(target.id, failed, false);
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
                affected = self.record_fetch_outcome(&target, common.as_deref(), outcome, at)
            }
        }
        self.record_batch_fetch_settlement(target.id, failed, false);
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

    pub(super) fn apply_fetch_all(
        &mut self,
        before: SyncSnapshot,
        common: Option<PathBuf>,
        result: Result<FetchAllOutcome, String>,
        at: SystemTime,
    ) {
        let target = before.worktree;
        let Some(row) = self.repo_mut(target.id).filter(|r| r.target == target) else {
            return;
        };
        row.fetching = false;
        row.failure = None;
        let mut affected = vec![target.id];
        match result {
            Err(err) => {
                self.message = Some(if crate::i18n::is_zh() {
                    format!("获取远端失败：{err}")
                } else {
                    format!("Fetch failed: {err}")
                });
                if let Some(row) = self.repo_mut(target.id) {
                    row.failure = Some((before.status, err));
                    row.publish();
                }
            }
            Ok(outcome) => {
                let summary = format_fetch_all_summary(&outcome);
                affected =
                    self.record_fetch_outcome(&target, common.as_deref(), outcome.upstream, at);
                // 全量 fetch 更新的是整个仓库共享的 refs/remotes/*，即使当前分支未设上游也要联动同仓 worktree。
                if common.is_some() {
                    for sibling in &self.repos {
                        if sibling.common.as_deref() == common.as_deref()
                            && !affected.contains(&sibling.target.id)
                        {
                            affected.push(sibling.target.id);
                        }
                    }
                }
                self.message = Some(summary);
            }
        }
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
        if shared && common.is_some() {
            for sibling in &self.repos {
                if sibling.target == *target || sibling.common.as_deref() != common {
                    continue;
                }
                affected.push(sibling.target.id);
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
}

fn format_fetch_all_summary(outcome: &FetchAllOutcome) -> String {
    let zh = crate::i18n::is_zh();
    if outcome.remote_count == 0 {
        return if zh {
            "当前仓库未配置远端仓库".into()
        } else {
            "No remotes configured for this repository".into()
        };
    }
    let mut parts = Vec::new();
    if outcome.new_branches > 0 {
        parts.push(if zh {
            format!("新增 {} 个分支", outcome.new_branches)
        } else {
            format!("{} new branch(es)", outcome.new_branches)
        });
    }
    if outcome.updated_branches > 0 {
        parts.push(if zh {
            format!("更新 {} 个分支", outcome.updated_branches)
        } else {
            format!("{} updated", outcome.updated_branches)
        });
    }
    if outcome.pruned_branches > 0 {
        parts.push(if zh {
            format!("清理 {} 个已删分支", outcome.pruned_branches)
        } else {
            format!("{} pruned", outcome.pruned_branches)
        });
    }
    if outcome.updated_tags > 0 {
        parts.push(if zh {
            format!("更新 {} 个标签", outcome.updated_tags)
        } else {
            format!("{} tag(s)", outcome.updated_tags)
        });
    }
    let mut message = if parts.is_empty() {
        if zh {
            format!("已获取全部远端（共 {} 个），已是最新", outcome.remote_count)
        } else {
            format!(
                "Fetched {} remote(s) — already up to date",
                outcome.remote_count
            )
        }
    } else if zh {
        format!("已获取远端更新：{}", parts.join("、"))
    } else {
        format!("Fetched remotes: {}", parts.join(", "))
    };
    if !outcome.warnings.is_empty() {
        let warning = outcome.warnings.join("；");
        if zh {
            message.push_str(&format!("（部分远端失败：{warning}）"));
        } else {
            message.push_str(&format!(" (partial failures: {warning})"));
        }
    }
    message
}
