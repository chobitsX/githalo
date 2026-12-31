//! Desktop-independent application state. Slow operations send tagged results back to the UI.
mod batch;
mod browse_cache;
pub use batch::{BatchOperation, BatchPhase, BatchRow, BatchStatus, RepoBatch};
pub use browse_cache::HistoryWindow;
mod cherry_pick;
mod containers;
mod daily;
mod details;
pub use details::HistoryPatchRead;
mod discovery;
pub use containers::FolderChanges;
mod file_search;
mod ignored;
mod indicators;
mod refresh;
mod repo_ops;
mod runtime;
mod shelves;
mod stashes;
mod status;

use crate::tr;
use crate::tr_format;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

const BACKGROUND_DIRTY_MAX_IN_FLIGHT: usize = 2;
const BACKGROUND_DIRTY_REFRESH_COOLDOWN: Duration = Duration::from_secs(15);

use crate::git::{self, FetchAllOutcome, FetchOutcome};
pub use crate::history::{
    BlameLine, ChangedFile, Commit, CommitChangesBundle, CommitRef, CommitRefKind,
    LocalCompareDiff, ParentChangesGroup,
};
pub use crate::nested::{
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_DIRS, DiscoveredNestedRepo, NestedScanOutcome,
};
pub use crate::project_files::{
    FileGitStatus, GutterDiffHunk, GutterDiffKind, GutterDiffMap, ProjectEntry, ProjectFileContent,
    TextEncoding,
};
use crate::registry::{
    DirectoryPreference, GroupContainer, Registry, RegistryBoard, RegistryError,
};
pub use crate::registry::{
    DirectoryScope, DirectoryView, GroupId, RegistryNested as NestedChildrenView,
};
pub use crate::worktree::WorktreeId;
use crate::worktree::{SyncSnapshot, UpstreamConfig, WorktreeTarget};
use async_channel::Receiver;
pub use cherry_pick::{CherryPickAction, CherryPickState};
pub use daily::{
    ActiveWrite, AddressReport, AddressResult, CommitReceipt, DailyAction, DailyReview, DailyState,
    Incoming, ReviewKind, WriteKind,
};
pub use file_search::FileSearch;
pub use indicators::TabIndicators;
pub use repo_ops::{FileInspectData, RepoOpAction, RepoOpPreview, RepoOpsState};
use runtime::Runtime;
pub use shelves::{ShelfAction, ShelfState};
pub use stashes::{StashAction, StashState};
pub use status::{BatchFetchProgress, ComparisonIssue, RecoveryPhase, RepoRow, SidebarPull};

/// 后台定时自动 Fetch 的运行参数（由桌面配置同步注入）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AutoFetchConfig {
    pub interval: crate::i18n::AutoFetchInterval,
    pub scope: crate::i18n::AutoFetchScope,
}

