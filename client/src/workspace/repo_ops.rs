use crate::tr;
use crate::tr_format;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};

use super::{
    Event, Panel, Workspace, WorktreeId,
    browse_cache::PatchKey,
    daily::{Effect, PanelRead},
    runtime::{LOCAL_LIMIT, LatestRead, ReadKey},
};
use crate::{
    branch_ops::{self, BranchSnapshot},
    conflict_ops::{self, ConflictStrategy, ThreeWayConflict},
    history::{self, BlameLine, ChangedFile, FileRevision},
    history_ops::{
        self, DropChangesOutcome, ResetMode, ResetPreview, RevertAbortOutcome, RevertOptions,
        RevertOutcome, RevertPreview, RevertStatus, TagInfo,
    },
    merge_ops::{self, MergeAbortOutcome, MergeMode, MergeOutcome, MergePreview, MergeStatus},
    rebase_ops::{
        self, InteractiveRebasePreview, RebaseAbortOutcome, RebaseOutcome, RebasePreview,
        RebaseStatus, RebaseTodoItem,
    },
    repo_admin::{
        self, LinkedWorktreeInfo, RemoteEntry, WorktreeMetrics, WorktreeSyncOutcome,
        WorktreeSyncPreview, WorktreeSyncStrategy,
    },
    staging::{
        self, ChangesHead, ChangesSnapshot, CommitOptions, CommitScope, DiffSide, FileChange,
    },
    worktree::WorktreeTarget,
};

#[derive(Clone, Debug)]
pub enum RepoOpAction {
    ReloadStates,
    CancelPreview,
    UndoLastCommit {
        target: WorktreeTarget,
        head_oid: String,
    },
    PrepareReset {
        target: WorktreeTarget,
        oid: String,
    },
    ExecuteReset {
        preview_id: u64,
        mode: ResetMode,
    },
    PrepareRevert {
        target: WorktreeTarget,
        oid: String,
    },
    ExecuteRevert {
        preview_id: u64,
        options: RevertOptions,
    },
    ExecuteRevertBatch {
        target: WorktreeTarget,
        oids_newest_first: Vec<String>,
    },
    MarkRevertResolved {
        status: Arc<RevertStatus>,
        path: PathBuf,
    },
    ContinueRevert {
        status: Arc<RevertStatus>,
    },
    AbortRevert {
        status: Arc<RevertStatus>,
    },
    PrepareMerge {
        target: WorktreeTarget,
        source_ref: OsString,
    },
    ExecuteMerge {
        preview_id: u64,
        mode: MergeMode,
    },
    MarkMergeResolved {
        status: Arc<MergeStatus>,
        path: PathBuf,
    },
    CommitMerge {
        status: Arc<MergeStatus>,
        snapshot: Arc<ChangesSnapshot>,
        message: String,
    },
    AbortMerge {
        status: Arc<MergeStatus>,
    },
    CreateTag {
        target: WorktreeTarget,
        oid: String,
        name: String,
        message: Option<String>,
    },
    DeleteTag {
        target: WorktreeTarget,
        name: String,
    },
    PushTag {
        target: WorktreeTarget,
        remote: String,
        name: String,
    },
    CreateBranchAt {
        target: WorktreeTarget,
        name: String,
        start_oid: String,
        checkout: bool,
    },
    RenameBranch {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        new_name: String,
    },
    DeleteBranch {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        force: bool,
    },
    CheckoutRemoteBranch {
        snapshot: Arc<BranchSnapshot>,
        remote_ref: OsString,
        local_name: String,
    },
    DeleteRemoteBranch {
        target: WorktreeTarget,
        remote: String,
        branch: String,
    },
    CheckoutAndRebase {
        target: WorktreeTarget,
        branch_ref: OsString,
        onto_ref: OsString,
        autostash: bool,
    },
    OpenConflict {
        target: WorktreeTarget,
        path: PathBuf,
    },
    CloseConflict,
    ResolveConflict {
        conflict: Arc<ThreeWayConflict>,
        strategy: ConflictStrategy,
    },
    RollbackFile {
        target: WorktreeTarget,
        head: ChangesHead,
        side: DiffSide,
        file: FileChange,
    },
    RollbackFiles {
        target: WorktreeTarget,
        head: ChangesHead,
        files: Vec<(DiffSide, FileChange)>,
    },
    LoadHeadMessage {
        target: WorktreeTarget,
    },
    AmendCommit {
        target: WorktreeTarget,
        snapshot: Arc<ChangesSnapshot>,
        head_oid: String,
        scope: CommitScope,
        message: String,
        options: CommitOptions,
    },
    PrepareRebase {
        target: WorktreeTarget,
        onto_ref: OsString,
    },
    ExecuteRebase {
        preview_id: u64,
        autostash: bool,
    },
    PrepareInteractiveRebase {
        target: WorktreeTarget,
        from_oid: String,
    },
    ExecuteInteractiveRebase {
        preview_id: u64,
        items: Vec<RebaseTodoItem>,
        autostash: bool,
    },
    MarkRebaseResolved {
        status: Arc<RebaseStatus>,
        path: PathBuf,
    },
    ContinueRebase {
        status: Arc<RebaseStatus>,
    },
    SkipRebase {
        status: Arc<RebaseStatus>,
    },
    AbortRebase {
        status: Arc<RebaseStatus>,
    },
    CloneRepository {
        url: String,
        destination: PathBuf,
        branch: Option<String>,
        group: Option<super::GroupId>,
        proxy_override: Option<crate::proxy::RepoProxyRule>,
        save_proxy_override: bool,
        note: String,
    },
    InitRepository {
        directory: PathBuf,
        initial_branch: Option<String>,
        group: Option<super::GroupId>,
    },
    LoadRemotes {
        target: WorktreeTarget,
    },
    AddRemote {
        target: WorktreeTarget,
        name: String,
        url: String,
    },
    EditRemote {
        target: WorktreeTarget,
        expected: Box<RemoteEntry>,
        fetch: Option<String>,
        push: repo_admin::PushUrlEdit,
    },
    SetRemoteUrl {
        target: WorktreeTarget,
        name: String,
        fetch_url: String,
        push_url: Option<String>,
    },
    RemoveRemote {
        target: WorktreeTarget,
        name: String,
    },
    LoadWorktrees {
        target: WorktreeTarget,
    },
    AddLinkedWorktree {
        target: WorktreeTarget,
        path: PathBuf,
        new_branch: Option<String>,
        commit_or_branch: String,
        register: bool,
        switch_after: bool,
    },
    LockLinkedWorktree {
        target: WorktreeTarget,
        path: PathBuf,
        reason: Option<String>,
    },
    UnlockLinkedWorktree {
        target: WorktreeTarget,
        path: PathBuf,
    },
    RemoveLinkedWorktree {
        target: WorktreeTarget,
        path: PathBuf,
        force: bool,
        delete_branch: Option<(String, bool)>,
    },
    PruneLinkedWorktrees {
        target: WorktreeTarget,
    },
    PrepareWorktreeSync {
        target: WorktreeTarget,
        base_ref: Option<OsString>,
        base_oid: Option<String>,
        main_base_ref: Option<OsString>,
        main_base_oid: Option<String>,
    },
    ExecuteWorktreeSync {
        preview_id: u64,
        strategy: WorktreeSyncStrategy,
        autostash: bool,
    },
    LoadFileInspect {
        target: WorktreeTarget,
        revision: String,
        path: PathBuf,
    },
    LoadCompareRevisions {
        target: WorktreeTarget,
        from_oid: String,
        to_oid: String,
    },
    LoadCompareDiff {
        target: WorktreeTarget,
        from_oid: String,
        to_oid: String,
        file: ChangedFile,
    },
    LoadCompareWorkingTree {
        target: WorktreeTarget,
        from_oid: String,
    },
    LoadCompareWorkingTreeDiff {
        target: WorktreeTarget,
        from_oid: String,
        file: ChangedFile,
    },
    LoadTags {
        target: WorktreeTarget,
    },
    LoadRemoteBranches {
        target: WorktreeTarget,
    },
    SetBranchUpstream {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        upstream: Option<String>,
    },
    ApplyPatch(Arc<history_ops::patch::Review>),
    ApplySelectedFileChanges {
        target: WorktreeTarget,
        oids: Vec<String>,
        files: Vec<ChangedFile>,
        reverse: bool,
        explicit_parent: Option<String>,
    },
    GetFilesFromRevision {
        target: WorktreeTarget,
        oid: String,
        files: Vec<ChangedFile>,
    },
    RestoreFile(Arc<history_ops::RestoreReview>),
    ExtractSelectedChanges {
        target: WorktreeTarget,
        commit_oid: String,
        files: Vec<ChangedFile>,
        new_message: String,
    },
    DropSelectedChanges {
        target: WorktreeTarget,
        commit_oid: String,
        files: Vec<ChangedFile>,
    },
}

#[derive(Clone, Debug)]
pub struct FileInspectData {
    pub target: WorktreeTarget,
    pub path: PathBuf,
    pub revision: String,
    pub history: Arc<Vec<FileRevision>>,
    pub blame: Arc<Vec<BlameLine>>,
    pub history_pending: bool,
    pub blame_pending: bool,
    pub history_error: Option<String>,
    pub blame_error: Option<String>,
}

#[derive(Clone, Debug)]
pub struct CompareRevisionsData {
    pub target: WorktreeTarget,
    pub from_oid: String,
    pub to_oid: String,
    pub to_working_tree: bool,
    pub files: Arc<[ChangedFile]>,
    pub tree: Box<history::compare_tree::CompareFileTree>,
    pub diff_failed: bool,
    pub selected_file: Option<ChangedFile>,
    pub diff: Option<Arc<crate::diff_encoding::DiffText>>,
}

#[derive(Clone, Debug)]
pub enum RepoOpPreview {
    Reset(Arc<ResetPreview>),
    Revert(Arc<RevertPreview>),
    Merge(Arc<MergePreview>),
    Rebase(Arc<RebasePreview>),
    InteractiveRebase(Arc<InteractiveRebasePreview>),
    WorktreeSync(Arc<WorktreeSyncPreview>),
}

#[derive(Default)]
pub struct RepoOpsState {
    pub merge_status: Option<Arc<MergeStatus>>,
    pub revert_status: Option<Arc<RevertStatus>>,
    pub rebase_status: Option<Arc<RebaseStatus>>,
    pub conflict: Option<Arc<ThreeWayConflict>>,
    pub conflict_loading: bool,
    pub conflict_attention_seq: u64,
    pub conflict_attention_target: Option<WorktreeTarget>,
    pub head_message: Option<(WorktreeTarget, String)>,
    pub remotes: Option<(WorktreeTarget, Vec<RemoteEntry>)>,
    pub remotes_loading: bool,
    pub remotes_error: Option<String>,
    remotes_read: LatestRead,
    pub tags: Option<(WorktreeTarget, Vec<TagInfo>)>,
    pub tags_loading: bool,
    pub remote_branches: Option<(WorktreeTarget, Vec<String>)>,
    pub remote_branches_loading: bool,
    pub worktrees: Option<(WorktreeTarget, Vec<LinkedWorktreeInfo>)>,
    pub worktrees_owner: Option<WorktreeId>,
    pub worktrees_version: u64,
    pub worktree_metrics: BTreeMap<PathBuf, WorktreeMetrics>,
    pub worktrees_loading: bool,
    pub worktree_metrics_loading: bool,
    pub file_inspect: Option<Arc<FileInspectData>>,
    pub file_inspect_loading: bool,
    pub compare: Option<CompareRevisionsData>,
    pub compare_loading: bool,
    pub compare_diff_loading: bool,
    pub admin_busy: bool,
    pub loading: bool,
    pub state_failed: bool,
    pub preparing: bool,
    pub preview: Option<RepoOpPreview>,
    pub preview_id: u64,
    pub error: Option<String>,
    pub pending_cloned_proxy_save: Option<(PathBuf, crate::proxy::RepoProxyRule)>,
    state_request: u64,
    preview_request: u64,
    conflict_request: u64,
    head_msg_request: u64,
    remotes_request: u64,
    tags_request: u64,
    remote_branches_request: u64,
    worktrees_request: u64,
    worktree_metrics_request: u64,
    worktrees_include_metrics: bool,
    admin_request: u64,
    inspect_request: u64,
    inspections: super::browse_cache::Recent<(String, PathBuf), Arc<FileInspectData>, 3>,
    inspect_read: LatestRead,
    compare_list_read: LatestRead,
    compare_read: LatestRead,
    compare_patch: Option<PatchKey>,
    compare_request: u64,
    compare_diff_request: u64,
}

impl RepoOpsState {
    pub fn cancel_remote_list(&mut self) {
        self.remotes_read.cancel();
        self.remotes_loading = false;
    }

    pub fn compare_list_request(&self) -> u64 {
        self.compare_request
    }

    pub fn comparison_request(&self) -> u64 {
        self.compare_diff_request
    }

    fn remember_inspect(&mut self) {
        if let Some(data) = self.file_inspect.as_ref()
            && !self.file_inspect_loading
            && crate::git::is_oid(data.revision.as_bytes())
            && data.history_error.is_none()
            && data.blame_error.is_none()
            && data.blame.len() <= 15_000
            && data.history.len() <= 512
        {
            self.inspections
                .put((data.revision.clone(), data.path.clone()), data.clone());
        }
    }

    /// Reset per-checkout state while preserving any running
    /// global `Clone` / `Init` / `AddLinkedWorktree` admin operation still running in flight.
    pub(super) fn reset_for_worktree_switch(&mut self) {
        let admin_busy = self.admin_busy;
        let admin_request = self.admin_request;
        let pending_cloned_proxy_save = self.pending_cloned_proxy_save.take();
        *self = Self::default();
        self.admin_busy = admin_busy;
        self.admin_request = admin_request;
        self.pending_cloned_proxy_save = pending_cloned_proxy_save;
    }

    /// 在同一仓库的不同关联工作树之间切换时保留 worktree 列表与缓存度量，防止侧边栏闪白重载。
    pub(super) fn reset_for_linked_switch(&mut self) {
        let admin_busy = self.admin_busy;
        let admin_request = self.admin_request;
        let pending_cloned_proxy_save = self.pending_cloned_proxy_save.take();
        let conflict_attention_seq = self.conflict_attention_seq;
        let worktrees = self.worktrees.take();
        let worktrees_owner = self.worktrees_owner;
        let worktrees_version = self.worktrees_version;
        let worktree_metrics = std::mem::take(&mut self.worktree_metrics);
        let worktrees_loading = self.worktrees_loading;
        let worktree_metrics_loading = self.worktree_metrics_loading;
        let worktrees_request = self.worktrees_request;
        let worktree_metrics_request = self.worktree_metrics_request;
        let worktrees_include_metrics = self.worktrees_include_metrics;
        *self = Self::default();
        self.admin_busy = admin_busy;
        self.admin_request = admin_request;
        self.pending_cloned_proxy_save = pending_cloned_proxy_save;
        self.conflict_attention_seq = conflict_attention_seq;
        self.worktrees = worktrees;
        self.worktrees_owner = worktrees_owner;
        self.worktrees_version = worktrees_version;
        self.worktree_metrics = worktree_metrics;
        self.worktrees_loading = worktrees_loading;
        self.worktree_metrics_loading = worktree_metrics_loading;
        self.worktrees_request = worktrees_request;
        self.worktree_metrics_request = worktree_metrics_request;
        self.worktrees_include_metrics = worktrees_include_metrics;
    }
}

pub(super) struct RepoOpStates {
    merge: Result<Option<MergeStatus>, String>,
    revert: Result<Option<RevertStatus>, String>,
    rebase: Result<Option<RebaseStatus>, String>,
}

pub(super) enum RepoOpEvent {
    States(u64, Box<RepoOpStates>),
    Preview(u64, Result<RepoOpPreview, String>),
    Conflict(u64, Result<Box<ThreeWayConflict>, String>),
    HeadMessage(u64, WorktreeTarget, Result<String, String>),
    Remotes(u64, WorktreeTarget, Result<Vec<RemoteEntry>, String>),
    Tags(u64, WorktreeTarget, Result<Vec<TagInfo>, String>),
    RemoteBranches(u64, WorktreeTarget, Result<Vec<String>, String>),
    Worktrees(u64, WorktreeTarget, Result<Vec<LinkedWorktreeInfo>, String>),
    WorktreeMetrics(u64, WorktreeId, BTreeMap<PathBuf, WorktreeMetrics>),
    AdminCreated {
        serial: u64,
        group: Option<super::GroupId>,
        register: bool,
        owner_id: Option<WorktreeId>,
        switch_after: bool,
        cloned_proxy_rule: Option<crate::proxy::RepoProxyRule>,
        note: String,
        result: Result<(PathBuf, String), String>,
    },
    FileHistory(u64, Result<Vec<FileRevision>, String>),
    FileBlame(u64, Result<Vec<BlameLine>, String>),
    CompareRevisions(u64, Result<Box<CompareRevisionsData>, String>),
    CompareDiff(
        u64,
        ChangedFile,
        Result<crate::diff_encoding::DiffText, String>,
    ),
}

fn event(e: RepoOpEvent) -> Event {
    Event::RepoOp(Box::new(e))
}

impl Workspace {
    pub(super) fn load_repo_op_states(&mut self) {
        let Some(target) = self
            .current_target()
            .filter(|target| !self.writing(target.id))
        else {
            return;
        };
        let request = self.next_id();
        self.repo_ops.state_request = request;
        self.latest_repo_op_states_request
            .store(request, Ordering::Relaxed);
        self.repo_ops.loading = true;
        let latest = self.latest_repo_op_states_request.clone();
        self.runtime.prefetch.read_latest(
            ReadKey::Operations,
            latest,
            request,
            move |error| {
                event(RepoOpEvent::States(
                    request,
                    Box::new(RepoOpStates {
                        merge: Err(error.clone()),
                        revert: Err(error.clone()),
                        rebase: Err(error),
                    }),
                ))
            },
            move || {
                let merge = merge_ops::read_state(&target);
                let revert = history_ops::read_revert_state(&target);
                let rebase = rebase_ops::read_state(&target);
                event(RepoOpEvent::States(
                    request,
                    Box::new(RepoOpStates {
                        merge,
                        revert,
                        rebase,
                    }),
                ))
            },
        );
    }

    /// 异步加载当前选中仓库的关联工作树列表；当处于 Worktree 面板时顺带刷新每项本地改动与提交差。
    pub(super) fn load_worktrees(&mut self, include_metrics: bool) {
        let Some(owner) = self.owner_target() else {
            return;
        };
        if self.writing(owner.id) {
            return;
        }
        let request = self.next_id();
        self.repo_ops.worktrees_request = request;
        self.repo_ops.worktrees_loading = true;
        if include_metrics {
            self.repo_ops.worktrees_include_metrics = true;
        }
        self.latest_worktrees_request
            .store(request, Ordering::Relaxed);
        let latest = self.latest_worktrees_request.clone();
        let pool = if self.panel == Panel::Worktrees {
            &self.runtime.detail
        } else {
            &self.runtime.prefetch
        };
        let timeout_owner = owner.clone();
        pool.read_latest(
            ReadKey::Worktrees,
            latest,
            request,
            move |error| event(RepoOpEvent::Worktrees(request, timeout_owner, Err(error))),
            move || {
                let result = repo_admin::list_worktrees(&owner);
                event(RepoOpEvent::Worktrees(request, owner, result))
            },
        );
    }

    fn load_worktree_metrics(&mut self, owner_id: WorktreeId, list: Vec<LinkedWorktreeInfo>) {
        if list.is_empty() {
            self.repo_ops.worktree_metrics.clear();
            self.repo_ops.worktree_metrics_loading = false;
            return;
        }
        let request = self.next_id();
        self.repo_ops.worktree_metrics_request = request;
        self.repo_ops.worktree_metrics_loading = true;
        self.latest_worktrees_metrics_request
            .store(request, Ordering::Relaxed);
        let latest = self.latest_worktrees_metrics_request.clone();
        self.runtime.dirty.read_latest(
            ReadKey::Metrics,
            latest.clone(),
            request,
            move |_| {
                event(RepoOpEvent::WorktreeMetrics(
                    request,
                    owner_id,
                    BTreeMap::new(),
                ))
            },
            move || {
                let metrics = repo_admin::read_worktree_metrics(&list, 32, || {
                    latest.load(Ordering::Relaxed) != request
                });
                event(RepoOpEvent::WorktreeMetrics(request, owner_id, metrics))
            },
        );
    }