impl Default for AutoFetchConfig {
    fn default() -> Self {
        Self {
            // 无头 `Workspace::new` 默认关闭，由桌面壳层启动时按用户偏好显式启用，避免影响已有集成测试。
            interval: crate::i18n::AutoFetchInterval::Off,
            scope: crate::i18n::AutoFetchScope::ActiveRepo,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Panel {
    Repositories,
    ProjectFiles,
    Commit,
    Worktrees,
    Stash,
}

/// 当前正在无感切入查看/操作的关联工作树状态（不强行注册进 SQLite 仓库列表）。
#[derive(Clone, Debug)]
pub struct ActiveLinkedWorktree {
    pub owner_id: WorktreeId,
    pub target: WorktreeTarget,
    pub name: String,
    pub branch: String,
    pub upstream: Option<String>,
    pub upstream_is_local: bool,
    pub counts: Option<crate::worktree::SyncCounts>,
    pub issue: Option<String>,
    pub loading: bool,
    pub snapshot: Option<SyncSnapshot>,
}

#[derive(Clone, Debug)]
pub struct GroupView {
    pub id: Option<GroupId>,
    pub name: String,
    pub expanded: bool,
    pub members: Vec<WorktreeId>,
}

/// Summary of how many registrations will be removed by a destructive catalog action.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RemovalImpact {
    pub top_level: usize,
    pub nested: usize,
    pub kept_in_other_groups: usize,
}

impl RemovalImpact {
    pub const fn total_removed(self) -> usize {
        self.top_level + self.nested
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerDiscovery {
    /// An already registered repository around a dropped plain subdirectory.
    pub enclosing: Option<WorktreeTarget>,
    pub container: PathBuf,
    pub folder_name: String,
    pub refresh: Option<Arc<FolderChanges>>,
    pub incomplete: bool,
    pub group: Option<GroupId>,
    pub repos: Vec<DiscoveredNestedRepo>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NestedAdoptMode {
    UnderParent,
    ByDirectory,
    NewGroup(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenProjectFile {
    pub path: PathBuf,
    /// Replaceable by the next preview, never by selecting a pinned file.
    pub preview: bool,
    #[cfg(feature = "desktop")]
    pub prepared: Option<Box<crate::project_files::document::PreparedDocument>>,
    pub loading: bool,
    pub content: Option<ProjectFileContent>,
    pub error: Option<String>,
    pub revision: u64,
    pub version: Option<crate::project_files::FileVersion>,
    pub from_save: bool,
    pub gutter_diff: Arc<GutterDiffMap>,
    pub inline_blame: Option<Arc<Vec<BlameLine>>>,
    pub inline_blame_loading: bool,
}

/// Lightweight per-worktree tab metadata. Never restores file contents,
/// editor permissions or a saved version from a different checkout.
#[derive(Clone, Default)]
pub struct ProjectTabs {
    target: Option<WorktreeTarget>,
    paths: Vec<(PathBuf, bool)>,
    last_pinned: Option<PathBuf>,
    selected: Option<PathBuf>,
    active: bool,
}

#[derive(Clone, Debug)]
pub enum Action {
    Daily(DailyAction),
    Stash(Box<StashAction>),
    CherryPick(Box<CherryPickAction>),
    RepoOp(Box<RepoOpAction>),
    Shelf(Box<ShelfAction>),
    Select(WorktreeId),
    SelectLinkedWorktree(Option<PathBuf>),
    ShowPanel(Panel),
    ToggleGroup(Option<GroupId>),
    /// 仅刷新当前分支的上游跟踪引用。手动仓库和分组获取均使用完整远端配置。
    RefreshRepo(WorktreeId),
    /// 获取仓库全部远端的所有分支更新与标签（`git fetch --prune`），拉取同事新推送分支。
    FetchRepo(WorktreeId),
    RefreshGroup(Option<GroupId>),
    /// Fetch all configured remotes across the registered repositories.
    FetchAllRepositories,
    /// Cancels any queued repositories remaining in the active group/nested batch fetch.
    CancelBatchFetch,
    /// Lightweight refresh on window activation: refreshes active repo details and checks
    /// expanded/visible repositories via `.git` fingerprints while marking collapsed ones stale.
    RefreshActive,
    /// 同步桌面端自动 Fetch 间隔与范围设置。
    ConfigureAutoFetch(AutoFetchConfig),
    /// 触发一次到期检查并静默调度自动 Fetch（由桌面定时心跳或窗口重新激活发起）。
    AutoFetchTick {
        reset_stale_backoff: bool,
    },
    Reload,
    AddRepo {
        path: PathBuf,
        group: Option<GroupId>,
    },
    AddRepos {
        paths: Vec<PathBuf>,
        group: Option<GroupId>,
    },
    RemoveRepo(WorktreeId),
    RemoveRepoWithNested {
        id: WorktreeId,
        remove_nested: bool,
    },
    RepairRepo {
        id: WorktreeId,
        path: PathBuf,
    },
    CreateGroup(String),
    RenameGroup {
        id: GroupId,
        name: String,
    },
    DeleteGroup(GroupId),
    DeleteGroupWithRepos(GroupId),
    ClearGroup(Option<GroupId>),
    AddMember {
        id: WorktreeId,
        group: GroupId,
    },
    RemoveMember {
        id: WorktreeId,
        group: GroupId,
    },
    MoveMember {
        id: WorktreeId,
        from: GroupId,
        to: GroupId,
    },
    SelectCommit(String),
    SelectCommits {
        oids: Vec<String>,
        primary: Option<String>,
        anchor: Option<String>,
    },
    SetBranchFilter(Option<String>),
    SetFirstParent(bool),
    SetShowChangesToParents(bool),
    RetryHistory,
    LoadMoreHistory,
    LoadNewerHistory,
    SelectFile(PathBuf),
    SelectParentFile {
        parent_oid: String,
        path: PathBuf,
    },
    CloseDiff,
    SetDiffFullContext(bool),
    SetDiffIgnoreWhitespace(bool),
    ToggleDir(PathBuf),
    ExpandProjectDir(PathBuf),
    ReloadProjectTree,
    CollapseAllProjectDirs,
    PreviewProjectFile(PathBuf),
    OpenProjectFile(PathBuf),
    ReloadProjectFile(PathBuf),
    SetProjectFileEncoding {
        path: PathBuf,
        encoding: TextEncoding,
    },
    LoadProjectFileBlame(PathBuf),
    ActivateProjectFile(Option<PathBuf>),
    CloseProjectFile(PathBuf),
    SaveProjectFile {
        path: PathBuf,
        content: String,
    },
    CreateProjectFile(PathBuf),
    CreateProjectDir(PathBuf),
    RenameProjectEntry {
        from: PathBuf,
        to: PathBuf,
    },
    DeleteProjectEntry(PathBuf),
    ToggleNested(WorktreeId),
    ScanNested(WorktreeId),
    AdoptNested {
        parent: WorktreeId,
        paths: Vec<PathBuf>,
        mode: NestedAdoptMode,
    },
    DismissNested {
        parent: WorktreeId,
        paths: Vec<PathBuf>,
    },
    DetachNested {
        parent: WorktreeId,
        child: WorktreeId,
    },
    RefreshWithNested(WorktreeId),
    ImportContainerRepos {
        paths: Vec<PathBuf>,
        new_group_name: Option<String>,
        group: Option<GroupId>,
    },
    /// Import into one group for `container`, shown under its first-level folders.
    ImportContainerByFolder {
        container: PathBuf,
        paths: Vec<PathBuf>,
    },
    SetDirectoryMode(DirectoryScope, bool),
    SetMemberDirectoryMode {
        group: Option<GroupId>,
        parent: WorktreeId,
        enabled: bool,
    },
    SetDirectoryExpanded(DirectoryScope, String, bool),
    /// Read-only. Only explicit review can change this group's membership.
    SyncContainer(GroupId),
    CancelContainerScan(GroupId),
    ApplyFolderChanges {
        review: Arc<FolderChanges>,
        paths: Vec<PathBuf>,
    },
    ClearContainerDiscovery,
    ScanUnscannedDirty,
    ClearMessage,
}

impl Action {
    /// The commit lookup and its follow-up file selection share the same
    /// cancellation rules, including a manual re-selection of the same row.
    pub fn cancels_commit_location(&self) -> bool {
        matches!(
            self,
            Self::SelectCommit(_)
                | Self::SelectCommits { .. }
                | Self::SelectFile(_)
                | Self::SelectParentFile { .. }
                | Self::CloseDiff
                | Self::SetBranchFilter(_)
                | Self::SetFirstParent(_)
                | Self::LoadMoreHistory
                | Self::LoadNewerHistory
                | Self::ShowPanel(_)
                | Self::ActivateProjectFile(Some(_))
                | Self::PreviewProjectFile(_)
                | Self::OpenProjectFile(_)
        )
    }
}

// Only the originating worker can construct a result. Consumers feed it back to apply().
pub struct Update(Event);

impl Update {
    /// A non-selected status row may change counts, ordering and badges, but
    /// must not re-run preview or editor synchronization in the active tab.
    pub fn background_row(&self, selected: Option<WorktreeId>) -> bool {
        let id = match &self.0 {
            Event::Status { snapshot, .. } => snapshot.worktree.id,
            Event::StatusUnchanged { target }
            | Event::DirtyCount { target, .. }
            | Event::BranchCounts { target, .. }
            | Event::FetchTime { target, .. } => target.id,
            _ => return false,
        };
        Some(id) != selected
    }

    /// Let the desktop move live editors in the same order as successful disk
    /// operations, even when several replies share a single repaint.
    pub fn project_file_mutation(
        &self,
        active: Option<&WorktreeTarget>,
    ) -> Option<&ProjectFileMutation> {
        match &self.0 {
            Event::ProjectFileMutated {
                target,
                result: Ok(change),
            } if Some(target) == active => Some(change),
            _ => None,
        }
    }

    /// These display-only updates need a repaint without an editor or catalog sync.
    pub fn is_decoration(&self) -> bool {
        // A validated remote preview is consumed directly by the open dialog.
        // Commit previews still need sync_daily_view to prepare their patches.
        if let Event::Daily(event) = &self.0 {
            return matches!(
                event.as_ref(),
                daily::DailyEvent::Prepared(_, Ok(ReviewKind::Remote(_)))
                    | daily::DailyEvent::AddressProgress { .. }
                    | daily::DailyEvent::PushTargets(..)
                    | daily::DailyEvent::Incoming(..)
            );
        }
        matches!(
            self.0,
            Event::BatchChecked(_)
                | Event::ProjectIgnores(..)
                | Event::FileSearch(..)
                | Event::RepositoryNoteSaved { .. }
                | Event::FetchTime {
                    comparison: None,
                    ..
                }
        )
    }
}

enum Event {
    BatchChecked(Box<batch::Checked>),
    FileSearch(file_search::SearchUpdate),
    RefProbe(u64, bool, Option<refresh::RefStamp>),
    Daily(Box<daily::DailyEvent>),
    Stash(Box<stashes::StashEvent>),
    CherryPick(Box<cherry_pick::CherryPickEvent>),
    RepoOp(Box<repo_ops::RepoOpEvent>),
    Shelf(Box<shelves::ShelfEvent>),
    Board {
        board: RegistryBoard,
        reload: bool,
        notice: Option<String>,
    },
    RepositoryNoteSaved {
        target: WorktreeTarget,
        note: String,
        result: Result<(), String>,
        reply: async_channel::Sender<Result<(), String>>,
    },
    Error(String),
    Status {
        summary: Option<Arc<crate::branch_ops::sync::BranchSummary>>,
        snapshot: SyncSnapshot,
        common: Option<PathBuf>,
        stamp: Option<git::RepoStateStamp>,
        linked_worktree_count: usize,
        limited: bool,
    },
    ActiveLinkedStatus {
        request: u64,
        target: WorktreeTarget,
        snapshot: SyncSnapshot,
    },
    BranchCounts {
        target: WorktreeTarget,
        request: u64,
        summary: Option<Arc<crate::branch_ops::sync::BranchSummary>>,
    },
    StatusUnchanged {
        target: WorktreeTarget,
    },
    DirtyCount {
        target: WorktreeTarget,
        result: Result<git::LocalChangesCount, String>,
    },
    Noop,
    Fetched {
        before: SyncSnapshot,
        common: Option<PathBuf>,
        result: Result<FetchOutcome, String>,
        at: SystemTime,
        silent: bool,
    },
    FetchedAll {
        before: SyncSnapshot,
        common: Option<PathBuf>,
        result: Result<FetchAllOutcome, String>,
        at: SystemTime,
        silent: bool,
    },
    FetchCancelled {
        target: WorktreeTarget,
    },
    FetchTime {
        target: WorktreeTarget,
        config: UpstreamConfig,
        tracking: OsString,
        at: Option<SystemTime>,
        comparison: Option<(OsString, crate::registry::HistoricalCounts)>,
    },
    History(u64, Result<browse_cache::Page, String>),
    RecoveryHistory(u64, Result<Option<browse_cache::Page>, String>),
    Changes(u64, Result<browse_cache::Details, String>),
    Neighbors(u64, Vec<(browse_cache::DetailKey, browse_cache::Details)>),
    CommitRefs(u64, Result<Vec<CommitRef>, String>),
    Patch(u64, Result<crate::diff_encoding::DiffText, String>),
    Directory(u64, PathBuf, Result<Vec<ProjectEntry>, String>),
    TreeBatch(u64, Box<details::TreeBatch>),
    TreeFailed(u64, String),
    ProjectGitStatus(u64, BTreeMap<PathBuf, FileGitStatus>),
    ProjectIgnores(u64, Box<ignored::Batch>),
    ProjectFileLoaded {
        request: u64,
        path: PathBuf,
        result: Result<crate::project_files::EditorFile, String>,
    },
    ProjectFileBlameLoaded {
        request: u64,
        path: PathBuf,
        result: Result<Vec<BlameLine>, String>,
    },
    ProjectFileGutterLoaded {
        request: u64,
        path: PathBuf,
        gutter: GutterDiffMap,
    },
    ProjectFileMutated {
        target: WorktreeTarget,
        result: Result<ProjectFileMutation, String>,
    },
    ProjectFilesSaved {
        target: WorktreeTarget,
        saved: Vec<(
            crate::project_files::ProjectFileSave,
            crate::project_files::FileVersion,
        )>,
        result: Result<(), String>,
        reply: async_channel::Sender<Result<(), String>>,
    },
    NestedImported {
        count: usize,
        result: Result<RegistryBoard, String>,
    },
    NestedScan {
        target: WorktreeTarget,
        outcome: NestedScanOutcome,
        manual: bool,
    },
    FolderScanned {
        serial: u64,
        result: Result<Box<ContainerDiscovery>, String>,
    },
    DirectoryReady {
        catalog: u64,
        views: Vec<(DirectoryScope, DirectoryView)>,
    },
    DirectorySaved {
        edit: DirectoryPreference,
        serial: u64,
        error: Option<String>,
    },
    ContainerScanning(u64),
    ContainerScan {
        serial: u64,
        enclosing: Option<PathBuf>,
        container: PathBuf,
        group: Option<GroupId>,
        outcome: Result<NestedScanOutcome, String>,
    },
}

pub enum ProjectFileMutation {
    CreatedFile(PathBuf),
    CreatedDir(PathBuf),
    Renamed { from: PathBuf, to: PathBuf },
    Deleted(PathBuf),
}

pub struct Workspace {
    pub daily: DailyState,
    pub stashes: StashState,
    pub cherry_pick: CherryPickState,
    pub repo_ops: RepoOpsState,
    pub shelves: ShelfState,
    pub last_commit: Option<CommitReceipt>,
    /// Only a successful explicit single-tag push requests a new advertisement.
    pub last_tag_push: Option<(WorktreeTarget, String, String)>,
    writes: BTreeMap<WorktreeId, daily::WriteRecord>,
    repo_batch: Option<RepoBatch>,
    batch_fetch: Option<status::BatchFetchTracker>,
    // Rebuilt only when registrations or their shared Git directories change.
    worktrees_by_common: std::sync::OnceLock<BTreeMap<PathBuf, Vec<WorktreeId>>>,
    pub ready: bool,
    pub board_version: u64,
    // Unlike status updates, only catalog changes can add/remove or repair a tab.
    pub catalog_version: u64,
    preferred_start: Option<Vec<WorktreeId>>,
    pub groups: Vec<GroupView>,
    pub repos: Vec<RepoRow>,
    pub group_containers: BTreeMap<GroupId, GroupContainer>,
    folder_scan: Option<(GroupId, u64, Arc<()>)>,
    hidden_folders: BTreeMap<DirectoryScope, BTreeSet<String>>,
    pending_directories: BTreeMap<DirectoryPreference, (u64, bool)>,
    directories: Box<crate::registry::DirectoryIndex>,
    registered_nested: Option<BTreeMap<WorktreeId, NestedChildrenView>>,
    pub directory_revision: u64,
    repository_notes: BTreeMap<WorktreeId, Arc<str>>,
    pub nested: BTreeMap<WorktreeId, NestedChildrenView>,
    pub pending_nested_imports: usize,
    dismissed_nested: BTreeMap<WorktreeId, BTreeSet<PathBuf>>,
    pub discovered_nested: BTreeMap<WorktreeId, Vec<DiscoveredNestedRepo>>,
    pub scanning_nested: BTreeSet<WorktreeId>,
    scanned_nested: BTreeSet<(WorktreeId, u64)>,
    background_dirty_queue: VecDeque<WorktreeId>,
    background_dirty_queued: BTreeSet<WorktreeId>,
    background_dirty_in_flight: BTreeSet<WorktreeId>,
    last_background_dirty_sweep: Option<Instant>,
    auto_fetch: AutoFetchConfig,
    auto_fetch_armed: bool,
    auto_fetch_records: BTreeMap<WorktreeId, status::AutoFetchRecord>,
    auto_fetch_queue: VecDeque<status::AutoFetchJob>,
    focus_fetch: Option<status::FocusFetch>,
    auto_fetch_paused: bool,
    auto_fetch_top_level: BTreeSet<WorktreeId>,
    auto_fetch_outage: status::OutageGuard,
    auto_fetch_in_flight: BTreeMap<WorktreeId, status::AutoFetchFlight>,
    pub container_discovery: Option<ContainerDiscovery>,
    container_request: u64,
    container_read: runtime::LatestRead,
    pub selected: Option<WorktreeId>,
    pub active_linked: Option<ActiveLinkedWorktree>,
    pub panel: Panel,
    pub commits: Arc<Vec<Commit>>,
    commit_index: Arc<browse_cache::CommitIndex>,
    browse: browse_cache::BrowseCache,
    refresh: refresh::RefreshState,
    row_reads: status::Schedule,
    details_ready: bool,
    pub branch_filter: Option<String>,
    pub first_parent: bool,
    /// A previous page stays on screen while a different walk is pending.
    pub displayed_first_parent: bool,
    pub history_limit: usize,
    pub selected_commit: Option<String>,
    pub selected_commits: Vec<String>,
    pub selection_anchor: Option<String>,
    pub selected_commit_bodies: Arc<BTreeMap<String, String>>,
    pub selected_commit_refs: Arc<Vec<CommitRef>>,
    pub commit_refs_loading: bool,
    /// Includes silent revalidation of an existing result, even an empty one.
    pub commit_refs_pending: bool,
    pub commit_refs_error: Option<Arc<str>>,
    pub changes: Arc<Vec<ChangedFile>>,
    pub changes_contiguous: bool,
    pub show_changes_to_parents: bool,
    pub parent_changes: Arc<Vec<ParentChangesGroup>>,
    pub selected_file: Option<PathBuf>,
    pub selected_file_parent: Option<String>,
    pub diff: Option<Arc<crate::diff_encoding::DiffText>>,
    #[cfg(feature = "desktop")]
    pub image_diff: Option<crate::image_diff::Request>,
    pub diff_full_context: bool,
    pub diff_ignore_whitespace: bool,
    pub tree: Vec<ProjectEntry>,
    pub tree_version: u64,
    pub file_search: FileSearch,
    pub project_git_status: BTreeMap<PathBuf, FileGitStatus>,
    pub open_project_files: Vec<OpenProjectFile>,
    pub active_project_file: Option<PathBuf>,
    suspended_project_file: Option<PathBuf>,
    last_pinned_file: Option<PathBuf>,
    pub project_file_redirect: Option<(PathBuf, PathBuf)>,
    pub message: Option<String>,
    pub history_loading: bool,
    pub history_failed: bool,
    pub changes_loading: bool,
    pub diff_loading: bool,
    pub diff_error: Option<String>,
    // A hint only. Every lookup checks the original path and parent again.
    file_index: Option<(Option<usize>, usize)>,
    pub tree_loading: bool,
    sequence: u64,
    history_request: u64,
    changes_request: u64,
    commit_refs_request: u64,
    patch_request: u64,
    latest_history_request: Arc<AtomicU64>,
    latest_changes_request: Arc<AtomicU64>,
    latest_commit_refs_request: Arc<AtomicU64>,
    latest_patch_request: Arc<AtomicU64>,
    latest_branches_request: Arc<AtomicU64>,
    latest_working_changes_request: Arc<AtomicU64>,
    latest_stashes_request: Arc<AtomicU64>,
    latest_shelves_request: Arc<AtomicU64>,
    latest_cherry_pick_state_request: Arc<AtomicU64>,
    latest_repo_op_states_request: Arc<AtomicU64>,
    latest_worktrees_request: Arc<AtomicU64>,
    latest_worktrees_metrics_request: Arc<AtomicU64>,
    latest_active_linked_status_request: Arc<AtomicU64>,
    dir_requests: BTreeMap<PathBuf, u64>,
    tree_read: runtime::LatestRead,
    project_status_request: u64,
    project_status_read: runtime::LatestRead,
    project_ignores: ignored::IgnoreCache,
    project_file_requests: BTreeMap<PathBuf, (u64, runtime::LatestRead)>,
    project_file_encodings: BTreeMap<PathBuf, TextEncoding>,
    project_blame_requests: BTreeMap<PathBuf, u64>,
    project_gutter_requests: BTreeMap<PathBuf, (u64, runtime::LatestRead)>,
    dirs: BTreeMap<PathBuf, Vec<ProjectEntry>>,
    expanded_dirs: BTreeSet<PathBuf>,
    runtime: Runtime,
}

pub fn database_path() -> PathBuf {
    if let Some(path) = crate::profile::database() {
        return path.to_path_buf();
    }
    std::env::var_os("GITHALO_DB")
        .or_else(|| std::env::var_os("GIT_CLIENT_DB"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_local_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("githalo")
                .join("workspace.sqlite3")
        })
}

pub fn format_fetch_time(time: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(time)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

impl Workspace {
    pub fn profile_busy(&self) -> bool {
        !self.ready
            || self.repo_ops.admin_busy
            || self.repo_ops.preparing
            || !self.pending_directories.is_empty()
            || self.folder_scan.is_some()
            || self.writes.values().any(daily::WriteRecord::running)
            || self.repo_batch().is_some_and(|b| b.can_stop())
            || self.batch_fetch.is_some()
            || self.pending_nested_imports > 0
            || !self.auto_fetch_in_flight.is_empty()
            || self.repos.iter().any(|repo| repo.fetching)
    }

    pub fn switch_profile(
        &self,
        target: crate::profile::Target,
        transfer: crate::profile::Transfer,
    ) -> async_channel::Receiver<Result<(), crate::profile::Problem>> {
        let (tx, rx) = async_channel::bounded(1);
        self.runtime.store(move |registry| {
            let _ = tx.try_send(crate::profile::activate(
                &target,
                &registry.connection,
                &transfer,
            ));
            Ok(Event::Noop)
        });
        rx
    }

    pub fn new(db_path: PathBuf) -> (Self, Receiver<Update>) {
        let (runtime, events) = Runtime::new(db_path);
        (
            Self {
                daily: DailyState::default(),
                stashes: StashState::default(),
                cherry_pick: CherryPickState::default(),
                repo_ops: RepoOpsState::default(),
                shelves: ShelfState::default(),
                last_commit: None,
                last_tag_push: None,
                writes: BTreeMap::new(),
                repo_batch: None,
                batch_fetch: None,
                worktrees_by_common: Default::default(),
                ready: false,
                board_version: 0,
                catalog_version: 0,
                preferred_start: None,
                groups: vec![],
                repos: vec![],
                group_containers: BTreeMap::new(),
                folder_scan: None,
                hidden_folders: BTreeMap::new(),
                pending_directories: BTreeMap::new(),
                directories: Default::default(),
                registered_nested: None,
                directory_revision: 0,
                repository_notes: BTreeMap::new(),
                nested: BTreeMap::new(),
                pending_nested_imports: 0,
                dismissed_nested: BTreeMap::new(),
                discovered_nested: BTreeMap::new(),
                scanning_nested: BTreeSet::new(),
                scanned_nested: BTreeSet::new(),
                background_dirty_queue: VecDeque::new(),
                background_dirty_queued: BTreeSet::new(),
                background_dirty_in_flight: BTreeSet::new(),
                last_background_dirty_sweep: None,
                auto_fetch: AutoFetchConfig::default(),
                auto_fetch_armed: false,
                auto_fetch_records: BTreeMap::new(),
                auto_fetch_queue: VecDeque::new(),
                focus_fetch: None,
                auto_fetch_paused: false,
                auto_fetch_top_level: BTreeSet::new(),
                auto_fetch_outage: Default::default(),
                auto_fetch_in_flight: BTreeMap::new(),
                container_discovery: None,
                container_request: 0,
                container_read: Default::default(),
                selected: None,
                active_linked: None,
                panel: Panel::Repositories,
                commits: Arc::default(),
                commit_index: Arc::default(),
                browse: Default::default(),
                refresh: Default::default(),
                row_reads: Default::default(),
                details_ready: false,
                branch_filter: Some("HEAD".to_owned()),
                first_parent: false,
                displayed_first_parent: false,
                history_limit: crate::history::RECENT_LIMIT,
                selected_commit: None,
                selected_commits: vec![],
                selection_anchor: None,
                selected_commit_bodies: Arc::default(),
                selected_commit_refs: Arc::default(),
                commit_refs_loading: false,
                commit_refs_pending: false,
                commit_refs_error: None,
                changes: Arc::default(),
                changes_contiguous: true,
                show_changes_to_parents: false,
                parent_changes: Arc::default(),
                selected_file: None,
                selected_file_parent: None,
                diff: None,
                #[cfg(feature = "desktop")]
                image_diff: None,
                diff_full_context: false,
                diff_ignore_whitespace: false,
                tree: vec![],
                tree_version: 0,
                file_search: FileSearch::default(),
                project_git_status: BTreeMap::new(),
                open_project_files: vec![],
                active_project_file: None,
                suspended_project_file: None,
                last_pinned_file: None,
                project_file_redirect: None,
                message: None,
                history_loading: false,
                history_failed: false,
                changes_loading: false,
                diff_loading: false,
                diff_error: None,
                file_index: None,
                tree_loading: false,
                sequence: 0,
                history_request: 0,
                changes_request: 0,
                commit_refs_request: 0,
                patch_request: 0,
                latest_history_request: Arc::new(AtomicU64::new(0)),
                latest_changes_request: Arc::new(AtomicU64::new(0)),
                latest_commit_refs_request: Arc::new(AtomicU64::new(0)),
                latest_patch_request: Arc::new(AtomicU64::new(0)),
                latest_branches_request: Arc::new(AtomicU64::new(0)),
                latest_working_changes_request: Arc::new(AtomicU64::new(0)),
                latest_stashes_request: Arc::new(AtomicU64::new(0)),
                latest_shelves_request: Arc::new(AtomicU64::new(0)),
                latest_cherry_pick_state_request: Arc::new(AtomicU64::new(0)),
                latest_repo_op_states_request: Arc::new(AtomicU64::new(0)),
                latest_worktrees_request: Arc::new(AtomicU64::new(0)),
                latest_worktrees_metrics_request: Arc::new(AtomicU64::new(0)),
                latest_active_linked_status_request: Arc::new(AtomicU64::new(0)),
                dir_requests: BTreeMap::new(),
                tree_read: Default::default(),
                project_status_request: 0,
                project_status_read: Default::default(),
                project_ignores: Default::default(),
                project_file_requests: BTreeMap::new(),
                project_file_encodings: BTreeMap::new(),
                project_blame_requests: BTreeMap::new(),
                project_gutter_requests: BTreeMap::new(),
                dirs: BTreeMap::new(),
                expanded_dirs: BTreeSet::new(),
                runtime,
            },
            events,
        )
    }

    /// Set before the registry response arrives. Do not briefly load an
    /// unrelated repository before reactivating the last tab. An empty list
    /// explicitly requests the overview, even if the registry has entries.
    pub fn prefer_initial_tabs(&mut self, ids: Vec<WorktreeId>) {
        if !self.ready {
            self.preferred_start = Some(ids);
        }
    }

    pub fn is_background_dirty_scanning(&self) -> bool {
        !self.background_dirty_queue.is_empty() || !self.background_dirty_in_flight.is_empty()
    }

    pub fn repo(&self, id: WorktreeId) -> Option<&RepoRow> {
        self.repo_index(id).map(|index| &self.repos[index])
    }

    /// Calculates which repositories (including exclusive nested children) would be removed
    /// when unregistering `id`.
    pub fn removal_impact_for_repo(
        &self,
        id: WorktreeId,
        remove_nested: bool,
    ) -> (RemovalImpact, Vec<WorktreeId>) {
        if self.repo(id).is_none() {
            return (RemovalImpact::default(), Vec::new());
        }
        let mut to_delete = BTreeSet::from([id]);
        if remove_nested {
            let grouped = self.custom_group_members(None);
            self.expand_exclusive_nested(&mut to_delete, &grouped);
        }
        let nested = to_delete.len().saturating_sub(1);
        (
            RemovalImpact {
                top_level: 1,
                nested,
                kept_in_other_groups: 0,
            },
            to_delete.into_iter().collect(),
        )
    }

    /// Calculates which repositories (including exclusive nested children) would be removed
    /// when deleting or clearing `group` (`None` refers to Ungrouped).
    pub fn removal_impact_for_group(
        &self,
        group: Option<GroupId>,
    ) -> (RemovalImpact, Vec<WorktreeId>) {
        let Some(members) = self
            .groups
            .iter()
            .find(|g| g.id == group)
            .map(|g| &g.members)
        else {
            return (RemovalImpact::default(), Vec::new());
        };
        if members.is_empty() {
            return (RemovalImpact::default(), Vec::new());
        }
        let remaining_grouped = self.custom_group_members(group);
        let mut to_delete: BTreeSet<WorktreeId> = if group.is_some() {
            members
                .iter()
                .copied()
                .filter(|id| !remaining_grouped.contains(id))
                .collect()
        } else {
            members.iter().copied().collect()
        };
        if group.is_some() && !to_delete.is_empty() {
            let (children_by_parent, parents_by_child) = self.nested_adjacency();
            let mut protected_queue = std::collections::VecDeque::new();
            for &id in &to_delete {
                if parents_by_child
                    .get(&id)
                    .is_some_and(|parents| parents.iter().any(|p| !to_delete.contains(p)))
                {
                    protected_queue.push_back(id);
                }
            }
            while let Some(id) = protected_queue.pop_front() {
                if !to_delete.remove(&id) {
                    continue;
                }
                if let Some(children) = children_by_parent.get(&id) {
                    for &child in children {
                        if to_delete.contains(&child) {
                            protected_queue.push_back(child);
                        }
                    }
                }
            }
        }
        let top_level = to_delete.len();
        let kept_in_other_groups = members.len().saturating_sub(top_level);
        self.expand_exclusive_nested(&mut to_delete, &remaining_grouped);
        let nested = to_delete.len().saturating_sub(top_level);
        (
            RemovalImpact {
                top_level,
                nested,
                kept_in_other_groups,
            },
            to_delete.into_iter().collect(),
        )
    }

    fn custom_group_members(&self, exclude: Option<GroupId>) -> BTreeSet<WorktreeId> {
        let mut members = BTreeSet::new();
        for group in &self.groups {
            if let Some(id) = group.id
                && Some(id) != exclude
            {
                members.extend(group.members.iter().copied());
            }
        }
        members
    }

    fn nested_adjacency(
        &self,
    ) -> (
        BTreeMap<WorktreeId, Vec<WorktreeId>>,
        BTreeMap<WorktreeId, Vec<WorktreeId>>,
    ) {
        let mut children_by_parent: BTreeMap<WorktreeId, Vec<WorktreeId>> = BTreeMap::new();
        let mut parents_by_child: BTreeMap<WorktreeId, Vec<WorktreeId>> = BTreeMap::new();
        for (&parent, entry) in self.registered_nested.as_ref().unwrap_or(&self.nested) {
            let slot = children_by_parent.entry(parent).or_default();
            for &child in &entry.children {
                slot.push(child);
                parents_by_child.entry(child).or_default().push(parent);
            }
        }
        (children_by_parent, parents_by_child)
    }

    fn expand_exclusive_nested(
        &self,
        to_delete: &mut BTreeSet<WorktreeId>,
        grouped: &BTreeSet<WorktreeId>,
    ) {
        if to_delete.is_empty() {
            return;
        }
        let (children_by_parent, parents_by_child) = self.nested_adjacency();
        let mut queue: std::collections::VecDeque<WorktreeId> = to_delete.iter().copied().collect();
        while let Some(parent) = queue.pop_front() {
            let Some(children) = children_by_parent.get(&parent) else {
                continue;
            };
            for &child in children {
                if to_delete.contains(&child) || grouped.contains(&child) {
                    continue;
                }
                let referenced_elsewhere = parents_by_child
                    .get(&child)
                    .is_some_and(|parents| parents.iter().any(|p| !to_delete.contains(p)));
                if !referenced_elsewhere && to_delete.insert(child) {
                    queue.push_back(child);
                }
            }
        }
    }

    fn repo_mut(&mut self, id: WorktreeId) -> Option<&mut RepoRow> {
        self.repo_index(id).map(|index| &mut self.repos[index])
    }

    fn repo_index(&self, id: WorktreeId) -> Option<usize> {
        // Registry::board returns worktrees ordered by ID.
        self.repos
            .binary_search_by_key(&id, |repo| repo.target.id)
            .ok()
    }

    pub fn owner_target(&self) -> Option<WorktreeTarget> {
        self.selected
            .and_then(|id| self.repo(id))
            .map(|r| r.target.clone())
    }

    pub fn active_target(&self) -> Option<&WorktreeTarget> {
        if let Some(linked) = self
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.selected)
        {
            return Some(&linked.target);
        }
        self.selected
            .and_then(|id| self.repo(id))
            .map(|r| &r.target)
    }

    fn current_target(&self) -> Option<WorktreeTarget> {
        self.active_target().cloned()
    }

    pub fn active_branch(&self) -> Option<&str> {
        if let Some(linked) = self
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.selected)
        {
            return Some(linked.branch.as_str()).filter(|b| !b.is_empty() && *b != "—");
        }
        self.selected
            .and_then(|id| self.repo(id))
            .map(|r| r.branch.as_str())
            .filter(|b| !b.is_empty() && *b != "—")
    }

    pub fn active_sync_counts(
        &self,
    ) -> Option<(Option<crate::worktree::SyncCounts>, Option<&str>, bool)> {
        if let Some(linked) = self
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.selected)
        {
            return Some((linked.counts, linked.issue.as_deref(), false));
        }
        self.selected
            .and_then(|id| self.repo(id))
            .map(|r| (r.counts, r.issue.as_deref(), r.historical))
    }

    pub fn active_upstream(&self) -> Option<(&str, bool)> {
        if let Some(linked) = self
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.selected)
        {
            return linked
                .upstream
                .as_deref()
                .map(|u| (u, linked.upstream_is_local));
        }
        self.selected
            .and_then(|id| self.repo(id))
            .and_then(|r| r.upstream.as_deref().map(|u| (u, r.upstream_is_local)))
    }

    pub(super) fn bump_board_version(&mut self) {
        self.board_version = self.board_version.wrapping_add(1);
    }

    /// Returns the set of repositories currently visible in the sidebar (selected repo,
    /// members of expanded groups, and children of expanded nested parents inside them).
    fn visible_worktree_ids(&self) -> BTreeSet<WorktreeId> {
        let mut visible = BTreeSet::new();
        if let Some(selected) = self.selected {
            visible.insert(selected);
        }
        for group in &self.groups {
            if !group.expanded {
                continue;
            }
            for &member in &group.members {
                if !self.item_visible(DirectoryScope::Group(group.id), member) {
                    continue;
                }
                visible.insert(member);
                if let Some(nested) = self.nested.get(&member)
                    && nested.expanded
                {
                    visible.extend(nested.children.iter().copied().filter(|&child| {
                        self.item_visible_in(group.id, DirectoryScope::Parent(member), child)
                    }));
                }
            }
        }
        visible
    }

    fn refresh_active_view(&mut self) {
        if self.selected.is_some() && !self.active_repo_unavailable() {
            self.probe_refresh(false);
            if self.panel == Panel::ProjectFiles {
                self.refresh_tree_silently();
            } else if self.active_project_file.is_some() {
                self.load_project_git_status();
            }
            // HEAD alone says nothing about edits or staged files.
            self.load_working_changes();
        }
        let visible = self.visible_worktree_ids();
        let selected = self.selected;
        let mut to_check = Vec::new();
        let mut collapsed_dirty = Vec::new();
        for row in &mut self.repos {
            let id = row.target.id;
            if visible.contains(&id) {
                to_check.push(id);
            } else {
                row.stale = true;
                row.dirty_stale = true;
                if Some(id) != selected {
                    collapsed_dirty.push(id);
                }
            }
        }
        // Prioritize the currently selected worktree first so its status settles immediately.
        if let Some(sel) = selected
            && let Some(pos) = to_check.iter().position(|&id| id == sel)
        {
            to_check.swap(0, pos);
        }
        for id in to_check {
            self.start_status_if_changed(id);
            // 当前选中仓已通过 `load_working_changes()` 同步精确改动数，无需重复扫描。
            if Some(id) != selected {
                self.start_dirty_check(id);
            }
        }
        if !collapsed_dirty.is_empty()
            && self
                .last_background_dirty_sweep
                .is_none_or(|prev| prev.elapsed() >= BACKGROUND_DIRTY_REFRESH_COOLDOWN)
        {
            self.last_background_dirty_sweep = Some(Instant::now());
            self.enqueue_background_dirty(collapsed_dirty, true);
        }
    }

    fn next_id(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    fn mutate(&mut self, op: impl FnOnce(&mut Registry) -> Result<(), String> + Send + 'static) {
        self.runtime.store(move |db| {
            op(db)?;
            Ok(Event::Board {
                board: db.board().map_err(|e| e.to_string())?,
                reload: false,
                notice: None,
            })
        })
    }

    fn edit_catalog(
        &mut self,
        op: impl FnOnce(&mut Registry) -> Result<(), RegistryError> + Send + 'static,
    ) {
        self.mutate(move |db| op(db).map_err(|e| e.to_string()));
    }

    fn add_repository(&self, path: PathBuf, group: Option<GroupId>, note: String) {
        // Run `git::discover` on the status worker pool rather than blocking the single
        // SQLite registry thread on filesystem/git subprocess I/O.
        let store = self.runtime.store_handle();
        self.runtime
            .status
            .execute(move || match git::discover(&path) {
                Ok(root) => store.run(move |db| {
                    db.register_with_note(&root, group, &note)
                        .map_err(|e| e.to_string())?;
                    Ok(Event::Board {
                        board: db.board().map_err(|e| e.to_string())?,
                        reload: false,
                        notice: None,
                    })
                }),
                Err(err) => store.run(move |_| Err(err)),
            });
    }

    pub fn directory_view(&self, scope: DirectoryScope) -> Option<&DirectoryView> {
        self.directories.views.get(&scope)
    }

    pub fn directory_mode(&self, scope: DirectoryScope) -> bool {
        self.directory_view(scope).is_some_and(|v| v.enabled)
    }

    pub fn directory_mode_in(&self, group: Option<GroupId>, scope: DirectoryScope) -> bool {
        self.directories.mode_in(group, scope)
    }

    pub fn directory_label(
        &self,
        group: Option<GroupId>,
        scope: DirectoryScope,
        id: WorktreeId,
    ) -> Option<&str> {
        self.directory_view(scope)?
            .label_for(id, self.directory_mode_in(group, scope))
    }

    /// Return no selection for a mix of visible formats. A single parent
    /// with many children has no top-level folders of its own to vote on.
    pub fn group_directory_selection(&self, group: &GroupView) -> Option<bool> {
        let scope = DirectoryScope::Group(group.id);
        let top = self.directory_view(scope);
        let mut choice = top.filter(|v| v.has_folders()).map(|v| v.enabled);
        for &parent in &group.members {
            let children = DirectoryScope::Parent(parent);
            if self
                .directory_view(children)
                .is_none_or(|v| !v.has_folders())
            {
                continue;
            }
            let current = self.directory_mode_in(group.id, children);
            if choice.is_some_and(|c| c != current) {
                return None;
            }
            choice = Some(current);
        }
        Some(choice.unwrap_or_else(|| self.directory_mode(scope)))
    }

    pub fn group_folder(&self, group: Option<GroupId>, member: WorktreeId) -> Option<&str> {
        let view = self.directory_view(DirectoryScope::Group(group))?;
        Some(&view.nodes[view.folder(member)?].key)
    }

    pub fn repository_note(&self, id: WorktreeId) -> Option<&Arc<str>> {
        self.repository_notes.get(&id)
    }

    /// Only acknowledge the save once it has been applied in registry event order.
    /// Changing a note must not reload the board, scan for nested repos or run Git.
    pub fn save_repository_note(
        &self,
        target: WorktreeTarget,
        note: String,
    ) -> Receiver<Result<(), String>> {
        let (reply, saved) = async_channel::bounded(1);
        self.runtime.store(move |db| {
            let result = db
                .set_repository_note(&target, &note)
                .map_err(|e| e.to_string());
            Ok(Event::RepositoryNoteSaved {
                target,
                note,
                result,
                reply,
            })
        });
        saved
    }

    pub fn dispatch(&mut self, action: Action) {
        if self.browse.locating.is_some() && action.cancels_commit_location() {
            self.cancel_commit_location();
        }
        match action {
            Action::Daily(action) => self.dispatch_daily(action),
            Action::Stash(action) => self.dispatch_stash(*action),
            Action::CherryPick(action) => self.dispatch_cherry_pick(*action),
            Action::RepoOp(action) => {
                if let RepoOpAction::AddRemote { target, .. }
                | RepoOpAction::EditRemote { target, .. }
                | RepoOpAction::SetRemoteUrl { target, .. }
                | RepoOpAction::RemoveRemote { target, .. } = action.as_ref()
                {
                    let ids = self.related_worktrees(target);
                    for id in ids {
                        if let Some(rec) = self.auto_fetch_records.get_mut(&id) {
                            rec.has_no_remotes = false;
                            rec.consecutive_failures = 0;
                            rec.next_allowed_at = Instant::now();
                        }
                    }
                }
                self.dispatch_repo_op(*action);
            }
            Action::Shelf(action) => self.dispatch_shelf(*action),
            Action::Select(id) if self.selected == Some(id) && self.active_repo_unavailable() => {
                self.recheck_unavailable(id);
            }
            Action::Select(id) => self.select(Some(id), false),
            Action::SelectLinkedWorktree(path) => self.select_linked_worktree(path),
            Action::ShowPanel(p) => {
                if self.panel != p {
                    self.cancel_review();
                    self.cancel_cherry_pick_preview();
                    self.cancel_repo_op_preview();
                    if self.panel == Panel::Commit {
                        self.daily.suspend_diff();
                    }
                    if self.panel == Panel::Stash {
                        self.stashes.suspend_reads();
                        self.shelves.suspend_reads();
                    }
                }
                if p != Panel::ProjectFiles {
                    if self.panel == Panel::ProjectFiles {
                        self.activate_project_file(None);
                    }
                    self.file_search = FileSearch::default();
                }
                self.panel = p;
                if self.active_repo_unavailable() {
                    if let Some(id) = self.selected {
                        self.recheck_unavailable(id);
                    }
                    return;
                }
                match p {
                    Panel::ProjectFiles => {
                        self.resume_project_file();
                        self.refresh_tree_silently();
                    }
                    // A rapid return can join the same checkout's foreground
                    // read. Explicit reloads and writes still start fresh reads.
                    Panel::Commit
                        if self.daily.refreshing_commit_panel()
                            || (self.repo_ops.merge_status.is_some()
                                && self.daily.changes_loading) => {}
                    Panel::Commit => self.load_working_changes(),
                    Panel::Repositories => {}
                    // A list prefetched before selecting a linked checkout can
                    // predate its creation. Always promote these reads on entry.
                    Panel::Worktrees => self.load_worktrees(true),
                    Panel::Stash => {
                        self.load_stashes();
                        self.load_shelves();
                    }
                }
            }
            Action::ToggleGroup(id) => {
                let mut next_expanded = None;
                let mut to_refresh = Vec::new();
                if let Some(group) = self.groups.iter_mut().find(|g| g.id == id) {
                    group.expanded = !group.expanded;
                    next_expanded = Some(group.expanded);
                    if group.expanded {
                        for &member in &group.members {
                            to_refresh.push(member);
                            if let Some(nested) = self.nested.get(&member)
                                && nested.expanded
                            {
                                to_refresh.extend(nested.children.iter().copied());
                            }
                        }
                    }
                }
                if let Some(expanded) = next_expanded {
                    if self.auto_fetch.scope
                        == crate::i18n::AutoFetchScope::ActiveAndVisibleTopLevel
                    {
                        self.rebuild_auto_fetch_scope();
                    }
                    self.bump_board_version();
                    self.runtime.store(move |db| {
                        db.set_group_expanded(id, expanded)
                            .map_err(|e| e.to_string())?;
                        Ok(Event::Noop)
                    });
                    for repo_id in to_refresh {
                        if !self.item_visible(DirectoryScope::Group(id), repo_id) {
                            continue;
                        }
                        if self
                            .repo(repo_id)
                            .is_some_and(|r| r.stale || !r.has_status())
                        {
                            self.start_status_if_changed(repo_id);
                        }
                        if Some(repo_id) != self.selected
                            && self
                                .repo(repo_id)
                                .is_some_and(|r| r.dirty_stale || r.local_changes.is_none())
                        {
                            self.start_dirty_check(repo_id);
                        }
                    }
                    // Trigger deferred automatic nested-repo scan for newly visible top-level members.
                    if expanded {
                        let nested_children: BTreeSet<WorktreeId> = self
                            .nested
                            .values()
                            .flat_map(|v| v.children.iter().copied())
                            .collect();
                        let candidates: Vec<WorktreeTarget> = self
                            .groups
                            .iter()
                            .find(|g| g.id == id)
                            .into_iter()
                            .flat_map(|g| g.members.iter().copied())
                            .filter(|member| !nested_children.contains(member))
                            .filter_map(|member| self.repo(member).map(|r| r.target.clone()))
                            .collect();
                        for target in candidates {
                            if self
                                .scanned_nested
                                .insert((target.id, target.path_revision))
                            {
                                self.start_nested_scan(target, false);
                            }
                        }
                    }
                } else {
                    self.edit_catalog(move |db| db.toggle_group_expanded(id));
                }
            }
            Action::RefreshRepo(id) => self.start_fetch(id),
            Action::FetchRepo(id) => self.start_fetch_all(id),
            Action::FetchAllRepositories => {
                if self.can_fetch_all_repositories() {
                    // Registrations are unique even if a worktree belongs to several groups.
                    let ids = self.repos.iter().map(|row| row.target.id).collect();
                    self.start_batch_fetch(status::BatchScope::All, ids);
                }
            }
            Action::RefreshGroup(id) => {
                if let Some(group) = self.groups.iter().find(|g| g.id == id) {
                    let label = if id.is_none() {
                        tr!(UNGROUPED).to_owned()
                    } else {
                        group.name.clone()
                    };
                    let mut ids = Vec::with_capacity(group.members.len());
                    for &member in &group.members {
                        ids.push(member);
                        if let Some(nested) = self.nested.get(&member) {
                            ids.extend(nested.children.iter().copied());
                        }
                    }
                    self.start_batch_fetch(status::BatchScope::Named(label), ids);
                }
            }
            Action::CancelBatchFetch => self.cancel_batch_fetch(),
            Action::RefreshActive => self.refresh_active_view(),
            Action::ConfigureAutoFetch(config) => self.configure_auto_fetch(config),
            Action::AutoFetchTick {
                reset_stale_backoff,
            } => self.auto_fetch_tick(reset_stale_backoff),
            Action::Reload => {
                for rec in self.auto_fetch_records.values_mut() {
                    rec.has_no_remotes = false;
                }
                self.runtime.store(|db| {
                    Ok(Event::Board {
                        board: db.board().map_err(|e| e.to_string())?,
                        reload: true,
                        notice: None,
                    })
                });
            }
            Action::CreateGroup(name) => {
                self.edit_catalog(move |db| db.create_group(&name).map(|_| ()))
            }
            Action::RenameGroup { id, name } => {
                self.edit_catalog(move |db| db.rename_group(id, &name))
            }
            Action::DeleteGroup(id) => self.edit_catalog(move |db| db.delete_group(id)),
            Action::DeleteGroupWithRepos(id) => {
                let (_, affected) = self.removal_impact_for_group(Some(id));
                if affected.iter().any(|repo_id| self.writing(*repo_id)) {
                    self.message = Some(
                        tr!(WORKSPACE_REPOSITORY_GROUP_RUNNING_GIT_OPERATION_TRY_AGAIN).to_owned(),
                    );
                    return;
                }
                self.edit_catalog(move |db| db.delete_group_with_repos(id).map(|_| ()));
            }
            Action::ClearGroup(group) => {
                let (_, affected) = self.removal_impact_for_group(group);
                if affected.iter().any(|repo_id| self.writing(*repo_id)) {
                    self.message = Some(
                        tr!(WORKSPACE_REPOSITORY_GROUP_RUNNING_GIT_OPERATION_TRY_AGAIN).to_owned(),
                    );
                    return;
                }
                self.edit_catalog(move |db| db.clear_group(group).map(|_| ()));
            }
            Action::AddRepo { path, group } => self.add_repository(path, group, String::new()),
            Action::AddRepos { paths, group } => {
                self.folder_scan = None;
                if paths.is_empty() {
                    return;
                }
                let scan_pool = self.runtime.scan.clone();
                let serial = self.next_id();
                self.container_request = serial;
                let current = self.container_read.start();
                let events = self.runtime.events_sender();
                let store = self.runtime.store_handle();
                self.runtime.status.execute(move || {
                    let mut roots = BTreeSet::new();
                    let mut non_git_dirs = Vec::new();
                    let mut enclosing = None;
                    let single = paths.len() == 1;
                    let mut skipped = 0usize;
                    let mut first_error = None;
                    for path in paths {
                        let file = path.is_file();
                        let candidate = if file {
                            path.parent().map(PathBuf::from).unwrap_or(path)
                        } else {
                            path
                        };
                        match git::discover(&candidate) {
                            Ok(root) => {
                                // Git walks up to the enclosing repository even when
                                // the user explicitly dropped a container below it.
                                if single
                                    && !file
                                    && let Ok(dir) = std::fs::canonicalize(&candidate)
                                    && dir != root
                                    && dir.starts_with(&root)
                                    && dir.is_dir()
                                    && !dir.join(".git").exists()
                                {
                                    enclosing = Some(root);
                                    non_git_dirs.push(dir);
                                } else {
                                    roots.insert(root);
                                }
                            }
                            Err(err) => {
                                if candidate.is_dir() {
                                    non_git_dirs.push(candidate);
                                }
                                skipped += 1;
                                if first_error.is_none() {
                                    first_error = Some(err);
                                }
                            }
                        }
                    }
                    if roots.is_empty() {
                        if let Some(container) = non_git_dirs.into_iter().next() {
                            let _ = events.try_send(Update(Event::ContainerScanning(serial)));
                            scan_pool.run(move || {
                                if !current() {
                                    return Event::Noop;
                                }
                                let result = crate::nested::scan_for_import(
                                    &container,
                                    crate::nested::ScanMode::Quick,
                                    &BTreeSet::new(),
                                    |_| current(),
                                );
                                if !current() {
                                    return Event::Noop;
                                }
                                Event::ContainerScan {
                                    serial,
                                    container,
                                    enclosing,
                                    group,
                                    outcome: result,
                                }
                            });
                            return;
                        }
                        let err_msg = first_error.unwrap_or_else(|| {
                            tr!(WORKSPACE_DROPPED_PATH_NOT_VALID_GIT_REPOSITORY).to_owned()
                        });
                        store.run(move |_| Err(err_msg));
                        return;
                    }
                    let roots_vec: Vec<PathBuf> = roots.into_iter().collect();
                    let root_count = roots_vec.len();
                    store.run(move |db| {
                        db.register_batch(&roots_vec, group)
                            .map_err(|e| e.to_string())?;
                        let _ = db.set_group_expanded(group, true);
                        let notice = (skipped > 0).then(|| {
                            tr_format!(
                                WorkspaceAddedRepositoriesSkippedNonGitItem,
                                root_count,
                                skipped
                            )
                        });
                        Ok(Event::Board {
                            board: db.board().map_err(|e| e.to_string())?,
                            reload: false,
                            notice,
                        })
                    });
                });
            }
            Action::RepairRepo { id, .. } | Action::RemoveRepo(id) if self.writing(id) => {
                self.message =
                    Some(tr!(WORKSPACE_WAIT_GIT_OPERATION_FINISH_BEFORE_CHANGING_WORKTREE).into());
            }
            Action::RepairRepo { id, path } => {
                let store = self.runtime.store_handle();
                self.runtime
                    .status
                    .execute(move || match git::discover(&path) {
                        Ok(root) => store.run(move |db| {
                            db.repair_path(id, &root).map_err(|e| e.to_string())?;
                            Ok(Event::Board {
                                board: db.board().map_err(|e| e.to_string())?,
                                reload: false,
                                notice: None,
                            })
                        }),
                        Err(err) => store.run(move |_| Err(err)),
                    });
            }
            Action::RemoveRepo(id) => self.edit_catalog(move |db| db.unregister(id)),
            Action::RemoveRepoWithNested { id, remove_nested } => {
                let (_, affected) = self.removal_impact_for_repo(id, remove_nested);
                if affected.iter().any(|repo_id| self.writing(*repo_id)) {
                    self.message = Some(
                        tr!(WORKSPACE_REPOSITORY_OR_ONE_ITS_NESTED_REPOSITORIES_RUNNING).to_owned(),
                    );
                    return;
                }
                self.edit_catalog(move |db| {
                    db.unregister_with_nested(id, remove_nested).map(|_| ())
                });
            }
            Action::AddMember { id, group } => {
                self.edit_catalog(move |db| db.add_member(id, group))
            }
            Action::RemoveMember { id, group } => {
                self.edit_catalog(move |db| db.remove_member(id, group))
            }
            Action::MoveMember { id, from, to } => {
                self.edit_catalog(move |db| db.move_member(id, from, to))
            }
            Action::SelectCommit(oid) => {
                self.browse.walk_return = None;
                self.browse.wanted = None;
                self.select_commit(&oid)
            }
            Action::SelectCommits {
                oids,
                primary,
                anchor,
            } => {
                self.browse.walk_return = None;
                self.browse.wanted = None;
                self.select_commits(&oids, primary.as_deref(), anchor.as_deref())
            }
            Action::SetFirstParent(value) => self.set_first_parent(value),
            Action::SetBranchFilter(filter) => {
                if self.branch_filter != filter {
                    self.browse.walk_return = None;
                    self.browse.wanted = None;
                    self.browse.offset = 0;
                    self.branch_filter = filter;
                    self.history_limit = crate::history::RECENT_LIMIT;
                    self.load_history();
                }
            }
            Action::SetShowChangesToParents(show) => self.set_show_changes_to_parents(show),
            Action::RetryHistory => {
                if self.active_repo_unavailable()
                    && let Some(id) = self.selected
                {
                    self.recheck_unavailable(id);
                } else if self.history_failed && !self.history_loading {
                    self.load_history();
                }
            }
            Action::LoadNewerHistory => {
                if self.browse.offset != 0 && !self.history_loading {
                    self.load_history_window(true);
                }
            }
            Action::LoadMoreHistory => {
                self.history_limit = self
                    .history_limit
                    .saturating_add(crate::history::RECENT_LIMIT);
                self.load_history();
            }
            Action::SelectFile(path) => self.select_file(&path),
            Action::SelectParentFile { parent_oid, path } => {
                self.select_parent_file(&parent_oid, &path);
            }
            Action::CloseDiff => self.close_diff(),
            Action::SetDiffFullContext(full) => {
                if self.diff_full_context != full {
                    self.diff_full_context = full;
                    if let Some(path) = self.selected_file.clone() {
                        if let Some(parent_oid) = self.selected_file_parent.clone() {
                            self.select_parent_file(&parent_oid, &path);
                        } else {
                            self.select_file(&path);
                        }
                    }
                }
            }
            Action::SetDiffIgnoreWhitespace(ignore) => {
                let changed = self.diff_ignore_whitespace != ignore
                    || self.daily.diff_ignore_whitespace != ignore
                    || self.stashes.diff_ignore_whitespace != ignore;
                self.diff_ignore_whitespace = ignore;
                self.daily.diff_ignore_whitespace = ignore;
                self.stashes.diff_ignore_whitespace = ignore;
                if changed {
                    if let Some(path) = self.selected_file.clone() {
                        if let Some(parent_oid) = self.selected_file_parent.clone() {
                            self.select_parent_file(&parent_oid, &path);
                        } else {
                            self.select_file(&path);
                        }
                    }
                    if self.panel == Panel::Commit {
                        if let (Some(snapshot), Some((side, path))) =
                            (self.daily.changes.clone(), self.daily.selection.clone())
                        {
                            self.open_change(snapshot, side, path);
                        }
                    } else {
                        self.daily.diff = None;
                    }
                    if self.panel == Panel::Stash {
                        if let (Some(entry), Some(file)) = (
                            self.stashes.selected.clone(),
                            self.stashes.selected_file.clone(),
                        ) {
                            self.open_stash_file(entry, file);
                        }
                    } else {
                        self.stashes.diff = None;
                    }
                }
            }
            Action::ToggleDir(path) => self.toggle_dir(&path),
            Action::ExpandProjectDir(path) => self.expand_project_dir(&path),
            Action::ReloadProjectTree => self.refresh_tree_silently(),
            Action::CollapseAllProjectDirs => self.collapse_all_dirs(),
            Action::PreviewProjectFile(path) => {
                self.open_project_file(path, details::OpenMode::Preview)
            }
            Action::OpenProjectFile(path) => self.open_project_file(path, details::OpenMode::Edit),
            Action::ReloadProjectFile(path) => {
                self.open_project_file(path, details::OpenMode::Reload)
            }
            Action::SetProjectFileEncoding { path, encoding } => {
                self.project_file_encodings.insert(path.clone(), encoding);
                self.open_project_file(path, details::OpenMode::Reload);
            }
            Action::LoadProjectFileBlame(path) => self.load_project_file_blame(path),
            Action::ActivateProjectFile(path) => self.activate_project_file(path),
            Action::CloseProjectFile(path) => self.close_project_file(&path),
            Action::SaveProjectFile { .. }
            | Action::CreateProjectFile(_)
            | Action::CreateProjectDir(_)
            | Action::RenameProjectEntry { .. }
            | Action::DeleteProjectEntry(_)
                if self.active_repo_unavailable() =>
            {
                self.message =
                    Some(tr!(GROUP_STATUS_CANNOT_OPEN_WORKTREE_CHECK_ITS_PATH_PERMISSIONS).into());
            }
            Action::SaveProjectFile { path, content } => self.save_project_file(path, content),
            Action::CreateProjectFile(path) => self.create_project_file(path),
            Action::CreateProjectDir(path) => self.create_project_dir(path),
            Action::RenameProjectEntry { from, to } => self.rename_project_entry(from, to),
            Action::DeleteProjectEntry(path) => self.delete_project_entry(path),
            Action::ToggleNested(parent) => {
                if self.toggle_nested_outline(parent)
                    && let Some(entry) = self.nested.get(&parent)
                {
                    let ids = entry
                        .children
                        .iter()
                        .copied()
                        .filter(|id| self.item_visible(DirectoryScope::Parent(parent), *id))
                        .collect::<Vec<_>>();
                    self.check_visible_directories(&ids);
                }
            }
            Action::ScanNested(parent) => {
                if let Some(target) = self.repo(parent).map(|r| r.target.clone()) {
                    self.dismissed_nested.remove(&parent);
                    self.discovered_nested.remove(&parent);
                    self.scanning_nested.insert(parent);
                    self.bump_board_version();
                    self.edit_catalog(move |db| db.clear_dismissed_nested(parent));
                    self.start_nested_scan(target, true);
                }
            }
            Action::AdoptNested {
                parent,
                paths,
                mode,
            } => {
                if let Some(scope) = self.repo(parent).map(|r| r.target.clone()) {
                    let owner = self.scan_owner(parent, None);
                    if let Some(target) = self.repo(owner).map(|r| r.target.clone()) {
                        self.adopt_scanned(target, scope, paths, mode);
                    }
                }
            }
            Action::DismissNested { parent, paths } => {
                self.discovered_nested.remove(&parent);
                self.bump_board_version();
                if !paths.is_empty() {
                    self.edit_catalog(move |db| db.dismiss_nested_paths(parent, &paths));
                }
            }
            Action::DetachNested { parent, child } => {
                let parent = self
                    .directories
                    .source
                    .get(&(parent, child))
                    .copied()
                    .unwrap_or(parent);
                self.edit_catalog(move |db| db.detach_nested_repo(parent, child));
            }
            Action::RefreshWithNested(parent) => {
                let label = self
                    .repo(parent)
                    .map(|r| r.name.clone())
                    .unwrap_or_else(|| tr!(WORKSPACE_SUB_REPOS).to_owned());
                let mut ids = vec![parent];
                if let Some(nested) = self.nested.get(&parent) {
                    ids.extend(nested.children.iter().copied());
                }
                self.start_batch_fetch(status::BatchScope::Named(label), ids);
            }
            Action::ImportContainerRepos {
                paths,
                new_group_name,
                group,
            } => {
                self.container_discovery = None;
                if paths.is_empty() {
                    return;
                }
                let store = self.runtime.store_handle();
                self.runtime.status.execute(move || {
                    let roots = discover_unique_roots(&paths);
                    if roots.is_empty() {
                        store.run(|_| {
                            Err(tr!(WORKSPACE_NO_VALID_GIT_REPOSITORIES_IMPORT).to_owned())
                        });
                        return;
                    }
                    store.run(move |db| {
                        let target_group = if let Some(name) = new_group_name {
                            Some(db.create_group(&name).map_err(|e| e.to_string())?)
                        } else {
                            group
                        };
                        db.register_batch(&roots, target_group)
                            .map_err(|e| e.to_string())?;
                        let _ = db.set_group_expanded(target_group, true);
                        Ok(Event::Board {
                            board: db.board().map_err(|e| e.to_string())?,
                            reload: false,
                            notice: None,
                        })
                    });
                });
            }
            Action::ImportContainerByFolder { container, paths } => {
                self.container_discovery = None;
                if paths.is_empty() {
                    return;
                }
                let store = self.runtime.store_handle();
                self.runtime.status.execute(move || {
                    let Ok(container) = std::fs::canonicalize(&container) else {
                        store.run(|_| Err(tr!(NESTED_RESCAN_CHANGED).to_owned()));
                        return;
                    };
                    let roots = match containers::verified_roots(&container, paths) {
                        Ok(roots) => roots,
                        Err(err) => {
                            store.run(move |_| Err(err));
                            return;
                        }
                    };
                    let name = container_name(&container);
                    store.run(move |db| {
                        db.register_container(&container, &name, &roots)
                            .map_err(|e| e.to_string())?;
                        Ok(Event::Board {
                            board: db.board().map_err(|e| e.to_string())?,
                            reload: false,
                            notice: None,
                        })
                    });
                });
            }
            Action::SyncContainer(group) => self.scan_folder(group),
            Action::CancelContainerScan(group) => {
                if self.scanning_folder(group) {
                    self.folder_scan = None;
                    self.message = None;
                }
            }
            Action::ApplyFolderChanges { review, paths } => {
                self.apply_folder_changes(review, paths)
            }
            Action::SetDirectoryMode(scope, enabled) => self.set_directory_mode(scope, enabled),
            Action::SetMemberDirectoryMode {
                group,
                parent,
                enabled,
            } => self.set_member_directory_mode(group, parent, enabled),
            Action::SetDirectoryExpanded(scope, folder, expand) => {
                self.set_directory_expanded(scope, folder, expand)
            }
            Action::ClearContainerDiscovery => {
                self.container_read.cancel();
                self.container_request = 0;
                self.container_discovery = None;
            }
            Action::ScanUnscannedDirty => {
                let ids: Vec<WorktreeId> = self
                    .repos
                    .iter()
                    .filter(|r| Some(r.target.id) != self.selected && r.is_dirty_unscanned())
                    .map(|r| r.target.id)
                    .collect();
                self.enqueue_background_dirty(ids, true);
            }
            Action::ClearMessage => self.clear_daily_message(),
        }
    }

    /// Which worktree can have new board status after this update? A clean
    /// result may complete a refresh without changing any visible counters.
    pub fn status_update_target(&self, update: &Update) -> Option<WorktreeId> {
        let target = match &update.0 {
            Event::Status { snapshot, .. } => &snapshot.worktree,
            Event::StatusUnchanged { target }
            | Event::BranchCounts { target, .. }
            | Event::DirtyCount {
                target,
                result: Ok(_),
            } => target,
            Event::Daily(event) => match event.as_ref() {
                daily::DailyEvent::Changes(tag, Ok((snapshot, _)))
                    if *tag == self.daily.changes_request =>
                {
                    &snapshot.worktree
                }
                _ => return None,
            },
            _ => return None,
        };
        self.repo(target.id)
            .filter(|row| row.target == *target)
            .map(|_| target.id)
    }

    /// Cache-only results must not trigger a full desktop view sync or repaint.
    pub fn apply_to_view(&mut self, update: Update) -> bool {
        // Background confirmations can complete a scan or release an ordering
        // hold. Always apply them, but refresh panels only for visible changes.
        if update.background_row(self.selected)
            || matches!(
                &update.0,
                Event::DirtyCount { result: Err(_), .. }
                    | Event::Fetched { silent: true, .. }
                    | Event::FetchedAll { silent: true, .. }
                    | Event::FetchTime { .. }
                    | Event::BranchCounts { .. }
            )
        {
            let version = self.board_version;
            self.apply(update);
            return self.board_version != version;
        }
        let visible = match &update.0 {
            Event::Neighbors(..) | Event::Noop | Event::DirectorySaved { error: None, .. } => false,
            Event::NestedScan {
                manual: false,
                outcome,
                ..
            } => !outcome.repos.is_empty(),
            Event::RefProbe(id, initial, _) => !initial && *id == self.refresh.request,
            Event::ProjectIgnores(tag, _) => *tag == self.project_status_request,
            Event::Changes(t, _) => *t == self.changes_request,
            Event::CommitRefs(t, _) => *t == self.commit_refs_request,
            Event::History(t, _) | Event::RecoveryHistory(t, _) => *t == self.history_request,
            Event::Patch(t, _) => *t == self.patch_request,
            _ => true,
        };
        self.apply(update);
        visible
    }

    pub fn apply(&mut self, update: Update) {
        let row_update = matches!(
            &update.0,
            Event::Status { .. }
                | Event::StatusUnchanged { .. }
                | Event::DirtyCount { .. }
                | Event::BranchCounts { .. }
                | Event::NestedScan { manual: false, .. }
        );
        if row_update {
            self.row_reads.completed(&update.0);
        }
        self.apply_event(update.0);
        if row_update {
            self.pump_row_reads();
        }
    }

    fn apply_event(&mut self, event: Event) {
        match event {
            Event::BatchChecked(checked) => self.apply_batch_check(*checked),
            Event::RefProbe(id, initial, stamp) => self.finish_refresh_probe(id, initial, stamp),
            Event::Daily(event) => self.apply_daily(*event),
            Event::Stash(event) => self.apply_stash(*event),
            Event::CherryPick(event) => self.apply_cherry_pick(*event),
            Event::RepoOp(event) => self.apply_repo_op(*event),
            Event::Shelf(event) => self.apply_shelf(*event),
            Event::Board {
                board,
                reload,
                notice,
            } => {
                self.apply_board(board, reload);
                if notice.is_some() {
                    self.message = notice;
                }
            }
            Event::RepositoryNoteSaved {
                target,
                note,
                result,
                reply,
            } => {
                if result.is_ok() && self.repo(target.id).is_some_and(|row| row.target == target) {
                    let note = note.trim();
                    if note.is_empty() {
                        self.repository_notes.remove(&target.id);
                    } else {
                        self.repository_notes.insert(target.id, Arc::from(note));
                    }
                }
                let _ = reply.try_send(result);
            }
            Event::Error(message) => {
                self.ready = true;
                self.message = Some(message);
            }
            Event::Status {
                snapshot,
                common,
                stamp,
                linked_worktree_count,
                limited,
                summary,
            } => self.apply_status(
                snapshot,
                common,
                stamp,
                linked_worktree_count,
                limited,
                summary,
            ),
            Event::ActiveLinkedStatus {
                request,
                target,
                snapshot,
            } => self.apply_active_linked_status(request, target, snapshot),
            Event::StatusUnchanged { target } => self.apply_status_unchanged(target),
            Event::BranchCounts {
                target,
                request,
                summary,
            } => self.apply_branch_counts(target, request, summary),
            Event::DirtyCount { target, result } => self.apply_dirty_count(target, result),
            Event::Noop => {}
            Event::Fetched {
                before,
                common,
                result,
                at,
                silent,
            } => self.apply_fetch(before, common, result, at, silent),
            Event::FetchedAll {
                before,
                common,
                result,
                at,
                silent,
            } => self.apply_fetch_all(before, common, result, at, silent),
            Event::FetchCancelled { target } => self.apply_fetch_cancelled(target),
            Event::FetchTime {
                target,
                config,
                tracking,
                at,
                comparison,
            } => self.apply_time(target, config, tracking, at, comparison),
            Event::History(tag, data) if tag == self.history_request => self.apply_history(data),
            Event::History(tag, data) => self.browse.finish_press(tag, data),
            Event::RecoveryHistory(tag, page) => self.finish_recovery_history(tag, page),
            Event::Changes(tag, data) if tag == self.changes_request => self.apply_changes(data),
            Event::Neighbors(tag, data) => self.apply_neighbors(tag, data),
            Event::CommitRefs(tag, data) if tag == self.commit_refs_request => {
                self.apply_commit_refs(data)
            }
            Event::Patch(tag, data) if tag == self.patch_request => {
                self.diff_loading = false;
                let key = self.browse.pending_patch.take();
                self.diff = match data {
                    Ok(text) => {
                        let patch: Arc<crate::diff_encoding::DiffText> = text.into();
                        if let Some(key) = key {
                            self.browse.patches.put(key, &patch);
                        }
                        self.diff_error = None;
                        Some(patch)
                    }
                    Err(e) => {
                        self.diff_error = Some(e);
                        None
                    }
                };
            }
            Event::Directory(tag, path, data) if self.dir_requests.get(&path) == Some(&tag) => {
                self.apply_directory(path, data)
            }
            Event::TreeFailed(tag, error) if self.dir_requests.get(Path::new("")) == Some(&tag) => {
                self.dir_requests.retain(|_, id| *id != tag);
                self.tree_loading = !self.dir_requests.is_empty();
                self.message = Some(error);
            }
            Event::TreeBatch(tag, batch) => self.apply_tree_batch(tag, *batch),
            Event::FileSearch(update) => self.apply_file_search(update),
            Event::ProjectIgnores(tag, batch) => self.apply_project_ignores(tag, *batch),
            Event::ProjectGitStatus(tag, map) if tag == self.project_status_request => {
                self.project_git_status = map;
            }
            Event::ProjectFileLoaded {
                request,
                path,
                result,
            } if self
                .project_file_requests
                .get(&path)
                .is_some_and(|(tag, _)| *tag == request) =>
            {
                self.apply_project_file_loaded(path, result);
            }
            Event::ProjectFileBlameLoaded {
                request,
                path,
                result,
            } if self.project_blame_requests.get(&path) == Some(&request) => {
                self.apply_project_file_blame_loaded(path, result);
            }
            Event::ProjectFileGutterLoaded {
                request,
                path,
                gutter,
            } if self
                .project_gutter_requests
                .get(&path)
                .is_some_and(|(id, _)| *id == request) =>
            {
                self.project_gutter_requests.remove(&path);
                if let Some(entry) = self.open_project_files.iter_mut().find(|f| f.path == path) {
                    entry.gutter_diff = Arc::new(gutter);
                }
            }
            Event::ProjectFileMutated { target, result } => {
                self.apply_project_file_mutated(target, result);
            }
            Event::ProjectFilesSaved {
                target,
                saved,
                result,
                reply,
            } => {
                self.apply_project_files_saved(target, saved, &result);
                let _ = reply.try_send(result);
            }
            Event::NestedImported { count, result } => {
                self.pending_nested_imports = self.pending_nested_imports.saturating_sub(count);
                match result {
                    Ok(board) => self.apply_board(board, false),
                    Err(error) => self.message = Some(error),
                }
            }
            Event::NestedScan {
                target,
                outcome,
                manual,
            } => self.apply_nested_scan(target, outcome, manual),
            Event::DirectoryReady { catalog, views } => {
                if self.catalog_version == catalog {
                    self.finish_directories(views);
                }
            }
            Event::DirectorySaved {
                edit: key,
                serial,
                error,
            } => {
                if self
                    .pending_directories
                    .get(&key)
                    .is_some_and(|(n, _)| *n == serial)
                {
                    self.pending_directories.remove(&key);
                    if let Some(error) = error {
                        self.message = Some(error);
                    }
                }
            }
            Event::ContainerScanning(serial) if self.container_request == serial => {
                self.message = Some(tr!(WORKSPACE_SCANNING_FOLDER_GIT_REPOSITORIES_ACTION).into());
            }
            Event::FolderScanned { serial, result } => self.finish_folder_scan(serial, result),
            Event::ContainerScan {
                serial,
                enclosing,
                container,
                group,
                outcome,
            } if self.container_request == serial => {
                self.container_read.cancel();
                match outcome {
                    Ok(outcome) => self.apply_container_scan(container, group, enclosing, outcome),
                    Err(err) => self.message = Some(err),
                }
            }
            _ => {} // The selected worktree, commit, file or directory changed in the meantime.
        }
    }

    fn apply_board(&mut self, board: RegistryBoard, reload: bool) {
        self.worktrees_by_common.take();
        self.catalog_version = self.catalog_version.wrapping_add(1);
        self.ready = true;
        self.repository_notes = board.notes;
        self.group_containers = board.containers;
        let previous = self.owner_target();
        let mut old: BTreeMap<_, _> = std::mem::take(&mut self.repos)
            .into_iter()
            .map(|r| (r.target.id, r))
            .collect();
        let mut reads = Vec::new();
        self.repos = board
            .worktrees
            .into_iter()
            .map(|target| {
                if let Some(row) = old.remove(&target.id).filter(|r| r.target == target) {
                    if reload {
                        reads.push(target.id);
                    }
                    row
                } else {
                    reads.push(target.id);
                    RepoRow::new(target)
                }
            })
            .collect();
        self.row_reads.retain(&self.repos);
        self.writes.retain(|id, record| {
            self.repos
                .binary_search_by_key(id, |r| r.target.id)
                .ok()
                .is_some_and(|i| {
                    self.repos[i].target == record.target
                        || self.active_linked.as_ref().is_some_and(|linked| {
                            linked.owner_id == *id && linked.target == record.target
                        })
                })
        });
        if let Some(tracker) = &mut self.batch_fetch {
            tracker
                .pending
                .retain(|id| self.repos.binary_search_by_key(id, |r| r.target.id).is_ok());
            if tracker.pending.is_empty() {
                self.batch_fetch = None;
            }
        }
        let mut assigned = BTreeSet::new();
        self.groups = board
            .groups
            .into_iter()
            .map(|g| {
                assigned.extend(g.members.iter().copied());
                GroupView {
                    id: Some(g.id),
                    name: g.name,
                    expanded: g.expanded,
                    members: g.members,
                }
            })
            .collect();
        let nested_children: BTreeSet<_> = board
            .nested
            .values()
            .flat_map(|e| e.children.iter().copied())
            .collect();
        self.directories = board.directories;
        // An earlier catalog load may arrive between a click and the store's
        // acknowledgement. Never flash back to the previous view in that gap.
        for (edit, (_, enabled)) in &self.pending_directories {
            self.directories.apply(edit, *enabled);
        }
        if let Some(projected) = self.directories.projected.take() {
            self.registered_nested = Some(board.nested);
            self.nested = projected;
        } else {
            self.registered_nested = None;
            self.nested = board.nested;
        }
        self.dismissed_nested = board
            .dismissed_nested
            .into_iter()
            .map(|(parent, paths)| (parent, paths.into_iter().collect()))
            .collect();

        // Filter out already-attached or dismissed paths from pending discovery banners.
        let valid_ids: BTreeSet<WorktreeId> = self.repos.iter().map(|r| r.target.id).collect();
        self.auto_fetch_records
            .retain(|id, _| valid_ids.contains(id));
        // A repaired registration has a new path revision. Never inherit the
        // previous location's queue entries, cooldowns or missing-remote state.
        for id in &reads {
            if let Some(row) = self.repo(*id)
                && !row.has_status()
            {
                self.auto_fetch_records.remove(id);
            }
        }
        self.auto_fetch_queue.clear();
        self.auto_fetch_in_flight
            .retain(|id, _| valid_ids.contains(id));
        self.discovered_nested
            .retain(|parent, _| valid_ids.contains(parent));
        self.scanning_nested
            .retain(|parent| valid_ids.contains(parent));
        let repo_roots: BTreeMap<WorktreeId, PathBuf> = self
            .repos
            .iter()
            .map(|r| (r.target.id, r.target.root.clone()))
            .collect();
        let parent_keys: Vec<_> = self.discovered_nested.keys().copied().collect();
        for parent in parent_keys {
            let attached_roots: BTreeSet<&PathBuf> = self
                .nested
                .get(&parent)
                .into_iter()
                .flat_map(|n| n.children.iter())
                .filter_map(|child| repo_roots.get(child))
                .collect();
            let dismissed = self.dismissed_nested.get(&parent);
            if let Some(items) = self.discovered_nested.get_mut(&parent) {
                items.retain(|item| {
                    !attached_roots.contains(&item.root)
                        && !dismissed.is_some_and(|set| set.contains(&item.root))
                });
                if items.is_empty() {
                    self.discovered_nested.remove(&parent);
                }
            }
        }

        let members: Vec<_> = self
            .repos
            .iter()
            .map(|r| r.target.id)
            .filter(|id| !assigned.contains(id) && !nested_children.contains(id))
            .collect();
        if !members.is_empty() {
            self.groups.push(GroupView {
                id: None,
                name: tr!(UNGROUPED).into(),
                expanded: board.ungrouped_expanded,
                members,
            });
        }
        // A newer click may have overtaken the registry snapshot.
        if !self.pending_directories.is_empty() {
            self.prepare_directories(None);
        }
        self.rebuild_auto_fetch_scope();
        let startup = self.preferred_start.take();
        let restoring = startup.is_some();
        let id = self
            .selected
            .filter(|id| self.repo(*id).is_some())
            .or_else(|| match startup {
                Some(ids) => ids.into_iter().find(|id| self.repo(*id).is_some()),
                None if self.browse.explicit_empty => None,
                None => self.repos.first().map(|r| r.target.id),
            });
        if restoring && id.is_none() {
            // Keep refreshes from opening an unrelated row. With a brand-new
            // registry the first repository added by the user can still open.
            self.browse.explicit_empty = !self.repos.is_empty();
        }
        let target_changed = previous != id.and_then(|id| self.repo(id)).map(|r| r.target.clone());
        if target_changed {
            self.active_linked = None;
        }
        self.browse.retain_targets(&self.repos);
        self.select(id, target_changed);
        if reload && !target_changed && !self.active_repo_unavailable() {
            self.load_history();
            self.load_branches();
            self.load_cherry_pick_state();
            self.load_repo_op_states();
            if self.panel == Panel::ProjectFiles {
                self.refresh_tree_silently();
            }
            self.load_working_changes();
            self.load_stashes();
            self.load_shelves();
            self.load_worktrees(self.panel == Panel::Worktrees);
            if self.active_linked.is_some() {
                self.load_active_linked_status();
            }
        }
        let visible = self.visible_worktree_ids();
        let selected = self.selected;
        reads.sort_by_key(|&id| {
            if Some(id) == selected {
                0u8
            } else if visible.contains(&id) {
                1u8
            } else {
                2u8
            }
        });
        for id in &reads {
            self.start_status(*id);
        }
        {
            let repos = &self.repos;
            let has_repo =
                |id: &WorktreeId| repos.binary_search_by_key(id, |r| r.target.id).is_ok();
            self.background_dirty_queue.retain(has_repo);
            self.background_dirty_queued.retain(has_repo);
            self.background_dirty_in_flight.retain(|id| {
                repos
                    .binary_search_by_key(id, |r| r.target.id)
                    .ok()
                    .is_some_and(|idx| repos[idx].is_dirty_loading())
            });
        }
        // 低并发独立后台池先立即扫描展开可见仓库，折叠组/折叠子仓进入 2 并发节流滑窗自动后台补扫，
        // 既避免冷启动风暴又让所有仓库的改动数最终自动准确；当前选中仓由 `load_working_changes` 喂数。
        let mut background_reads = Vec::new();
        for id in reads {
            if Some(id) == selected {
                continue;
            }
            if visible.contains(&id) {
                self.start_dirty_check(id);
            } else if let Some(row) = self.repo_mut(id) {
                row.dirty_stale = true;
                background_reads.push(id);
            }
        }
        self.enqueue_background_dirty(background_reads, false);
        self.bump_board_version();
        // Trigger low-priority async nested scan once per visible top-level worktree revision so
        // collapsed groups never saturate the scan pool ahead of interactive drops or scans.
        let targets_to_scan: Vec<WorktreeTarget> = self
            .repos
            .iter()
            .filter(|r| !nested_children.contains(&r.target.id) && visible.contains(&r.target.id))
            .filter(|r| {
                self.scanned_nested
                    .insert((r.target.id, r.target.path_revision))
            })
            .map(|r| r.target.clone())
            .collect();
        for target in targets_to_scan {
            self.start_nested_scan(target, false);
        }
    }

    fn start_nested_scan(&mut self, target: WorktreeTarget, manual: bool) {
        if manual {
            self.run_nested_scan(target, true);
        } else {
            self.enqueue_scan(&target);
        }
    }

    fn run_nested_scan(&self, target: WorktreeTarget, manual: bool) {
        let expired = target.clone();
        self.runtime.scan.read_guarded(
            runtime::LOCAL_LIMIT,
            move |_| Event::NestedScan {
                target: expired,
                manual,
                outcome: NestedScanOutcome {
                    incomplete: true,
                    ..Default::default()
                },
            },
            move || {
                let outcome = crate::nested::scan_nested_repos(
                    &target.root,
                    DEFAULT_MAX_DEPTH,
                    DEFAULT_MAX_DIRS,
                );
                Event::NestedScan {
                    target,
                    outcome,
                    manual,
                }
            },
        );
    }

    fn apply_nested_scan(
        &mut self,
        target: WorktreeTarget,
        outcome: NestedScanOutcome,
        manual: bool,
    ) {
        if !manual && outcome.repos.is_empty() {
            return;
        }
        if manual {
            self.scanning_nested.remove(&target.id);
        }
        let Some(current) = self.repo(target.id) else {
            return;
        };
        if current.target != target {
            return;
        }
        if manual && outcome.incomplete && outcome.repos.is_empty() {
            self.message = Some(tr!(NESTED_UNREADABLE).into());
            return;
        }
        let attached_roots: BTreeSet<PathBuf> = self
            .nested
            .get(&target.id)
            .into_iter()
            .flat_map(|n| n.children.iter())
            .filter_map(|child| self.repo(*child).map(|r| r.target.root.clone()))
            .collect();
        let dismissed = self.dismissed_nested.get(&target.id);
        let fresh: Vec<DiscoveredNestedRepo> = outcome
            .repos
            .into_iter()
            .filter(|item| {
                !attached_roots.contains(&item.root)
                    && !dismissed.is_some_and(|set| set.contains(&item.root))
            })
            .collect();
        if fresh.is_empty() {
            self.discovered_nested.remove(&target.id);
            if manual {
                self.message = Some(tr!(WORKSPACE_NO_NEW_NESTED_GIT_REPOSITORIES_FOUND).to_owned());
            }
        } else {
            self.discovered_nested.insert(target.id, fresh);
        }
        self.bump_board_version();
    }

    fn apply_container_scan(
        &mut self,
        container: PathBuf,
        group: Option<GroupId>,
        enclosing: Option<PathBuf>,
        mut outcome: NestedScanOutcome,
    ) {
        if outcome.repos.is_empty() {
            if outcome.truncated {
                self.message = Some(tr!(NESTED_LIMIT).into());
            } else if outcome.incomplete {
                self.message = Some(tr!(NESTED_UNREADABLE).into());
            } else if let Some(root) = enclosing {
                self.add_repository(root, group, String::new());
            } else {
                self.message =
                    Some(tr!(WORKSPACE_NO_GIT_REPOSITORIES_FOUND_DROPPED_FOLDER).to_owned());
            }
            return;
        }
        let enclosing = enclosing
            .filter(|_| group.is_none())
            .and_then(|root| {
                self.repos
                    .iter()
                    .find(|r| r.target.root == root)
                    .map(|r| r.target.clone())
            })
            .filter(|t| self.scan_owner(t.id, None) == t.id);
        if let Some(parent) = &enclosing
            && let Some(entry) = self.nested.get(&parent.id)
        {
            let known: BTreeSet<_> = entry
                .children
                .iter()
                .filter_map(|&id| self.repo(id).map(|r| r.target.root.as_path()))
                .collect();
            outcome.repos.retain(|r| !known.contains(r.root.as_path()));
            if outcome.repos.is_empty() {
                if !entry.expanded {
                    self.dispatch(Action::ToggleNested(parent.id));
                }
                self.set_directory_mode(DirectoryScope::Parent(parent.id), true);
                self.message = Some(
                    if outcome.truncated {
                        tr!(NESTED_LIMIT)
                    } else if outcome.incomplete {
                        tr!(NESTED_UNREADABLE)
                    } else {
                        tr!(NESTED_NO_NEW)
                    }
                    .into(),
                );
                return;
            }
        }
        self.message = None;
        let folder_name = container_name(&container);
        self.container_discovery = Some(ContainerDiscovery {
            enclosing,
            container,
            folder_name,
            refresh: None,
            incomplete: outcome.incomplete,
            group,
            repos: outcome.repos,
            truncated: outcome.truncated,
        });
    }
}

fn container_name(container: &Path) -> String {
    container
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "Repositories".to_owned())
}

/// Resolves and deduplicates repository roots, parallelizing across worker threads when importing
/// large batches so discovery never blocks the single-threaded SQLite registry worker.
fn discover_unique_roots(paths: &[PathBuf]) -> Vec<PathBuf> {
    if paths.len() <= 8 {
        let mut roots = Vec::with_capacity(paths.len());
        let mut seen = BTreeSet::new();
        for path in paths {
            if let Ok(root) = git::discover(path)
                && seen.insert(root.clone())
            {
                roots.push(root);
            }
        }
        return roots;
    }

    let workers = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .clamp(2, 6)
        .min(paths.len());
    let chunk_size = paths.len().div_ceil(workers);
    let per_chunk: Vec<Vec<PathBuf>> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in paths.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                chunk
                    .iter()
                    .filter_map(|path| git::discover(path).ok())
                    .collect::<Vec<_>>()
            }));
        }
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    });
    let mut roots = Vec::with_capacity(paths.len());
    let mut seen = BTreeSet::new();
    for chunk in per_chunk {
        for root in chunk {
            if seen.insert(root.clone()) {
                roots.push(root);
            }
        }
    }
    roots
}