    pub(super) fn cancel_repo_op_preview(&mut self) {
        self.repo_ops.preview_request = self.next_id();
        self.repo_ops.preparing = false;
        self.repo_ops.preview = None;
        self.repo_ops.preview_id = 0;
    }

    /// Only live, fully validated rows can authorize a merge commit. In
    /// particular an empty *valid* index diff is allowed for a merge.
    pub fn merge_review_snapshot(
        &self,
        status: &Arc<MergeStatus>,
    ) -> Option<&Arc<ChangesSnapshot>> {
        let changes = self.daily.changes.as_ref()?;
        (!self.repo_ops.loading
            && !self.repo_ops.state_failed
            && !self.daily.changes_loading
            && !self.daily.awaiting_validation()
            && !self.daily.changes_summary.has_conflicts
            && !self.writing(status.worktree().id)
            && status.conflicts().is_empty()
            && self.current_merge_status(status)
            && status.matches_snapshot(changes))
        .then_some(changes)
    }

    pub(super) fn install_merge_review(&mut self, status: Box<MergeStatus>) {
        // Drop any outstanding read from before the merge. The worker has
        // already verified both heads and the checked-out worktree.
        let request = self.next_id();
        self.repo_ops.state_request = request;
        self.latest_repo_op_states_request
            .store(request, Ordering::Relaxed);
        self.repo_ops.loading = false;
        self.repo_ops.state_failed = false;
        self.repo_ops.merge_status = Some(Arc::from(status));
        self.browse.indicators.current.other_blocked = true;
    }

    fn current_merge_status(&self, status: &Arc<MergeStatus>) -> bool {
        self.active_target() == Some(status.worktree())
            && self
                .repo_ops
                .merge_status
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, status))
    }

    fn current_revert_status(&self, status: &Arc<RevertStatus>) -> bool {
        self.current_target().as_ref() == Some(status.worktree())
            && self
                .repo_ops
                .revert_status
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, status))
    }

    fn current_rebase_status(&self, status: &Arc<RebaseStatus>) -> bool {
        self.current_target().as_ref() == Some(status.worktree())
            && self
                .repo_ops
                .rebase_status
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, status))
    }

    fn load_comparison(&mut self, target: WorktreeTarget, from_oid: String, to: Option<String>) {
        if self.current_target().as_ref() != Some(&target) {
            return;
        }
        let request = self.next_id();
        self.repo_ops.compare_request = request;
        self.repo_ops.compare_read.cancel();
        self.repo_ops.compare_patch = None;
        self.repo_ops.compare_diff_request = self.next_id();
        self.repo_ops.compare_diff_loading = false;
        self.repo_ops.compare_loading = true;
        // A replaced job is dropped by its producer. Retire the previous
        // tree separately so its paths are always freed off the UI thread.
        if let Some(previous) = self.repo_ops.compare.take() {
            self.runtime.detail.execute(move || drop(previous));
        }
        let current = self.repo_ops.compare_list_read.start();
        self.runtime.detail.replace_read(
            ReadKey::CompareList,
            current.clone(),
            move |err| event(RepoOpEvent::CompareRevisions(request, Err(err))),
            move || {
                if !current() {
                    return Event::Noop;
                }
                let files = match &to {
                    Some(to_oid) => history::compare_revisions(&target.root, &from_oid, to_oid),
                    None => history::compare_with_working_tree(&target.root, &from_oid),
                };
                if !current() {
                    return Event::Noop;
                }
                let result = files.map(|files| {
                    Box::new(CompareRevisionsData {
                        target,
                        from_oid,
                        to_working_tree: to.is_none(),
                        to_oid: to.unwrap_or_default(),
                        tree: Box::new(history::compare_tree::CompareFileTree::new_while(
                            &files, true, &current,
                        )),
                        files: files.into(),
                        selected_file: None,
                        diff_failed: false,
                        diff: None,
                    })
                });
                if !current() {
                    return Event::Noop;
                }
                event(RepoOpEvent::CompareRevisions(request, result))
            },
        );
    }

    pub(super) fn dispatch_repo_op(&mut self, action: RepoOpAction) {
        match action {
            RepoOpAction::ReloadStates => self.load_repo_op_states(),
            RepoOpAction::CancelPreview => self.cancel_repo_op_preview(),
            RepoOpAction::UndoLastCommit { target, head_oid } => {
                self.write(target.clone(), move || {
                    let outcome = history_ops::undo_last_commit(&target, &head_oid)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationUndidCommitChangesRemainStaged,
                        commit = short_oid(&outcome.undone_oid),
                        undone_subject = outcome.undone_subject
                    )))
                });
            }
            RepoOpAction::PrepareReset { target, oid } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.start_repo_op_preview(move || {
                    Ok(RepoOpPreview::Reset(Arc::new(history_ops::preview_reset(
                        &target, &oid,
                    )?)))
                });
            }
            RepoOpAction::ExecuteReset { preview_id, mode } => {
                let Some(RepoOpPreview::Reset(preview)) = self
                    .repo_ops
                    .preview
                    .as_ref()
                    .filter(|_| self.repo_ops.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(
                        OPERATION_RESET_PREVIEW_EXPIRED_SELECT_TARGET_COMMIT_AGAIN
                    ));
                    return;
                };
                if self.current_target().as_ref() != Some(preview.worktree()) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_RESET_TARGET_AGAIN));
                    return;
                }
                let target = preview.worktree().clone();
                self.cancel_repo_op_preview();
                self.write(target, move || {
                    let new_head = history_ops::execute_reset(&preview, mode)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationPerformedReset,
                        value = mode.short_name(),
                        commit = short_oid(&new_head)
                    )))
                });
            }
            RepoOpAction::PrepareRevert { target, oid } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.start_repo_op_preview(move || {
                    Ok(RepoOpPreview::Revert(Arc::new(
                        history_ops::preview_revert(&target, &oid)?,
                    )))
                });
            }
            RepoOpAction::ExecuteRevert {
                preview_id,
                options,
            } => {
                let Some(RepoOpPreview::Revert(preview)) = self
                    .repo_ops
                    .preview
                    .as_ref()
                    .filter(|_| self.repo_ops.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(OPERATION_REVERT_PREVIEW_EXPIRED_SELECT_COMMIT_AGAIN));
                    return;
                };
                if self.current_target().as_ref() != Some(preview.worktree()) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_REVERT_TARGET_AGAIN));
                    return;
                }
                let target = preview.worktree().clone();
                self.cancel_repo_op_preview();
                self.write(target, move || {
                    let message = match history_ops::execute_revert(&preview, &options)? {
                        RevertOutcome::Reverted { new_head_oid } => tr_format!(
                            OperationCreatedRevertCommit,
                            commit = short_oid(&new_head_oid),
                            commit_other = short_oid(&preview.commit().oid)
                        ),
                        RevertOutcome::Stopped { status, .. } => {
                            if !status.conflicts().is_empty() {
                                let names: Vec<_> = status
                                    .conflicts()
                                    .iter()
                                    .map(|p| p.display().to_string())
                                    .collect();
                                tr_format!(
                                    OperationRevertConflictsResolveThemContinueOrAbort,
                                    count = names.len(),
                                    files = names.join(tr!(LIST_SEPARATOR))
                                )
                            } else if status.is_empty_commit() {
                                tr_format!(
                                    OperationRevertingProducedNoChangesEmptyCommitYou,
                                    commit = short_oid(status.revert_head())
                                )
                            } else {
                                tr_format!(
                                    OperationRevertPaused,
                                    commit = short_oid(status.revert_head())
                                )
                            }
                        }
                    };
                    Ok(Effect::Changed(message))
                });
            }
            RepoOpAction::ExecuteRevertBatch {
                target,
                oids_newest_first,
            } => {
                if self.current_target().as_ref() != Some(&target) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_REVERT_TARGET_AGAIN));
                    return;
                }
                if self.writing(target.id) {
                    self.daily_error(tr!(COMMON_GIT_OPERATION_STILL_RUNNING_WORKTREE));
                    return;
                }
                self.cancel_repo_op_preview();
                let count = oids_newest_first.len();
                let target_clone = target.clone();
                self.write(target, move || {
                    let message =
                        match history_ops::execute_revert_batch(&target_clone, &oids_newest_first)?
                        {
                            RevertOutcome::Reverted { new_head_oid } => tr_format!(
                                OperationRevertedCommitsHeadNow,
                                count,
                                commit = short_oid(&new_head_oid)
                            ),
                            RevertOutcome::Stopped { status, .. } => {
                                if !status.conflicts().is_empty() {
                                    let names: Vec<_> = status
                                        .conflicts()
                                        .iter()
                                        .map(|p| p.display().to_string())
                                        .collect();
                                    tr_format!(
                                        OperationRevertStoppedConflictsResolveThemContinueOrAbort,
                                        commit = short_oid(status.revert_head()),
                                        count = names.len(),
                                        files = names.join(tr!(LIST_SEPARATOR))
                                    )
                                } else {
                                    tr_format!(
                                        OperationRevertSequencePausedCheckStatusContinueOrAbort,
                                        commit = short_oid(status.revert_head())
                                    )
                                }
                            }
                        };
                    Ok(Effect::Changed(message))
                });
            }
            RepoOpAction::MarkRevertResolved { status, path } => {
                if self.repo_ops.loading || !self.current_revert_status(&status) {
                    self.daily_error(tr!(OPERATION_REVERT_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                let label = path.display().to_string();
                self.write(target, move || {
                    history_ops::mark_revert_resolved(&status, &path)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        CommonMarkedResolved,
                        label
                    )))
                });
            }
            RepoOpAction::ContinueRevert { status } => {
                if self.repo_ops.loading || !self.current_revert_status(&status) {
                    self.daily_error(tr!(OPERATION_REVERT_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let message = match history_ops::continue_revert(&status)? {
                        RevertOutcome::Reverted { new_head_oid } => {
                            tr_format!(
                                OperationRevertCompletedAfterContinuingNewCommit,
                                commit = short_oid(&new_head_oid)
                            )
                        }
                        RevertOutcome::Stopped { status: next, .. } => {
                            tr_format!(
                                OperationRevertStillPaused,
                                commit = short_oid(next.revert_head())
                            )
                        }
                    };
                    Ok(Effect::Changed(message))
                });
            }
            RepoOpAction::AbortRevert { status } => {
                if self.repo_ops.loading || !self.current_revert_status(&status) {
                    self.daily_error(tr!(OPERATION_REVERT_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let RevertAbortOutcome::Aborted { head_oid } =
                        history_ops::abort_revert(&status)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationAbortedRevertRestored,
                        commit = short_oid(&head_oid)
                    )))
                });
            }
            RepoOpAction::PrepareMerge { target, source_ref } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.start_repo_op_preview(move || {
                    Ok(RepoOpPreview::Merge(Arc::new(merge_ops::preview(
                        &target,
                        &source_ref,
                    )?)))
                });
            }
            RepoOpAction::ExecuteMerge { preview_id, mode } => {
                let Some(RepoOpPreview::Merge(preview)) = self
                    .repo_ops
                    .preview
                    .as_ref()
                    .filter(|_| self.repo_ops.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(OPERATION_MERGE_PREVIEW_EXPIRED_SELECT_BRANCH_AGAIN));
                    return;
                };
                if self.current_target().as_ref() != Some(preview.worktree()) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_MERGE_TARGET_AGAIN));
                    return;
                }
                let target = preview.worktree().clone();
                self.cancel_repo_op_preview();
                self.write(target, move || {
                    let source = preview.source_display().to_owned();
                    match merge_ops::execute(&preview, mode)? {
                        MergeOutcome::AlreadyUpToDate => {
                            Ok(Effect::Changed(tr_format!(OperationAlreadyUpDate, source)))
                        }
                        MergeOutcome::FastForwarded { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationFastForwarded,
                                source,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        MergeOutcome::Merged { new_head_oid } => Ok(Effect::Changed(tr_format!(
                            OperationMergedCommit,
                            source,
                            commit = short_oid(&new_head_oid)
                        ))),
                        MergeOutcome::Uncommitted { status } => Ok(Effect::MergeReview {
                            status,
                            message: tr_format!(
                                OperationMergedWithoutCommittingReviewCompleteOrAbort,
                                source
                            ),
                        }),
                        MergeOutcome::Squashed => Ok(Effect::Changed(tr_format!(
                            OperationSquashedIntoIndexCommitChangesCommitPanel,
                            source
                        ))),
                        MergeOutcome::Stopped { status, .. } if mode == MergeMode::NoCommit => {
                            let message = tr_format!(
                                RepositoryMergeConflictsFilesLeft,
                                conflicts = status.conflicts().len()
                            );
                            Ok(Effect::MergeReview { status, message })
                        }
                        MergeOutcome::Stopped { status, .. } => {
                            let names: Vec<_> = status
                                .conflicts()
                                .iter()
                                .map(|p| p.display().to_string())
                                .collect();
                            Ok(Effect::Conflicted(tr_format!(
                                OperationConflictsMergingResolveThemFinishOrAbortMerge,
                                source,
                                count = names.len(),
                                files = names.join(tr!(LIST_SEPARATOR))
                            )))
                        }
                    }
                });
            }
            RepoOpAction::MarkMergeResolved { status, path } => {
                if self.repo_ops.loading || !self.current_merge_status(&status) {
                    self.daily_error(tr!(OPERATION_MERGE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                let label = path.display().to_string();
                self.write(target, move || {
                    merge_ops::mark_resolved(&status, &path)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        CommonMarkedResolved,
                        label
                    )))
                });
            }
            RepoOpAction::CommitMerge {
                status,
                snapshot,
                message,
            } => {
                if !self
                    .merge_review_snapshot(&status)
                    .is_some_and(|live| Arc::ptr_eq(&snapshot, live))
                {
                    self.daily_error(tr!(OPERATION_MERGE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let oid = staging::commit_reviewed_merge(&status, &snapshot, &message)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationCreatedMergeCommit,
                        commit = short_oid(&oid)
                    )))
                });
            }
            RepoOpAction::AbortMerge { status } => {
                if self.repo_ops.loading || !self.current_merge_status(&status) {
                    self.daily_error(tr!(OPERATION_MERGE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let MergeAbortOutcome::Aborted { head_oid } = merge_ops::abort_merge(&status)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationAbortedMergeRestored,
                        commit = short_oid(&head_oid)
                    )))
                });
            }
            RepoOpAction::CreateTag {
                target,
                oid,
                name,
                message,
            } => {
                self.write(target.clone(), move || {
                    let tag = history_ops::create_tag(&target, &oid, &name, message.as_deref())?;
                    Ok(Effect::Changed(tr_format!(
                        OperationCreatedTag,
                        commit = short_oid(&tag.oid),
                        name = tag.name
                    )))
                });
            }
            RepoOpAction::DeleteTag { target, name } => {
                self.write(target.clone(), move || {
                    history_ops::delete_tag(&target, &name)?;
                    Ok(Effect::Changed(tr_format!(OperationDeletedLocalTag, name)))
                });
            }
            RepoOpAction::PushTag {
                target,
                remote,
                name,
            } => {
                self.write(target.clone(), move || {
                    history_ops::push_tag(&target, &remote, &name)?;
                    Ok(Effect::TagPushed {
                        message: tr_format!(OperationPushedTag, name, remote),
                        remote,
                        name,
                    })
                });
            }
            RepoOpAction::CreateBranchAt {
                target,
                name,
                start_oid,
                checkout,
            } => {
                self.write(target.clone(), move || {
                    branch_ops::create_branch_at_commit(&target, &name, &start_oid, checkout)?;
                    let verb = if checkout {
                        tr!(COMMON_CREATED_SWITCHED)
                    } else {
                        tr!(COMMON_CREATED_BRANCH)
                    };
                    Ok(Effect::Changed(tr_format!(
                        OperationFrom,
                        verb,
                        name,
                        commit = short_oid(&start_oid)
                    )))
                });
            }
            RepoOpAction::RenameBranch {
                snapshot,
                reference,
                new_name,
            } => {
                if self
                    .daily
                    .branches
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current, &snapshot))
                {
                    self.daily_error(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                self.write(snapshot.worktree().clone(), move || {
                    branch_ops::rename_branch(&snapshot, &reference, &new_name)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationRenamedBranch,
                        new_name
                    )))
                });
            }
            RepoOpAction::DeleteBranch {
                snapshot,
                reference,
                force,
            } => {
                if self
                    .daily
                    .branches
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current, &snapshot))
                {
                    self.daily_error(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                let display = reference
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned();
                self.write(snapshot.worktree().clone(), move || {
                    branch_ops::delete_branch(&snapshot, &reference, force)?;
                    Ok(Effect::Changed(tr_format!(OperationDeletedBranch, display)))
                });
            }
            RepoOpAction::CheckoutRemoteBranch {
                snapshot,
                remote_ref,
                local_name,
            } => {
                if self
                    .daily
                    .branches
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current, &snapshot))
                {
                    self.daily_error(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                let local_display = local_name.trim().to_owned();
                let remote_display = remote_ref
                    .to_string_lossy()
                    .trim_start_matches("refs/remotes/")
                    .to_owned();
                self.write(snapshot.worktree().clone(), move || {
                    branch_ops::checkout_remote_branch(&snapshot, &remote_ref, &local_display)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationCheckedOutTrackingBranch,
                        remote_display,
                        local_display
                    )))
                });
            }
            RepoOpAction::DeleteRemoteBranch {
                target,
                remote,
                branch,
            } => {
                let display = format!("{remote}/{branch}");
                self.write(target.clone(), move || {
                    branch_ops::delete_remote_branch(&target, &remote, &branch)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationDeletedRemoteBranch,
                        display
                    )))
                });
            }
            RepoOpAction::CheckoutAndRebase {
                target,
                branch_ref,
                onto_ref,
                autostash,
            } => {
                let branch_display = branch_ref
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned();
                let onto_display = onto_ref
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .trim_start_matches("refs/remotes/")
                    .to_owned();
                self.write(
                    target.clone(),
                    move || match rebase_ops::checkout_and_rebase(
                        &target,
                        &branch_ref,
                        &onto_ref,
                        autostash,
                    )? {
                        RebaseOutcome::Completed { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationCheckedOutCompletedRebaseOntoHeadNow,
                                branch_display,
                                onto_display,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        RebaseOutcome::Stopped { status, .. } => {
                            Ok(Effect::Conflicted(rebase_stopped_message(&status)))
                        }
                        RebaseOutcome::AutostashConflict { new_head_oid, .. } => Ok(
                            Effect::Conflicted(autostash_conflict_message(&new_head_oid)),
                        ),
                    },
                );
            }
            RepoOpAction::OpenConflict { target, path } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.conflict_request = request;
                self.repo_ops.conflict_loading = true;
                self.repo_ops.conflict = None;
                self.repo_ops.error = None;
                self.runtime.detail.read_guarded(
                    LOCAL_LIMIT,
                    move |err| event(RepoOpEvent::Conflict(request, Err(err))),
                    move || {
                        event(RepoOpEvent::Conflict(
                            request,
                            conflict_ops::read_conflict(&target, &path).map(Box::new),
                        ))
                    },
                );
            }
            RepoOpAction::CloseConflict => {
                self.repo_ops.conflict_request = self.next_id();
                self.repo_ops.conflict_loading = false;
                self.repo_ops.conflict = None;
            }
            RepoOpAction::ResolveConflict { conflict, strategy } => {
                if self.current_target().as_ref() != Some(conflict.worktree()) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REOPEN_CONFLICTED_FILE));
                    return;
                }
                let target = conflict.worktree().clone();
                let label = conflict.path.display().to_string();
                self.repo_ops.conflict_request = self.next_id();
                self.repo_ops.conflict = None;
                self.repo_ops.conflict_loading = false;
                self.write(target, move || {
                    conflict_ops::resolve_conflict(&conflict, &strategy)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        OperationResolvedStaged,
                        label
                    )))
                });
            }
            RepoOpAction::RollbackFile {
                target,
                head,
                side,
                file,
            } => {
                let label = file.path.display().to_string();
                self.write(target.clone(), move || {
                    conflict_ops::rollback_file(&target, &head, side, &file)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        OperationRolledBackChanges,
                        label
                    )))
                });
            }
            RepoOpAction::RollbackFiles {
                target,
                head,
                files,
            } => {
                self.write(target.clone(), move || {
                    let count = conflict_ops::rollback_files(&target, &head, &files)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        OperationFilesRolledBack,
                        count
                    )))
                });
            }
            RepoOpAction::LoadHeadMessage { target } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.head_msg_request = request;
                let failed_target = target.clone();
                self.runtime.detail.read_guarded(
                    LOCAL_LIMIT,
                    move |err| event(RepoOpEvent::HeadMessage(request, failed_target, Err(err))),
                    move || {
                        let result = conflict_ops::read_head_message(&target);
                        event(RepoOpEvent::HeadMessage(request, target, result))
                    },
                );
            }
            RepoOpAction::AmendCommit {
                target,
                snapshot,
                head_oid,
                scope,
                message,
                options,
            } => {
                self.write(target.clone(), move || {
                    let oid = staging::amend_with_scope(
                        &target, &snapshot, &head_oid, scope, &message, options,
                    )?;
                    Ok(Effect::Committed { message, oid })
                });
            }
            RepoOpAction::PrepareRebase { target, onto_ref } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.start_repo_op_preview(move || {
                    Ok(RepoOpPreview::Rebase(Arc::new(rebase_ops::preview_rebase(
                        &target, &onto_ref,
                    )?)))
                });
            }
            RepoOpAction::ExecuteRebase {
                preview_id,
                autostash,
            } => {
                let Some(RepoOpPreview::Rebase(preview)) = self
                    .repo_ops
                    .preview
                    .as_ref()
                    .filter(|_| self.repo_ops.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(
                        OPERATION_REBASE_PREVIEW_EXPIRED_SELECT_TARGET_BRANCH_AGAIN
                    ));
                    return;
                };
                if self.current_target().as_ref() != Some(preview.worktree()) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_REBASE_TARGET_AGAIN));
                    return;
                }
                let target = preview.worktree().clone();
                self.cancel_repo_op_preview();
                self.write(target, move || {
                    let onto = preview.onto_display().to_owned();
                    match rebase_ops::execute_rebase(&preview, autostash)? {
                        RebaseOutcome::Completed { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationRebaseOntoCompleteHeadNow,
                                onto,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        RebaseOutcome::Stopped { status, .. } => {
                            Ok(Effect::Conflicted(rebase_stopped_message(&status)))
                        }
                        RebaseOutcome::AutostashConflict { new_head_oid, .. } => Ok(
                            Effect::Conflicted(autostash_conflict_message(&new_head_oid)),
                        ),
                    }
                });
            }
            RepoOpAction::PrepareInteractiveRebase { target, from_oid } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.start_repo_op_preview(move || {
                    Ok(RepoOpPreview::InteractiveRebase(Arc::new(
                        rebase_ops::preview_interactive(&target, &from_oid)?,
                    )))
                });
            }
            RepoOpAction::ExecuteInteractiveRebase {
                preview_id,
                items,
                autostash,
            } => {
                let Some(RepoOpPreview::InteractiveRebase(preview)) = self
                    .repo_ops
                    .preview
                    .as_ref()
                    .filter(|_| self.repo_ops.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(OPERATION_INTERACTIVE_REBASE_PREVIEW_EXPIRED));
                    return;
                };
                if self.current_target().as_ref() != Some(preview.worktree()) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_REBASE_TARGET_AGAIN));
                    return;
                }
                let target = preview.worktree().clone();
                self.cancel_repo_op_preview();
                self.write(target, move || {
                    match rebase_ops::execute_interactive(&preview, &items, autostash)? {
                        RebaseOutcome::Completed { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationInteractiveRebaseCompleteHeadNow,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        RebaseOutcome::Stopped { status, .. } => {
                            Ok(Effect::Conflicted(rebase_stopped_message(&status)))
                        }
                        RebaseOutcome::AutostashConflict { new_head_oid, .. } => Ok(
                            Effect::Conflicted(autostash_conflict_message(&new_head_oid)),
                        ),
                    }
                });
            }
            RepoOpAction::MarkRebaseResolved { status, path } => {
                if self.repo_ops.loading || !self.current_rebase_status(&status) {
                    self.daily_error(tr!(OPERATION_REBASE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                let label = path.display().to_string();
                self.write(target, move || {
                    rebase_ops::mark_resolved(&status, &path)?;
                    Ok(Effect::IndexChanged(tr_format!(
                        CommonMarkedResolved,
                        label
                    )))
                });
            }
            RepoOpAction::ContinueRebase { status } => {
                if self.repo_ops.loading || !self.current_rebase_status(&status) {
                    self.daily_error(tr!(OPERATION_REBASE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    match rebase_ops::continue_rebase(&status)? {
                        RebaseOutcome::Completed { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationRebaseCompleteHeadNow,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        RebaseOutcome::Stopped { status: next, .. } => {
                            Ok(Effect::Conflicted(rebase_stopped_message(&next)))
                        }
                        RebaseOutcome::AutostashConflict { new_head_oid, .. } => Ok(
                            Effect::Conflicted(autostash_conflict_message(&new_head_oid)),
                        ),
                    }
                });
            }
            RepoOpAction::SkipRebase { status } => {
                if self.repo_ops.loading || !self.current_rebase_status(&status) {
                    self.daily_error(tr!(OPERATION_REBASE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || match rebase_ops::skip_rebase(&status)? {
                    RebaseOutcome::Completed { new_head_oid } => Ok(Effect::Changed(tr_format!(
                        OperationSkippedCommitCompletedRebaseHeadNow,
                        commit = short_oid(&new_head_oid)
                    ))),
                    RebaseOutcome::Stopped { status: next, .. } => {
                        Ok(Effect::Conflicted(rebase_stopped_message(&next)))
                    }
                    RebaseOutcome::AutostashConflict { new_head_oid, .. } => Ok(
                        Effect::Conflicted(autostash_conflict_message(&new_head_oid)),
                    ),
                });
            }
            RepoOpAction::AbortRebase { status } => {
                if self.repo_ops.loading || !self.current_rebase_status(&status) {
                    self.daily_error(tr!(OPERATION_REBASE_STATE_CHANGED_REFRESH_TRY_AGAIN));
                    return;
                }
                let target = status.worktree().clone();
                self.write(target, move || {
                    let RebaseAbortOutcome::Aborted { head_oid } =
                        rebase_ops::abort_rebase(&status)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationAbortedRebaseRestored,
                        commit = short_oid(&head_oid)
                    )))
                });
            }
            RepoOpAction::CloneRepository {
                url,
                destination,
                branch,
                group,
                proxy_override,
                save_proxy_override,
                note,
            } => {
                let serial = self.next_id();
                self.repo_ops.admin_request = serial;
                self.repo_ops.admin_busy = true;
                self.repo_ops.error = None;
                self.runtime.write.run(move || {
                    let effective_policy = match proxy_override.as_ref() {
                        Some(rule) => {
                            match crate::proxy::EffectiveProxyPolicy::from_repo_rule(rule) {
                                Ok(policy) => Some(policy),
                                Err(err) => {
                                    return event(RepoOpEvent::AdminCreated {
                                        serial,
                                        group,
                                        register: true,
                                        owner_id: None,
                                        switch_after: false,
                                        cloned_proxy_rule: None,
                                        note: String::new(),
                                        result: Err(err),
                                    });
                                }
                            }
                        }
                        None => None,
                    };
                    let result = repo_admin::clone_repository_with_proxy(
                        &url,
                        &destination,
                        branch.as_deref(),
                        effective_policy.as_ref(),
                    )
                    .map(|root| {
                        let msg = tr_format!(OperationClonedRepositoryInto, root = root.display());
                        (root, msg)
                    });
                    let cloned_proxy_rule = if save_proxy_override {
                        proxy_override
                    } else {
                        None
                    };
                    event(RepoOpEvent::AdminCreated {
                        serial,
                        group,
                        register: true,
                        owner_id: None,
                        switch_after: false,
                        cloned_proxy_rule,
                        note,
                        result,
                    })
                });
            }
            RepoOpAction::InitRepository {
                directory,
                initial_branch,
                group,
            } => {
                let serial = self.next_id();
                self.repo_ops.admin_request = serial;
                self.repo_ops.admin_busy = true;
                self.repo_ops.error = None;
                self.runtime.write.run(move || {
                    let result = repo_admin::init_repository(&directory, initial_branch.as_deref())
                        .map(|root| {
                            let msg =
                                tr_format!(OperationInitializedRepository, root = root.display());
                            (root, msg)
                        });
                    event(RepoOpEvent::AdminCreated {
                        serial,
                        group,
                        register: true,
                        owner_id: None,
                        switch_after: false,
                        cloned_proxy_rule: None,
                        note: String::new(),
                        result,
                    })
                });
            }
            RepoOpAction::LoadRemotes { target } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.remotes_request = request;
                self.repo_ops.remotes_loading = true;
                self.repo_ops.remotes_error = None;
                let live = self.repo_ops.remotes_read.start();
                let failed_target = target.clone();
                self.runtime.detail.replace_read(
                    ReadKey::RemoteCatalog,
                    live,
                    move |err| event(RepoOpEvent::Remotes(request, failed_target, Err(err))),
                    move || {
                        let result = repo_admin::list_remotes(&target);
                        event(RepoOpEvent::Remotes(request, target, result))
                    },
                );
            }
            RepoOpAction::AddRemote { target, name, url } => {
                let label = name.clone();
                self.write(target.clone(), move || {
                    repo_admin::add_remote(&target, &name, &url)?;
                    Ok(Effect::Changed(tr_format!(OperationAddedRemote, label)))
                });
            }
            RepoOpAction::EditRemote {
                target,
                expected,
                fetch,
                push,
            } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                self.write(target.clone(), move || {
                    repo_admin::edit_remote(&target, &expected, fetch.as_deref(), &push)?;
                    let label = &expected.name;
                    Ok(Effect::Changed(tr_format!(
                        OperationUpdatedUrlRemote,
                        label
                    )))
                });
            }
            RepoOpAction::SetRemoteUrl {
                target,
                name,
                fetch_url,
                push_url,
            } => {
                let label = name.clone();
                self.write(target.clone(), move || {
                    repo_admin::set_remote_url(&target, &name, &fetch_url, push_url.as_deref())?;
                    Ok(Effect::Changed(tr_format!(
                        OperationUpdatedUrlRemote,
                        label
                    )))
                });
            }
            RepoOpAction::RemoveRemote { target, name } => {
                let label = name.clone();
                self.write(target.clone(), move || {
                    repo_admin::remove_remote(&target, &name)?;
                    Ok(Effect::Changed(tr_format!(OperationRemovedRemote, label)))
                });
            }
            RepoOpAction::LoadWorktrees { target } => {
                if self.owner_target().as_ref() == Some(&target)
                    || self.current_target().as_ref() == Some(&target)
                {
                    self.load_worktrees(self.panel == Panel::Worktrees);
                }
            }
            RepoOpAction::PrepareWorktreeSync {
                target,
                base_ref,
                base_oid,
                main_base_ref,
                main_base_oid,
            } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.start_repo_op_preview(move || {
                    Ok(RepoOpPreview::WorktreeSync(Arc::new(
                        repo_admin::preview_worktree_sync(
                            &target,
                            base_ref.as_deref(),
                            base_oid.as_deref(),
                            main_base_ref.as_deref(),
                            main_base_oid.as_deref(),
                        )?,
                    )))
                });
            }
            RepoOpAction::ExecuteWorktreeSync {
                preview_id,
                strategy,
                autostash,
            } => {
                let Some(RepoOpPreview::WorktreeSync(preview)) = self
                    .repo_ops
                    .preview
                    .as_ref()
                    .filter(|_| self.repo_ops.preview_id == preview_id)
                    .cloned()
                else {
                    self.daily_error(tr!(
                        OPERATION_WORKTREE_SYNC_PREVIEW_EXPIRED_REOPEN_SYNC_DIALOG
                    ));
                    return;
                };
                if self.current_target().as_ref() != Some(&preview.worktree) {
                    self.daily_error(tr!(OPERATION_WORKTREE_CHANGED_REVIEW_SYNC_TARGET_AGAIN));
                    return;
                }
                let target = preview.worktree.clone();
                self.cancel_repo_op_preview();
                self.write(target, move || {
                    let base = preview.base.display.clone();
                    let branch = preview.target_branch_display.clone();
                    match repo_admin::execute_worktree_sync(&preview, strategy, autostash)? {
                        WorktreeSyncOutcome::AlreadyUpToDate => {
                            Ok(Effect::Changed(tr_format!(OperationUpDate, branch, base)))
                        }
                        WorktreeSyncOutcome::FastForwarded { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationFastForwardedBaseCommit,
                                base,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        WorktreeSyncOutcome::Rebased { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationRebaseOntoComplete,
                                branch,
                                base,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        WorktreeSyncOutcome::Merged { new_head_oid } => {
                            Ok(Effect::Changed(tr_format!(
                                OperationMergedInto,
                                base,
                                branch,
                                commit = short_oid(&new_head_oid)
                            )))
                        }
                        WorktreeSyncOutcome::MergeConflict { status, .. } => {
                            let names: Vec<_> = status
                                .conflicts()
                                .iter()
                                .map(|p| p.display().to_string())
                                .collect();
                            Ok(Effect::Conflicted(tr_format!(
                                OperationConflictsMergingResolveThemCommitPanelOrAbort,
                                base,
                                count = names.len(),
                                files = names.join(tr!(LIST_SEPARATOR))
                            )))
                        }
                        WorktreeSyncOutcome::RebaseConflict { status, .. } => {
                            Ok(Effect::Conflicted(rebase_stopped_message(&status)))
                        }
                        WorktreeSyncOutcome::AutostashConflict { new_head_oid, .. } => Ok(
                            Effect::Conflicted(autostash_conflict_message(&new_head_oid)),
                        ),
                    }
                });
            }
            RepoOpAction::AddLinkedWorktree {
                target,
                path,
                new_branch,
                commit_or_branch,
                register,
                switch_after,
            } => {
                let serial = self.next_id();
                self.repo_ops.admin_request = serial;
                self.repo_ops.admin_busy = true;
                let owner_id = target.id;
                self.runtime.write.run(move || {
                    let result = repo_admin::add_worktree(
                        &target,
                        &path,
                        new_branch.as_deref(),
                        &commit_or_branch,
                    )
                    .map(|root| {
                        let msg = tr_format!(OperationCreatedLinkedWorktree, root = root.display());
                        (root, msg)
                    });
                    event(RepoOpEvent::AdminCreated {
                        serial,
                        group: None,
                        register,
                        owner_id: Some(owner_id),
                        switch_after,
                        cloned_proxy_rule: None,
                        note: String::new(),
                        result,
                    })
                });
            }
            RepoOpAction::LockLinkedWorktree {
                target,
                path,
                reason,
            } => {
                self.write(target.clone(), move || {
                    repo_admin::lock_worktree(&target, &path, reason.as_deref())?;
                    Ok(Effect::Changed(tr_format!(
                        OperationLockedWorktree,
                        path = path.display()
                    )))
                });
            }
            RepoOpAction::UnlockLinkedWorktree { target, path } => {
                self.write(target.clone(), move || {
                    repo_admin::unlock_worktree(&target, &path)?;
                    Ok(Effect::Changed(tr_format!(
                        OperationUnlockedWorktree,
                        path = path.display()
                    )))
                });
            }
            RepoOpAction::RemoveLinkedWorktree {
                target,
                path,
                force,
                delete_branch,
            } => {
                self.write(target.clone(), move || {
                    let branch_ref = delete_branch
                        .as_ref()
                        .map(|(name, force_branch)| (name.as_str(), *force_branch));
                    let outcome =
                        repo_admin::remove_worktree_with_branch(&target, &path, force, branch_ref)?;
                    let dir_label = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    let msg = if outcome.branch_deleted {
                        let branch_name = delete_branch
                            .as_ref()
                            .map(|(n, _)| n.as_str())
                            .unwrap_or("");
                        tr_format!(
                            OperationRemovedLinkedWorktreeDeletedBranch,
                            dir_label,
                            branch_name
                        )
                    } else if let Some(warn) = outcome.branch_warning {
                        tr_format!(OperationRemovedLinkedWorktree, dir_label, warn)
                    } else {
                        tr_format!(OperationRemovedLinkedWorktreePath, path = path.display())
                    };
                    Ok(Effect::Changed(msg))
                });
            }
            RepoOpAction::PruneLinkedWorktrees { target } => {
                self.write(target.clone(), move || {
                    repo_admin::prune_worktrees(&target)?;
                    Ok(Effect::Changed(
                        tr!(OPERATION_PRUNED_STALE_WORKTREE_RECORDS).into(),
                    ))
                });
            }
            RepoOpAction::LoadFileInspect {
                target,
                revision,
                path,
            } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.inspect_request = request;
                self.repo_ops.inspect_read.cancel();
                if crate::git::is_oid(revision.as_bytes())
                    && let Some(cached) = self
                        .repo_ops
                        .inspections
                        .get(&(revision.clone(), path.clone()))
                    && cached.target == target
                {
                    self.repo_ops.file_inspect = Some(cached.clone());
                    self.repo_ops.file_inspect_loading = false;
                    return;
                }
                self.repo_ops.file_inspect_loading = true;
                let current = self.repo_ops.inspect_read.start();
                self.repo_ops.file_inspect = Some(Arc::new(FileInspectData {
                    target: target.clone(),
                    revision: revision.clone(),
                    path: path.clone(),
                    history: Arc::default(),
                    blame: Arc::default(),
                    history_pending: true,
                    blame_pending: true,
                    history_error: None,
                    blame_error: None,
                }));
                // Each pane can settle independently, even if blame is stuck.
                let (root, rev, file) = (target.root.clone(), revision.clone(), path.clone());
                self.runtime.detail.replace_read(
                    ReadKey::FileHistory,
                    current.clone(),
                    move |err| event(RepoOpEvent::FileHistory(request, Err(err))),
                    move || {
                        event(RepoOpEvent::FileHistory(
                            request,
                            history::file_revisions_at(&root, &rev, &file),
                        ))
                    },
                );
                self.runtime.detail.replace_read(
                    ReadKey::FileBlame,
                    current,
                    move |err| event(RepoOpEvent::FileBlame(request, Err(err))),
                    move || {
                        event(RepoOpEvent::FileBlame(
                            request,
                            history::file_blame(&target.root, &revision, &path),
                        ))
                    },
                );
            }
            RepoOpAction::LoadCompareRevisions {
                target,
                from_oid,
                to_oid,
            } => {
                self.load_comparison(target, from_oid, Some(to_oid));
            }
            RepoOpAction::LoadCompareDiff {
                target,
                from_oid,
                to_oid,
                file,
            } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.compare_diff_request = request;
                self.repo_ops.compare_diff_loading = true;
                let options = history::DiffQueryOptions {
                    full_context: false,
                    ignore_whitespace: self.diff_ignore_whitespace,
                };
                let key = PatchKey {
                    target: target.clone(),
                    revisions: vec![from_oid.clone(), to_oid.clone()],
                    parent: None,
                    file: file.clone(),
                    options,
                };
                let current = self.repo_ops.compare_read.start();
                self.repo_ops.compare_patch = None;
                let Some(compare) = self.repo_ops.compare.as_mut().filter(|c| {
                    c.target == target
                        && !c.to_working_tree
                        && c.from_oid == from_oid
                        && c.to_oid == to_oid
                }) else {
                    self.repo_ops.compare_diff_loading = false;
                    return;
                };
                compare.selected_file = Some(file.clone());
                compare.diff_failed = false;
                compare.diff = None;
                #[cfg(feature = "desktop")]
                if crate::image_diff::supports_change(&file) {
                    compare.selected_file = Some(file);
                    compare.diff = None;
                    self.repo_ops.compare_diff_loading = false;
                    return;
                }
                if crate::git::is_oid(from_oid.as_bytes()) && crate::git::is_oid(to_oid.as_bytes())
                {
                    if let Some(diff) = self.browse.patches.get(&key) {
                        compare.selected_file = Some(file);
                        compare.diff = Some(diff);
                        self.repo_ops.compare_diff_loading = false;
                        return;
                    }
                    self.repo_ops.compare_patch = Some(key);
                }
                let failed_file = file.clone();
                self.runtime.detail.replace_read(
                    ReadKey::ComparePatch,
                    current,
                    move |err| event(RepoOpEvent::CompareDiff(request, failed_file, Err(err))),
                    move || {
                        let result = history::compare_file_diff_with_options(
                            &target.root,
                            &from_oid,
                            &to_oid,
                            &file,
                            options,
                        );
                        event(RepoOpEvent::CompareDiff(request, file, result))
                    },
                );
            }
            RepoOpAction::LoadCompareWorkingTree { target, from_oid } => {
                self.load_comparison(target, from_oid, None);
            }
            RepoOpAction::LoadCompareWorkingTreeDiff {
                target,
                from_oid,
                file,
            } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.compare_diff_request = request;
                self.repo_ops.compare_diff_loading = true;
                let options = history::DiffQueryOptions {
                    full_context: false,
                    ignore_whitespace: self.diff_ignore_whitespace,
                };
                self.repo_ops.compare_patch = None;
                let current = self.repo_ops.compare_read.start();
                if !self.repo_ops.compare.as_ref().is_some_and(|c| {
                    c.target == target && c.to_working_tree && c.from_oid == from_oid
                }) {
                    self.repo_ops.compare_diff_loading = false;
                    return;
                }
                if let Some(compare) = self.repo_ops.compare.as_mut() {
                    compare.selected_file = Some(file.clone());
                    compare.diff_failed = false;
                    compare.diff = None;
                }
                #[cfg(feature = "desktop")]
                if crate::image_diff::supports_change(&file)
                    && let Some(compare) = self.repo_ops.compare.as_mut()
                {
                    compare.selected_file = Some(file);
                    compare.diff = None;
                    self.repo_ops.compare_diff_loading = false;
                    return;
                }
                let failed_file = file.clone();
                self.runtime.detail.replace_read(
                    ReadKey::ComparePatch,
                    current,
                    move |err| event(RepoOpEvent::CompareDiff(request, failed_file, Err(err))),
                    move || {
                        let result = history::compare_working_tree_file_diff_with_options(
                            &target.root,
                            &from_oid,
                            &file,
                            options,
                        );
                        event(RepoOpEvent::CompareDiff(request, file, result))
                    },
                );
            }
            RepoOpAction::LoadTags { target } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.tags_request = request;
                self.repo_ops.tags_loading = true;
                let failed_target = target.clone();
                self.runtime.detail.read_guarded(
                    LOCAL_LIMIT,
                    move |err| event(RepoOpEvent::Tags(request, failed_target, Err(err))),
                    move || {
                        let result = history_ops::list_tags(&target);
                        event(RepoOpEvent::Tags(request, target, result))
                    },
                );
            }
            RepoOpAction::LoadRemoteBranches { target } => {
                if self.current_target().as_ref() != Some(&target) {
                    return;
                }
                let request = self.next_id();
                self.repo_ops.remote_branches_request = request;
                self.repo_ops.remote_branches_loading = true;
                let failed_target = target.clone();
                self.runtime.detail.read_guarded(
                    LOCAL_LIMIT,
                    move |err| {
                        event(RepoOpEvent::RemoteBranches(
                            request,
                            failed_target,
                            Err(err),
                        ))
                    },
                    move || {
                        let result = branch_ops::list_remote_branches(&target);
                        event(RepoOpEvent::RemoteBranches(request, target, result))
                    },
                );
            }
            RepoOpAction::SetBranchUpstream {
                snapshot,
                reference,
                upstream,
            } => {
                if self
                    .daily
                    .branches
                    .as_ref()
                    .is_none_or(|current| !Arc::ptr_eq(current, &snapshot))
                {
                    self.daily_error(tr!(COMMON_BRANCH_LIST_CHANGED_SELECT_BRANCH_AGAIN));
                    return;
                }
                let branch_name = reference
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned();
                self.write(snapshot.worktree().clone(), move || {
                    branch_ops::set_branch_upstream(&snapshot, &reference, upstream.as_deref())?;
                    let msg = match upstream.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(up) => tr_format!(OperationSetUpstream, branch_name, up),
                        None => tr_format!(OperationUnsetUpstream, branch_name),
                    };
                    Ok(Effect::Changed(msg))
                });
            }
            RepoOpAction::ApplyPatch(review) => {
                let target = review.target().clone();
                if self.current_target().as_ref() != Some(&target)
                    && !self.repo(target.id).is_some_and(|r| r.target == target)
                {
                    self.daily_error(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
                    return;
                }
                let result = self.enqueue_write(
                    target,
                    super::WriteKind::Other,
                    tr!(PATCH_APPLYING).into(),
                    move |_| {
                        let message = review.apply()?;
                        Ok(if review.is_mail() {
                            Effect::Changed(message)
                        } else {
                            Effect::IndexChanged(message)
                        })
                    },
                );
                if let Err(e) = result {
                    self.daily_error(e)
                }
            }
            RepoOpAction::ApplySelectedFileChanges {
                target,
                oids,
                files,
                reverse,
                explicit_parent,
            } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.write(target.clone(), move || {
                    let outcome = history_ops::apply_commit_file_changes(
                        &target,
                        &oids,
                        &files,
                        reverse,
                        explicit_parent.as_deref(),
                    )?;
                    Ok(Effect::IndexChanged(outcome.message))
                });
            }
            RepoOpAction::RestoreFile(review) => {
                let file = review.file();
                if !self.check_prepare_target(&file.target) {
                    return;
                }
                let label = tr_format!(SnapshotRestoreProgress, file = file.path.display());
                self.write_with_progress(
                    file.target.clone(),
                    super::WriteKind::Other,
                    label,
                    move |_| {
                        review.restore()?;
                        let file = review.file();
                        Ok(Effect::FileRestored {
                            path: file.path.clone(),
                            message: tr_format!(
                                HistoryRestoredWorkingTree,
                                short = short_oid(&file.commit),
                                value = file.path.display()
                            ),
                        })
                    },
                );
            }
            RepoOpAction::GetFilesFromRevision { target, oid, files } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.write(target.clone(), move || {
                    let msg = history_ops::checkout_files_from_revision(&target, &oid, &files)?;
                    Ok(Effect::IndexChanged(msg))
                });
            }
            RepoOpAction::ExtractSelectedChanges {
                target,
                commit_oid,
                files,
                new_message,
            } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.write(target.clone(), move || {
                    let outcome = history_ops::extract_selected_changes(
                        &target,
                        &commit_oid,
                        &files,
                        &new_message,
                    )?;
                    let short = outcome
                        .extracted_commit_oid
                        .get(..8)
                        .unwrap_or(&outcome.extracted_commit_oid);
                    Ok(Effect::Changed(tr_format!(
                        OperationExtractedSelectedChangesIntoCommit,
                        short
                    )))
                });
            }
            RepoOpAction::DropSelectedChanges {
                target,
                commit_oid,
                files,
            } => {
                if !self.check_prepare_target(&target) {
                    return;
                }
                self.write(target.clone(), move || {
                    match history_ops::drop_selected_changes(&target, &commit_oid, &files)? {
                        DropChangesOutcome::Dropped { new_head_oid } => {
                            let short = new_head_oid.get(..8).unwrap_or(&new_head_oid);
                            Ok(Effect::Changed(tr_format!(OperationDiscardedSelectedChangesCommitHeadNow, short)))
                        }
                        DropChangesOutcome::RebaseStopped { status, details } => {
                            let count = status.conflicts().len();
                            let msg = if count > 0 {
                                tr_format!(OperationConflictsWhileReplayingLaterCommitsResolveThem, count)
                            } else if !details.is_empty() {
                                tr_format!(OperationReplayPausedAfterDiscardingChanges, details)
                            } else {
                                tr!(OPERATION_REPLAY_PAUSED_AFTER_DISCARDING_CHANGES_RESOLVE_CONFLICTS).to_owned()
                            };
                            Ok(Effect::Changed(msg))
                        }
                    }
                });
            }
        }
    }

    fn check_prepare_target(&mut self, target: &WorktreeTarget) -> bool {
        if self.current_target().as_ref() != Some(target) {
            self.daily_error(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
            return false;
        }
        if self.writing(target.id) {
            self.daily_error(tr!(COMMON_GIT_OPERATION_STILL_RUNNING_WORKTREE));
            return false;
        }
        true
    }

    fn start_repo_op_preview(
        &mut self,
        op: impl FnOnce() -> Result<RepoOpPreview, String> + Send + 'static,
    ) {
        self.cancel_repo_op_preview();
        self.repo_ops.preparing = true;
        self.repo_ops.error = None;
        let request = self.repo_ops.preview_request;
        self.runtime
            .detail
            .run(move || event(RepoOpEvent::Preview(request, op())));
    }

    pub(super) fn apply_repo_op(&mut self, event: RepoOpEvent) {
        match event {
            RepoOpEvent::States(serial, results) if serial == self.repo_ops.state_request => {
                let RepoOpStates {
                    merge,
                    revert,
                    rebase,
                } = *results;
                self.repo_ops.loading = false;
                self.repo_ops.state_failed = merge.is_err() || revert.is_err() || rebase.is_err();
                self.browse.indicators.current.other_blocked =
                    !matches!((&merge, &revert, &rebase), (Ok(None), Ok(None), Ok(None)));
                match merge {
                    Ok(Some(status)) => {
                        if self.repo_ops.merge_status.as_deref() != Some(&status) {
                            self.repo_ops.merge_status = Some(Arc::new(status));
                        }
                    }
                    Ok(None) => self.repo_ops.merge_status = None,
                    Err(err) => {
                        self.repo_ops.merge_status = None;
                        self.repo_ops.error = Some(err);
                    }
                }
                match revert {
                    Ok(Some(status)) => {
                        if self.repo_ops.revert_status.as_deref() != Some(&status) {
                            self.repo_ops.revert_status = Some(Arc::new(status));
                        }
                    }
                    Ok(None) => self.repo_ops.revert_status = None,
                    Err(err) => {
                        self.repo_ops.revert_status = None;
                        self.repo_ops.error = Some(err);
                    }
                }
                match rebase {
                    Ok(Some(status)) => {
                        if self.repo_ops.rebase_status.as_deref() != Some(&status) {
                            self.repo_ops.rebase_status = Some(Arc::new(status));
                        }
                    }
                    Ok(None) => self.repo_ops.rebase_status = None,
                    Err(err) => {
                        self.repo_ops.rebase_status = None;
                        self.repo_ops.error = Some(err);
                    }
                }
            }
            RepoOpEvent::Preview(serial, result) if serial == self.repo_ops.preview_request => {
                self.repo_ops.preparing = false;
                match result {
                    Ok(preview) => {
                        self.repo_ops.preview = Some(preview);
                        self.repo_ops.preview_id = serial;
                        self.repo_ops.error = None;
                    }
                    Err(err) => {
                        self.repo_ops.preview = None;
                        self.repo_ops.preview_id = 0;
                        self.repo_ops.error = Some(err.clone());
                        self.daily_error(err);
                    }
                }
            }
            RepoOpEvent::Conflict(serial, result) if serial == self.repo_ops.conflict_request => {
                self.repo_ops.conflict_loading = false;
                match result {
                    Ok(conflict) => {
                        self.repo_ops.conflict = Some(Arc::from(conflict));
                        self.repo_ops.error = None;
                    }
                    Err(err) => {
                        self.repo_ops.conflict = None;
                        self.repo_ops.error = Some(err.clone());
                        self.daily_error(err);
                    }
                }
            }
            RepoOpEvent::HeadMessage(serial, target, result)
                if serial == self.repo_ops.head_msg_request =>
            {
                if let Ok(message) = result
                    && self.current_target().as_ref() == Some(&target)
                {
                    self.repo_ops.head_message = Some((target, message));
                }
            }
            RepoOpEvent::Remotes(serial, target, result)
                if serial == self.repo_ops.remotes_request && self.repo_ops.remotes_loading =>
            {
                self.repo_ops.remotes_loading = false;
                if self.current_target().as_ref() == Some(&target) {
                    match result {
                        Ok(list) => self.repo_ops.remotes = Some((target, list)),
                        Err(err) => {
                            self.repo_ops.remotes_error = Some(err.clone());
                            self.daily_error(err);
                        }
                    }
                }
            }
            RepoOpEvent::Tags(serial, target, result) if serial == self.repo_ops.tags_request => {
                self.repo_ops.tags_loading = false;
                if self.current_target().as_ref() == Some(&target) {
                    match result {
                        Ok(list) => self.repo_ops.tags = Some((target, list)),
                        Err(err) => self.daily_error(err),
                    }
                }
            }
            RepoOpEvent::RemoteBranches(serial, target, result)
                if serial == self.repo_ops.remote_branches_request =>
            {
                self.repo_ops.remote_branches_loading = false;
                if self.current_target().as_ref() == Some(&target) {
                    match result {
                        Ok(list) => self.repo_ops.remote_branches = Some((target, list)),
                        Err(err) => self.daily_error(err),
                    }
                }
            }
            RepoOpEvent::Worktrees(serial, target, result)
                if serial == self.repo_ops.worktrees_request =>
            {
                self.repo_ops.worktrees_loading = false;
                let include_metrics = std::mem::take(&mut self.repo_ops.worktrees_include_metrics)
                    || self.panel == Panel::Worktrees;
                if self.latest_worktrees_request.load(Ordering::Relaxed) == serial
                    && self.selected == Some(target.id)
                {
                    match result {
                        Ok(list) => {
                            self.panel_read_succeeded(PanelRead::Worktrees);
                            let linked_count = list.iter().filter(|w| !w.is_main).count();
                            self.browse.indicators.current.worktrees =
                                Some(super::indicators::WorktreeCounts {
                                    total: list.len(),
                                    linked: linked_count,
                                    prunable: list.iter().filter(|w| w.prunable.is_some()).count(),
                                });
                            if let Some(row) = self.repo_mut(target.id)
                                && row.linked_worktree_count != linked_count
                            {
                                row.linked_worktree_count = linked_count;
                                self.bump_board_version();
                            }
                            self.repo_ops.worktrees_owner = Some(target.id);
                            self.repo_ops.worktrees_version = serial;
                            let retained: std::collections::HashSet<_> = list
                                .iter()
                                .filter(|wt| wt.prunable.is_none())
                                .map(|wt| wt.path.as_path())
                                .collect();
                            self.repo_ops
                                .worktree_metrics
                                .retain(|path, _| retained.contains(path.as_path()));
                            let active_lost = self
                                .active_linked
                                .as_ref()
                                .filter(|w| w.owner_id == target.id)
                                .is_some_and(|linked| {
                                    !list.iter().any(|w| {
                                        w.path == linked.target.root && w.prunable.is_none()
                                    })
                                });
                            if include_metrics {
                                self.load_worktree_metrics(target.id, list.clone());
                            }
                            self.repo_ops.worktrees = Some((target, list));
                            if active_lost {
                                self.select_linked_worktree(None);
                                self.message = Some(
                                    tr!(
                                        OPERATION_ACTIVE_LINKED_WORKTREE_WAS_REMOVED_OR_UNAVAILABLE
                                    )
                                    .to_owned(),
                                );
                            }
                        }
                        Err(err) => {
                            if self.repo_ops.worktrees.is_none() {
                                self.browse.indicators.current.worktrees = None;
                            }
                            if self.panel == Panel::Worktrees {
                                self.panel_read_failed(PanelRead::Worktrees, err);
                            }
                        }
                    }
                }
            }
            RepoOpEvent::WorktreeMetrics(serial, owner_id, metrics)
                if serial == self.repo_ops.worktree_metrics_request =>
            {
                self.repo_ops.worktree_metrics_loading = false;
                if self
                    .latest_worktrees_metrics_request
                    .load(Ordering::Relaxed)
                    == serial
                    && self.repo_ops.worktrees_owner == Some(owner_id)
                {
                    self.repo_ops.worktree_metrics = metrics;
                }
            }
            RepoOpEvent::AdminCreated {
                serial,
                group,
                register,
                owner_id,
                switch_after,
                cloned_proxy_rule,
                note,
                result,
            } if serial == self.repo_ops.admin_request => {
                self.repo_ops.admin_busy = false;
                match result {
                    Ok((root, message)) => {
                        self.daily.notice = Some(message.clone());
                        self.message = Some(message);
                        if let Some(rule) = cloned_proxy_rule {
                            self.repo_ops.pending_cloned_proxy_save = Some((root.clone(), rule));
                        }
                        if register {
                            self.add_repository(root.clone(), group, note);
                        }
                        if owner_id.is_some() && owner_id == self.selected {
                            self.load_worktrees(self.panel == Panel::Worktrees);
                            if switch_after {
                                self.select_linked_worktree(Some(root));
                            }
                        } else if self.selected.is_some() {
                            self.load_worktrees(self.panel == Panel::Worktrees);
                        }
                    }
                    Err(err) => self.daily_error(err),
                }
            }
            RepoOpEvent::FileHistory(serial, result) if serial == self.repo_ops.inspect_request => {
                if let Some(data) = &mut self.repo_ops.file_inspect {
                    let mut next = (**data).clone();
                    next.history_pending = false;
                    match result {
                        Ok(rows) => next.history = Arc::new(rows),
                        Err(e) => next.history_error = Some(e),
                    }
                    self.repo_ops.file_inspect_loading = next.blame_pending;
                    *data = Arc::new(next);
                    self.repo_ops.remember_inspect();
                }
            }
            RepoOpEvent::FileBlame(serial, result) if serial == self.repo_ops.inspect_request => {
                if let Some(data) = &mut self.repo_ops.file_inspect {
                    let mut next = (**data).clone();
                    next.blame_pending = false;
                    match result {
                        Ok(rows) => next.blame = Arc::new(rows),
                        Err(e) => next.blame_error = Some(e),
                    }
                    self.repo_ops.file_inspect_loading = next.history_pending;
                    *data = Arc::new(next);
                    self.repo_ops.remember_inspect();
                }
            }
            RepoOpEvent::CompareRevisions(serial, result)
                if serial == self.repo_ops.compare_request =>
            {
                self.repo_ops.compare_loading = false;
                match result {
                    Ok(data) => self.repo_ops.compare = Some(*data),
                    Err(err) => self.daily_error(err),
                }
            }
            RepoOpEvent::CompareDiff(serial, file, result)
                if serial == self.repo_ops.compare_diff_request =>
            {
                self.repo_ops.compare_diff_loading = false;
                if let Some(compare) = &mut self.repo_ops.compare {
                    compare.selected_file = Some(file);
                    let key = self.repo_ops.compare_patch.take();
                    compare.diff_failed = result.is_err();
                    compare.diff = Some(match result {
                        Ok(text) => {
                            let diff: Arc<crate::diff_encoding::DiffText> = text.into();
                            if let Some(key) = key {
                                self.browse.patches.put(key, &diff);
                            }
                            diff
                        }
                        Err(e) => Arc::new(tr_format!(CommonFailedReadDiff, e).into()),
                    });
                }
            }
            _ => {}
        }
    }
}

fn rebase_stopped_message(status: &RebaseStatus) -> String {
    let step = status
        .progress()
        .map(|(cur, total)| tr_format!(OperationStep, cur, total))
        .unwrap_or_default();
    if !status.conflicts().is_empty() {
        let names: Vec<_> = status
            .conflicts()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        tr_format!(
            OperationRebaseConflictsResolveContinueSkipOrAbort,
            step,
            count = names.len(),
            files = names.join(tr!(LIST_SEPARATOR))
        )
    } else {
        tr_format!(OperationRebasePausedContinueSkipOrAbort, step)
    }
}

fn autostash_conflict_message(new_head_oid: &str) -> String {
    let suffix = if new_head_oid.is_empty() {
        String::new()
    } else {
        tr_format!(OperationHead, commit = short_oid(new_head_oid))
    };
    tr_format!(
        OperationRebaseCompletedButRestoringAutostashedChangesCaused,
        suffix
    )
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}
