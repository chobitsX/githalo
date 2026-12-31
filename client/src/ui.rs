// Shortcut hints are literals so tooltips and accessible labels agree without
// allocating a second translated string on each frame.
#[cfg(target_os = "macos")]
macro_rules! primary_key {
    () => {
        "⌘"
    };
    (shift) => {
        "⇧⌘"
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! primary_key {
    () => {
        "Ctrl+"
    };
    (shift) => {
        "Ctrl+Shift+"
    };
}

mod admin;
mod app_menu;
mod archive;
mod batch;
mod branch_compare;
mod branches;
mod change_menu;
mod cherry_pick;
mod code_editor;
mod components;
mod cross_search;
mod daily;
mod file_icons;
mod file_search;
mod file_viewer;
mod graph;
mod history;
mod hover_fade;
mod image_diff;
mod incoming_commits;
#[cfg(target_os = "linux")]
mod linux_window;
mod markdown_preview;
mod navigation;
mod navigation_paint;
mod nested;
mod operations;
mod overlay;
mod patch;
mod rebase;
mod repo_ops;
mod repo_tabs;
mod repository_note;
mod scrollbar;
mod shelf;
mod sidebar;
mod spreadsheet;
pub(crate) mod startup;
mod stash;
mod sync_review;
mod tag_locations;
mod terminal;
mod text_field;
mod toolbar;
mod updater_ui;
mod worktrees;

use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use githalo::branch_ops::{PullStrategy, RemoteOperation};
use githalo::code_style::{
    self, CodeLineHeight, CodeStyleSnapshot, DEFAULT_CODE_FONT_SIZE, DEFAULT_TAB_SIZE,
    MAX_CODE_FONT_SIZE, MIN_CODE_FONT_SIZE, normalize_code_font_size, normalize_tab_size,
};
use githalo::history::ChangedFile;
use githalo::i18n::{
    self, AppPreferences, AutoFetchInterval, AutoFetchScope, BranchClickMode,
    CommitDetailsPosition, CommitTimeFormat, DiffLayout, LanguagePreference, MarkdownViewMode,
    UpdateDownloadSource, normalize_commit_details_bottom_height, normalize_ui_scale,
};
use githalo::project_files;
use githalo::theme::{self as app_theme, ThemeMode, ThemePreference};
use githalo::workspace::{
    Action, AutoFetchConfig, DailyAction, GroupId, Panel, StashAction, Workspace, WorktreeId,
    database_path,
};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, App, ClipboardItem, Context, CursorStyle, Div, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, ListAlignment, ListState, MouseButton, Pixels, Point, Role,
    ScrollStrategy, UniformListScrollHandle, Window, WindowAppearance, actions, div, prelude::*,
    px, rems, rgb,
};

use components::*;
use daily::DailyUi;
use history::{CommitDetailsSplitDrag, HistoryDetails};
use overlay::{Dialog, MenuKind, Overlay, PendingDirtyAction, dialog_heading};
use shelf::ShelfUi;
use stash::StashUi;
use text_field::TextField;
use toolbar::PickerKind;
use worktrees::WorktreesUi;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub(super) enum StashSubTab {
    #[default]
    Stash,
    Shelf,
}

/// The file navigator shared by a comparison dialog and its full-screen view.
/// Keeping this state on the view lets the full-screen diff preserve the exact
/// file set and selection that the user was browsing in the dialog.
pub(super) struct ComparisonSidebar {
    pub(super) target: WorktreeTarget,
    pub(super) from_oid: String,
    pub(super) to_oid: String,
    pub(super) from_label: String,
    pub(super) to_label: String,
    pub(super) to_working_tree: bool,
    pub(super) files: Arc<[ChangedFile]>,
    tree: Box<githalo::history::compare_tree::CompareFileTree>,
    navigator: branch_compare::FileNavigator,
    pub(super) tab_id: u64,
    origin: branch_compare::ComparisonOrigin,
}

actions!(
    desktop,
    [
        Dismiss,
        Confirm,
        PaletteUp,
        PaletteDown,
        FocusNext,
        FocusPrevious,
        OpenCommandPalette,
        OpenTerminal,
        OpenCommit,
        TriggerPull,
        TriggerPush,
        FocusSearch,
        ToggleBranches,
        RenameSelectedBranch,
        DeleteSelectedBranch,
        SaveFile,
        CommitNow,
        CommitAndPushNow,
        LogSelectPrev,
        LogSelectNext,
        LogExtendPrev,
        LogExtendNext,
        LogSelectAll,
        SelectAllChanges,
        ChangePrev,
        ChangeNext,
        ChangeExtendPrev,
        ChangeExtendNext,
        ClearChangeSelection,
        LogCopyHashes,
        LogCopyShortHashes,
        ShowSelectedDiff,
        EditSelectedSource,
        ToggleMarkdownPreview,
        DiffCopy,
        DiffSelectAll,
        Quit
    ]
);

/// 独立状态栏悬停提示实体：鼠标滑过侧栏或工具按钮时仅局部重绘此提示条，不触发主窗口全量重绘。
struct HoveredHintBar {
    project_row: Option<(usize, PathBuf)>,
    row_owner: Option<(&'static str, usize)>,
    hint: Option<String>,
    fallback: Option<String>,
    feedback: Option<(String, gpui::Task<()>)>,
}

impl HoveredHintBar {
    fn new() -> Self {
        Self {
            project_row: None,
            row_owner: None,
            hint: None,
            fallback: None,
            feedback: None,
        }
    }

    fn set_hint(&mut self, hint: Option<String>, cx: &mut Context<Self>) {
        self.row_owner = None;
        if self.hint != hint {
            self.hint = hint;
            cx.notify();
        }
    }

    // Ignore results can arrive after the pointer stopped moving. Refresh the
    // one hovered row without requiring a leave/re-enter or invalidating the tree.
    fn sync_project_hint(&mut self, workspace: &Workspace, cx: &mut Context<Self>) {
        let Some((index, path)) = &self.project_row else {
            return;
        };
        if workspace.panel != Panel::ProjectFiles
            || workspace
                .tree
                .get(*index)
                .is_none_or(|row| row.path != *path)
        {
            self.project_row = None;
            self.set_hint(None, cx);
            return;
        }
        let text = workspace
            .project_path_ignored(path)
            .then(|| tr!(EDITOR_GIT_IGNORED));
        if text != self.hint.as_deref() {
            self.set_hint(text.map(str::to_owned), cx);
        }
    }

    fn set_fallback(&mut self, fallback: Option<String>, cx: &mut Context<Self>) {
        if self.fallback != fallback {
            // The old row may have been unmounted without a mouse-leave event.
            self.project_row = None;
            self.row_owner = None;
            self.feedback = None;
            self.hint = None;
            self.fallback = fallback;
            cx.notify();
        }
    }
}

impl Render for HoveredHintBar {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((text, _)) = &self.feedback {
            elide(text.clone())
                .id("status-copy-feedback")
                .role(Role::Status)
                .aria_label(text.clone())
                .flex_1()
                .text_color(rgb(theme().brand_text))
                .into_any_element()
        } else if let Some(hint) = &self.hint {
            div()
                .id("status-hovered-hint")
                .min_w_0()
                .flex_1()
                .text_color(rgb(theme().muted))
                .child(elide(hint.clone()))
                .into_any_element()
        } else if let Some(short) = &self.fallback {
            div()
                .id("status-path")
                .min_w_0()
                .flex_1()
                .child(elide(short.clone()))
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        }
    }
}

type PreferencesSaveCompletion = async_channel::Sender<Result<(), String>>;
struct PreferencesSaveRequest {
    // A barrier joins the existing queue without rewriting preferences.
    snapshot: Option<AppPreferences>,
    completion: Option<PreferencesSaveCompletion>,
}

static PREFS_WRITER: OnceLock<std::sync::mpsc::Sender<PreferencesSaveRequest>> = OnceLock::new();

fn write_preferences(rx: std::sync::mpsc::Receiver<PreferencesSaveRequest>, path: PathBuf) {
    while let Ok(request) = rx.recv() {
        let mut latest = request.snapshot;
        let mut completions: Vec<_> = request.completion.into_iter().collect();
        while let Ok(next) = rx.try_recv() {
            if next.snapshot.is_some() {
                latest = next.snapshot;
            }
            completions.extend(next.completion);
        }
        let result = latest.map_or(Ok(()), |prefs| prefs.save(&path));
        for completion in completions {
            let _ = completion.try_send(result.clone());
        }
    }
}

/// Keep disk writes off the UI thread and coalesce consecutive snapshots.
fn enqueue_save_preferences(prefs: AppPreferences, completion: Option<PreferencesSaveCompletion>) {
    let tx = PREFS_WRITER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("githalo-prefs-writer".into())
            .spawn(move || write_preferences(rx, AppPreferences::default_path()));
        tx
    });
    let _ = tx.send(PreferencesSaveRequest {
        snapshot: Some(prefs),
        completion,
    });
}

fn pending_preferences(
    tx: &std::sync::mpsc::Sender<PreferencesSaveRequest>,
) -> async_channel::Receiver<Result<(), String>> {
    let (done, wait) = async_channel::bounded(1);
    let _ = tx.send(PreferencesSaveRequest {
        snapshot: None,
        completion: Some(done),
    });
    wait
}

pub fn bind_keys(cx: &mut App) {
    text_field::bind_keys(cx);
    code_editor::bind_keys(cx);
    app_menu::bind_keys(cx);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, Some("GitClient")),
        KeyBinding::new("up", PaletteUp, Some("TypographyMenu")),
        KeyBinding::new("down", PaletteDown, Some("TypographyMenu")),
        KeyBinding::new("enter", Confirm, Some("TypographyMenu")),
        KeyBinding::new("up", PaletteUp, Some("CommitRefList")),
        KeyBinding::new("down", PaletteDown, Some("CommitRefList")),
        KeyBinding::new("enter", Confirm, Some("CommitRefList")),
        KeyBinding::new("up", PaletteUp, Some("CommitRefList > TextField")),
        KeyBinding::new("down", PaletteDown, Some("CommitRefList > TextField")),
        KeyBinding::new("enter", Confirm, Some("CommitRefList > TextField")),
        KeyBinding::new("enter", Confirm, Some("CrossHistory")),
        KeyBinding::new("up", PaletteUp, Some("CrossHistory")),
        KeyBinding::new("down", PaletteDown, Some("CrossHistory")),
        KeyBinding::new("enter", Confirm, Some("GroupNameDialog")),
        KeyBinding::new(&format!("{mod_key}-enter"), Confirm, Some("RepositoryNote")),
        KeyBinding::new("enter", Confirm, Some("StashForm")),
        KeyBinding::new("enter", Confirm, Some("ToolbarPicker > TextField")),
        KeyBinding::new("up", PaletteUp, Some("ToolbarPicker > TextField")),
        KeyBinding::new("down", PaletteDown, Some("ToolbarPicker > TextField")),
        KeyBinding::new("enter", Confirm, Some("ProjectSearch > TextField")),
        KeyBinding::new("up", PaletteUp, Some("ProjectSearch > TextField")),
        KeyBinding::new("down", PaletteDown, Some("ProjectSearch > TextField")),
        KeyBinding::new("enter", Confirm, Some("RepositorySearch > TextField")),
        KeyBinding::new("up", PaletteUp, Some("RepositorySearch > TextField")),
        KeyBinding::new("down", PaletteDown, Some("RepositorySearch > TextField")),
        KeyBinding::new("tab", FocusNext, Some("GitClient")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("GitClient")),
        KeyBinding::new(
            &format!("{mod_key}-shift-p"),
            OpenCommandPalette,
            Some("GitClient"),
        ),
        KeyBinding::new("ctrl-`", OpenTerminal, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-k"), OpenCommit, Some("GitClient")),
        KeyBinding::new(
            &format!("{mod_key}-shift-k"),
            TriggerPush,
            Some("GitClient"),
        ),
        KeyBinding::new(&format!("{mod_key}-t"), TriggerPull, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-l"), FocusSearch, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-b"), ToggleBranches, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-s"), SaveFile, Some("GitClient")),
        KeyBinding::new(
            &format!("{mod_key}-enter"),
            CommitNow,
            Some("CommitMessageInput"),
        ),
        KeyBinding::new(
            &format!("{mod_key}-shift-enter"),
            CommitAndPushNow,
            Some("CommitMessageInput"),
        ),
        KeyBinding::new("f2", RenameSelectedBranch, Some("BranchesTree")),
        KeyBinding::new("backspace", DeleteSelectedBranch, Some("BranchesTree")),
        KeyBinding::new("delete", DeleteSelectedBranch, Some("BranchesTree")),
        KeyBinding::new("up", ChangePrev, Some("CommitFiles")),
        KeyBinding::new("down", ChangeNext, Some("CommitFiles")),
        KeyBinding::new("shift-up", ChangeExtendPrev, Some("CommitFiles")),
        KeyBinding::new("shift-down", ChangeExtendNext, Some("CommitFiles")),
        KeyBinding::new("escape", ClearChangeSelection, Some("CommitFiles")),
        KeyBinding::new("up", LogSelectPrev, Some("CommitLog")),
        KeyBinding::new("down", LogSelectNext, Some("CommitLog")),
        KeyBinding::new("shift-up", LogExtendPrev, Some("CommitLog")),
        KeyBinding::new("shift-down", LogExtendNext, Some("CommitLog")),
        KeyBinding::new(&format!("{mod_key}-a"), LogSelectAll, Some("CommitLog")),
        KeyBinding::new(
            &format!("{mod_key}-a"),
            SelectAllChanges,
            Some("CommitFiles"),
        ),
        KeyBinding::new(&format!("{mod_key}-c"), LogCopyHashes, Some("CommitLog")),
        KeyBinding::new(
            &format!("{mod_key}-shift-c"),
            LogCopyShortHashes,
            Some("CommitLog"),
        ),
        KeyBinding::new(&format!("{mod_key}-d"), ShowSelectedDiff, Some("GitClient")),
        KeyBinding::new(
            &format!("{mod_key}-down"),
            EditSelectedSource,
            Some("GitClient"),
        ),
        KeyBinding::new(
            &format!("{mod_key}-shift-v"),
            ToggleMarkdownPreview,
            Some("GitClient"),
        ),
        KeyBinding::new(
            &format!("{mod_key}-c"),
            app_menu::MenuCopy,
            Some("MarkdownPreview"),
        ),
        KeyBinding::new(
            &format!("{mod_key}-a"),
            app_menu::MenuSelectAll,
            Some("MarkdownPreview"),
        ),
        KeyBinding::new(&format!("{mod_key}-c"), DiffCopy, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-a"), DiffSelectAll, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-q"), Quit, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    app_menu::set_menus(cx, app_menu::AppMenuState::default());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FullscreenDiffSource {
    Commit,
    Working,
    Stash,
    Shelf,
    CustomTab(u64),
}

// A task panel can also show the history, a pinned file or another tab.
// Use the same precedence for rendering, navigation and keyboard commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainPane {
    History,
    Files,
    Working,
    Stash,
    Shelf,
    Expanded,
    Custom(u64),
    Fullscreen(FullscreenDiffSource),
}

impl MainPane {
    fn resolve(
        panel: Panel,
        task_active: bool,
        stash: StashSubTab,
        custom: Option<u64>,
        expanded: bool,
        has_file: bool,
    ) -> Self {
        match (panel, task_active, custom) {
            (Panel::ProjectFiles, _, _) => Self::Files,
            (Panel::Commit, true, _) => Self::Working,
            (Panel::Stash, true, _) => match stash {
                StashSubTab::Stash => Self::Stash,
                StashSubTab::Shelf => Self::Shelf,
            },
            (_, _, Some(id)) => Self::Custom(id),
            _ if expanded => Self::Expanded,
            _ if has_file => Self::Files,
            _ => Self::History,
        }
    }

    fn diff_source(self) -> Option<FullscreenDiffSource> {
        match self {
            Self::Files => None,
            Self::History | Self::Expanded => Some(FullscreenDiffSource::Commit),
            Self::Working => Some(FullscreenDiffSource::Working),
            Self::Stash => Some(FullscreenDiffSource::Stash),
            Self::Shelf => Some(FullscreenDiffSource::Shelf),
            Self::Custom(id) => Some(FullscreenDiffSource::CustomTab(id)),
            Self::Fullscreen(source) => Some(source),
        }
    }

    fn visible_diff(self, rendered: Option<FullscreenDiffSource>) -> Option<FullscreenDiffSource> {
        self.diff_source()
            .filter(|source| Some(*source) == rendered)
    }

    fn inline_preview(
        self,
        position: Option<CommitDetailsPosition>,
    ) -> Option<CommitDetailsPosition> {
        position.filter(|_| self == Self::History)
    }
}

pub struct DesktopView {
    #[cfg(target_os = "linux")]
    linux_window: linux_window::WindowFrame,
    workspace: Workspace,
    focus: FocusHandle,
    overlay_focus: FocusHandle,
    log_focus: FocusHandle,
    commit_files_focus: FocusHandle,
    search: Entity<TextField>,
    repo_filter: Entity<TextField>,
    repo_filter_mode: sidebar::RepoFilterMode,
    nested_visible_limits: BTreeMap<WorktreeId, usize>,
    nested_limits_version: u64,
    sidebar_group_order: Vec<i64>,
    prioritize_changed_children: bool,
    group_repo_order: BTreeMap<i64, Vec<i64>>,
    nested_repo_order: BTreeMap<i64, Vec<i64>>,
    nested_order_holds: i18n::NestedOrderHolds,
    repo_order_version: u64,
    sidebar_board_cache: sidebar::SidebarBoardCache,
    sidebar_repaint: Option<gpui::Task<()>>,
    batch_ui: batch::BatchUi,
    sidebar_list_state: ListState,
    recent_repos: Vec<i64>,
    repo_tabs: repo_tabs::RepoTabs,
    window_placement: Option<i18n::WindowPlacement>,
    placement_save: Option<gpui::Task<()>>,
    cross: cross_search::CrossSearch,
    adopt_nested_scroll: UniformListScrollHandle,
    overlay: Option<Overlay>,
    archive_job: Option<archive::Job>,
    tooltip_scope: TooltipScope,
    main_window: Option<gpui::AnyWindowHandle>,
    installed_menu: std::cell::Cell<Option<app_menu::AppMenuState>>,
    panel_menu_pending: std::cell::Cell<bool>,
    #[cfg(target_os = "macos")]
    navigation_paint: navigation_paint::NavigationPaint,
    popup_menu: Option<gpui::WindowHandle<overlay::PopupMenuWindow>>,
    popup_menu_kind: Option<std::mem::Discriminant<MenuKind>>,
    popup_menu_seq: u64,
    #[cfg(target_os = "macos")]
    popup_ns_window: Option<usize>,
    previous_focus: Option<FocusHandle>,
    notice: Option<String>,
    path_prompt_open: bool,
    sidebar_visible: bool,
    task_workspace_active: bool,
    compact_history_details: bool,
    remember_sidebar_width: bool,
    show_repository_notes: bool,
    sidebar_width: Option<u16>,
    sidebar_drag: Option<navigation::ColumnDrag>,
    preferred_group: Option<Option<GroupId>>,
    log_scroll: UniformListScrollHandle,
    change_scroll: UniformListScrollHandle,
    commit_refs_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
    project_scroll: UniformListScrollHandle,
    main_tabs: history::MainTabs,
    file_search_ui: file_search::SearchUi,
    history_details: HistoryDetails,
    reader: history::Reader,
    snapshot: history::Snapshot,
    history_dock: history::HistoryDock,
    images: image_diff::Images,
    custom_tabs: change_menu::CustomTabsUi,
    comparison_sidebar: Option<Box<ComparisonSidebar>>,
    comparison_file_column_width: Pixels,
    comparison_file_column_drag: Option<navigation::ColumnDrag>,
    branches_ui: branches::BranchesPanelUi,
    tag_locations: tag_locations::TagLocations,
    file_viewer_ui: file_viewer::FileViewerUi,
    daily_ui: DailyUi,
    stash_ui: StashUi,
    shelf_ui: ShelfUi,
    worktrees_ui: WorktreesUi,
    pub(super) stash_sub_tab: StashSubTab,
    pub(super) compare_base: Option<(WorktreeId, String)>,
    data_form: Option<admin::DataForm>,
    settings_section: admin::SettingsSection,
    settings_filter: Entity<TextField>,
    shortcut_filter: Entity<TextField>,
    sync_hover: toolbar::SyncHover,
    panel_highlight: Rc<std::cell::RefCell<sidebar::PanelHighlight>>,
    pub(super) language_pref: LanguagePreference,
    pub(super) theme_pref: ThemePreference,
    pub(super) ui_scale: u16,
    pub(super) code_font_size: u16,
    pub(super) code_line_height: CodeLineHeight,
    pub(super) code_font_family: String,
    pub(super) code_tab_size: u8,
    pub(super) diff_ignore_whitespace: bool,
    pub(super) diff_show_whitespace: bool,
    pub(super) editor_soft_wrap: bool,
    pub(super) editor_show_line_numbers: bool,
    pub(super) editor_show_git_markers: bool,
    pub(super) editor_show_inline_blame: bool,
    monospace_fonts_cache: Option<Arc<admin::FontCatalog>>,
    fonts_loading: bool,
    pub(super) default_pull_strategy: PullStrategy,
    commit_time_format: CommitTimeFormat,
    history_display: i18n::HistoryDisplay,
    ref_drag: Option<history::RefDrag>,
    ref_hint_visible: std::cell::Cell<bool>,
    dismissed_ref_focus: Option<FocusHandle>,
    local_avatar_repos: BTreeSet<i64>,
    automatic_avatar_repos: BTreeSet<i64>,
    automatic_avatar_default: bool,
    avatar_projects: BTreeMap<i64, String>,
    portraits: history::Portraits,
    relative_time_ticker: Option<gpui::Task<()>>,
    pub(super) show_commit_details: bool,
    pub(super) commit_details_position: CommitDetailsPosition,
    pub(super) commit_diff_in_history: bool,
    pub(super) commit_details_bottom_height: Pixels,
    pub(super) commit_details_bottom_drag: Option<(Pixels, Pixels)>,
    commit_details_right_split: Option<u16>,
    commit_details_right_drag: Option<CommitDetailsSplitDrag>,
    pub(super) diff_layout: DiffLayout,
    // Current effective layout for task diffs. Never persisted.
    pub(super) diff_side_by_side: bool,
    pub(super) show_branches_panel: bool,
    pub(super) show_branches_drawer: bool,
    pub(super) branches_drawer_height: Pixels,
    pub(super) branches_drawer_drag: Option<(Pixels, Pixels)>,
    pub(super) branches_group_by_dir: bool,
    pub(super) branches_show_tags: bool,
    pub(super) branches_only_favorites: bool,
    pub(super) branches_click_mode: BranchClickMode,
    pub(super) favorite_branches: BTreeSet<String>,
    default_favorites: BTreeSet<String>,
    repo_favorites: BTreeMap<(i64, u64), BTreeSet<String>>,
    commit_files_width: Option<u16>,
    project_files_width: Option<u16>,
    file_column_drag: Option<navigation::FileColumnDrag>,
    pub(super) commit_group_by_dir: bool,
    pub(super) commit_staging_view: bool,
    pub(super) commit_review_before: bool,
    pub(super) commit_sign_off: bool,
    pub(super) commit_no_verify: bool,
    pub(super) commit_show_conventional: bool,
    pub(super) markdown_view_mode: MarkdownViewMode,
    pub(super) markdown_show_toc: bool,
    pub(super) commit_diff_expanded: bool,
    pub(super) commit_diff_block_idx: usize,
    pub(super) fullscreen_diff: Option<FullscreenDiffSource>,
    pub(super) fullscreen_restore_full_context: Option<bool>,
    pub(super) fullscreen_pending_line: Option<usize>,
    active_diff_patch: Option<Weak<history::ParsedPatch>>,
    rendered_diff: std::cell::Cell<Option<FullscreenDiffSource>>,
    pub(super) commit_refs_expanded: bool,
    pub(super) multi_commit_details_expanded: bool,
    pub(super) multi_commit_details_height: Pixels,
    pub(super) multi_commit_details_drag: Option<(Pixels, Pixels)>,
    direct_sync: Option<operations::direct::DirectSync>,
    pub(super) pending_push_commit: Option<WorktreeTarget>,
    pub(super) pending_pull_after_switch: Option<(WorktreeTarget, OsString)>,
    hovered_hint_bar: Entity<HoveredHintBar>,
    allow_window_close: bool,
    pub(super) pending_open_new_branch: bool,
    pub(super) pending_open_stash_save: bool,
    pub(super) auto_check_updates: bool,
    pub(super) update_download_source: UpdateDownloadSource,
    pub(super) update_mirror_url: String,
    update_mirror_input: Entity<TextField>,
    advanced_downloads_open: bool,
    editing_mirror: bool,
    mirror_probe: Option<admin::MirrorProbe>,
    pub(super) auto_fetch_interval: AutoFetchInterval,
    pub(super) auto_fetch_scope: AutoFetchScope,
    auto_fetch_background: bool,
    auto_fetch_on_focus: bool,
    focus_return: FocusReturn,
    focus_fetch_delay: Option<gpui::Task<()>>,
    recovery_check: Option<(
        WorktreeTarget,
        githalo::workspace::RecoveryPhase,
        gpui::Task<()>,
    )>,
    window_active: bool,
    auto_fetch_generation: u64,
    terminal: terminal::TerminalState,
    pub(super) git_path: String,
    pub(super) repo_git_paths: BTreeMap<String, String>,
    pub(super) proxy_mode: githalo::proxy::GlobalProxyMode,
    pub(super) proxy_url: String,
    pub(super) proxy_no_proxy: String,
    pub(super) proxy_apply_to_updates: bool,
    pub(super) repo_proxies: BTreeMap<String, githalo::proxy::RepoProxyRule>,
    repo_proxy_roots: Vec<String>,
    repo_proxy_scroll: UniformListScrollHandle,
    pub(super) default_clone_dir: String,
    git_settings_generation: u64,
    proxy_settings_generation: u64,
    proxy_settings_applying: bool,
    pub(super) git_probe_seq: u64,
    pub(super) git_probing: bool,
    pub(super) git_probe_cache: Option<Result<githalo::git_env::GitProbeResult, String>>,
    pub(super) proxy_inspect_seq: u64,
    pub(super) last_update_check_epoch: u64,
    pub(super) skipped_update_version: String,
    app_update: updater_ui::AppUpdateState,
    auto_update_generation: u64,
    last_activation_reload: Option<Instant>,
    suppress_activation_reload_until: Option<Instant>,
    last_handled_conflict_seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowCloseAction {
    ExitFullscreenDiff,
    ConfirmUnsaved,
    QuitApp,
    CloseWindow,
}

fn window_close_action(
    approved: bool,
    fullscreen_diff: bool,
    has_dirty_editors: impl FnOnce() -> bool,
) -> WindowCloseAction {
    if !approved && fullscreen_diff {
        WindowCloseAction::ExitFullscreenDiff
    } else if !approved && has_dirty_editors() {
        WindowCloseAction::ConfirmUnsaved
    } else if cfg!(target_os = "macos") {
        // Closing the last GPUI window first can invalidate AppKit's Touch Bar
        // observations. Quit while the main view is still attached (#23).
        WindowCloseAction::QuitApp
    } else {
        WindowCloseAction::CloseWindow
    }
}

/// Pair a real departure with its return. Initial activation, duplicate
/// notifications and window transfers inside GitHalo do not count.
#[derive(Default)]
struct FocusReturn {
    left_app: bool,
}

impl FocusReturn {
    fn changed(&mut self, was_active: bool, active: bool, internal: bool) -> bool {
        if active == was_active {
            return false;
        }
        if !active {
            self.left_app = !internal;
            return false;
        }
        std::mem::take(&mut self.left_app) && !internal
    }
}

fn should_reload_on_window_activation(
    now: Instant,
    last_reload: Option<Instant>,
    suppress_until: Option<Instant>,
    path_prompt_open: bool,
    popup_menu_visible: bool,
) -> bool {
    if path_prompt_open || popup_menu_visible {
        return false;
    }
    if suppress_until.is_some_and(|until| now < until) {
        return false;
    }
    last_reload.is_none_or(|prev| now.duration_since(prev) >= Duration::from_secs(3))
}

fn theme_mode_from_appearance(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
    }
}

impl DesktopView {
    pub fn new(
        window: &mut Window,
        prefs: AppPreferences,
        startup_proxy: Option<githalo::proxy::ProxySettingsUpdate<'static>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let startup_proxy = startup_proxy.map(|update| {
            (
                update,
                githalo::proxy::ProxySettings::from_preferences(&prefs),
            )
        });
        let appearance_mode = theme_mode_from_appearance(window.appearance());
        app_theme::set_cached_system_theme(appearance_mode);
        let resolved_theme = match prefs.theme {
            ThemePreference::System => std::env::var("GITHALO_THEME")
                .ok()
                .and_then(|raw| app_theme::parse_theme_hint(&raw))
                .unwrap_or(appearance_mode),
            ThemePreference::Dark => ThemeMode::Dark,
            ThemePreference::Light => ThemeMode::Light,
        };
        app_theme::set_theme(resolved_theme);
        let ui_scale = normalize_ui_scale(prefs.ui_scale);
        window.set_rem_size(px(16. * (ui_scale as f32 / 100.)));
        code_style::apply_code_style(&prefs.code_style_snapshot());
        let (mut workspace, updates) = Workspace::new(database_path());
        let repo_tabs = repo_tabs::RepoTabs::new(&prefs, &mut workspace, cx);
        workspace.first_parent = prefs.history_first_parent;
        workspace.show_changes_to_parents = prefs.show_changes_to_parents;
        workspace.diff_ignore_whitespace = prefs.diff_ignore_whitespace;
        workspace.daily.diff_ignore_whitespace = prefs.diff_ignore_whitespace;
        workspace.stashes.diff_ignore_whitespace = prefs.diff_ignore_whitespace;
        workspace.set_auto_fetch_activity(window.is_window_active(), prefs.auto_fetch_background);
        workspace.dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
            interval: prefs.auto_fetch_interval,
            scope: prefs.auto_fetch_scope,
        }));
        let search =
            cx.new(|cx| TextField::search(msg::WINDOW_SEARCH_COMMITS_OR_HASHES_ACTION, cx));
        cx.subscribe(&search, |view, _, _: &text_field::Changed, cx| {
            view.history_details.cancel_file_location();
            view.cancel_tab_file();
            view.workspace.cancel_commit_location();
            view.log_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            cx.notify();
        })
        .detach();
        let repo_filter =
            cx.new(|cx| TextField::search(msg::WINDOW_FILTER_REPOSITORIES_ACTION, cx));
        cx.subscribe(&repo_filter, |view, _, _: &text_field::Changed, cx| {
            view.set_hovered_hint(None, cx);
            cx.notify();
        })
        .detach();
        cx.spawn(async move |view, cx| {
            while let Ok(first) = updates.recv().await {
                if view
                    .update(cx, |view, cx| {
                        let catalog = view.workspace.catalog_version;
                        let mut order_changed = false;
                        let branches_pending = view.workspace.daily.branches_loading;
                        let mut rows_only = first.background_row(view.workspace.selected);
                        let mut decorations_only = first.is_decoration();
                        let mut visible = view.apply_sidebar_update(first, &mut order_changed, cx);
                        rows_only |= !visible;
                        decorations_only |= !visible;
                        // Drain already-queued updates in one batch so bursty background status
                        // completions coalesce into a single UI sync + repaint frame.
                        let mut drained = 1usize;
                        while drained < 128 {
                            match updates.try_recv() {
                                Ok(next) => {
                                    let row = next.background_row(view.workspace.selected);
                                    let decoration = next.is_decoration();
                                    if view.apply_sidebar_update(next, &mut order_changed, cx) {
                                        visible = true;
                                        rows_only &= row;
                                        decorations_only &= decoration;
                                    }
                                    drained += 1;
                                }
                                Err(_) => break,
                            }
                        }
                        if !visible {
                            return;
                        }
                        if rows_only && !order_changed {
                            view.sync_recovery_check(cx);
                            view.schedule_sidebar_repaint(cx);
                            return;
                        }
                        if decorations_only && !order_changed {
                            // A remote preview normally just repaints its dialog. A
                            // direct request must consume it even in a quiet workspace.
                            view.sync_direct_action(cx);
                            cx.notify();
                            return;
                        }
                        if branches_pending
                            && !view.workspace.daily.branches_loading
                            && view.popup_menu_kind.is_some()
                            && let Some(handle) = view.popup_menu
                        {
                            let _ = handle.update(cx, |_, _, cx| cx.notify());
                        }
                        if catalog != view.workspace.catalog_version {
                            order_changed |= view.prune_nested_order_holds();
                        }
                        let tabs_changed = view.sync_catalog_tabs();
                        if order_changed || tabs_changed {
                            view.save_preferences();
                        }
                        view.restore_tab_file();
                        view.sync_recovery_check(cx);
                        view.sync_history_view(cx);
                        view.sync_branches_panel(None, cx);
                        view.ensure_branches_loaded_if_visible(cx);
                        view.sync_file_viewer(None, cx);
                        view.preview_first_task_file();
                        view.sync_daily_view(cx);
                        view.sync_stash_view(cx);
                        view.sync_shelf_view(cx);
                        view.sync_worktrees_view(cx);
                        view.sync_conflict_attention(cx);
                        view.sync_rebase_dialog(cx);
                        view.sync_worktree_sync_dialog(cx);
                        view.sync_cloned_proxy_override(cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        // The last window can be released before the app's quit observers
        // run. The writer barrier must still drain any final queued snapshot.
        let quitting = cx.weak_entity();
        App::on_app_quit(cx, move |cx| {
            let finish = quitting.update(cx, |view, cx| {
                view.flush_window_placement();
                let finish = view.workspace.stop_auto_fetch();
                cx.background_executor().spawn(async move { finish() })
            });
            let pending = PREFS_WRITER.get().map(pending_preferences);
            async move {
                if let Ok(finish) = finish {
                    finish.await;
                }
                if let Some(pending) = pending {
                    let _ = pending.recv().await;
                }
            }
        })
        .detach();
        cx.observe_window_bounds(window, |view, window, cx| {
            view.finish_ref_drag(false, cx);
            view.track_window_placement(window, false, cx);
        })
        .detach();
        cx.observe_window_display(window, |view, window, cx| {
            view.track_window_placement(window, true, cx);
        })
        .detach();
        cx.observe_window_visibility(window, |view, visibility, _, cx| {
            // Occluded and minimized windows may not get another draw.
            if !visibility.is_visible() {
                #[cfg(target_os = "macos")]
                {
                    view.navigation_paint = Default::default();
                }
                view.sync_hover.pause();
                view.portraits.pause();
            } else if view.workspace.ready || view.sync_hover.busy() {
                // Data can arrive while the compositor has suspended frames.
                // Present the current snapshot on reveal, even without focus.
                view.expect_navigation_paint(cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |view, window, cx| {
            let active = window.is_window_active();
            if !active {
                view.panel_highlight.borrow_mut().cancel_press();
            }
            let internal = view.path_prompt_open
                || view.popup_menu_kind.is_some()
                || (view.auto_fetch_on_focus
                    && !active
                    && cx
                        .active_window()
                        .is_some_and(|w| w != window.window_handle()));
            view.update_fetch_activity(active, internal, cx);
            if active {
                view.expect_navigation_paint(cx);
                cx.notify();
                let now = Instant::now();
                let should_reload = should_reload_on_window_activation(
                    now,
                    view.last_activation_reload,
                    view.suppress_activation_reload_until,
                    view.path_prompt_open,
                    view.popup_menu_kind.is_some(),
                );
                if should_reload {
                    view.last_activation_reload = Some(now);
                    view.dispatch(Action::RefreshActive, cx);
                    view.maybe_auto_check_updates(cx);
                }
                // When background checks are allowed, quick focus changes
                // should not repeatedly replenish a batch of extra repositories.
                if should_reload || !view.auto_fetch_background {
                    view.workspace.resume_auto_fetch();
                }
            } else {
                view.finish_panel_resize(cx);
            }
        })
        .detach();
        let close_view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let Some(view) = close_view.upgrade() else {
                return true;
            };
            view.update(cx, |view, cx| view.should_close_window(window, cx))
        });
        cx.observe_window_appearance(window, |view, window, cx| {
            let mode = theme_mode_from_appearance(window.appearance());
            app_theme::set_cached_system_theme(mode);
            if view.theme_pref == ThemePreference::System {
                view.apply_effective_theme(mode, cx);
            }
        })
        .detach();

        let hovered_hint_bar = cx.new(|_| HoveredHintBar::new());
        let mut branches_ui = branches::BranchesPanelUi::new(cx);
        branches_ui.width = Some(px(prefs.branch_pane_width as f32));
        let file_viewer_ui = file_viewer::FileViewerUi::new(window, cx);
        let worktrees_ui = worktrees::WorktreesUi::new(cx);
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // A responsive control (such as the history time toggle) can disappear
        // while focused. Keep shortcuts routed through its nearest visible parent.
        cx.on_focus_lost(window, |_, window, cx| {
            if let Some(target) = window.focus_lost_restore_target(cx) {
                target.focus(window, cx);
            }
        })
        .detach();
        let settings_filter =
            cx.new(|cx| TextField::search(msg::SETTINGS_SEARCH_SECTIONS, cx).with_char_limit(80));
        let shortcut_filter =
            cx.new(|cx| TextField::search(msg::SETTINGS_SEARCH_KEYS, cx).with_char_limit(80));
        for input in [&settings_filter, &shortcut_filter] {
            cx.subscribe(input, |_, _, _: &text_field::Changed, cx| cx.notify())
                .detach();
        }
        let update_mirror_input = cx.new(|cx| {
            TextField::new(
                msg::SETTINGS_UPDATE_MIRROR_URL_PLACEHOLDER,
                prefs.update_mirror_url.clone(),
                false,
                cx,
            )
            .with_char_limit(2048)
        });
        cx.subscribe(
            &update_mirror_input,
            |view, _, _: &text_field::Changed, cx| {
                view.mirror_probe = None;
                cx.notify()
            },
        )
        .detach();
        let mut view = Self {
            #[cfg(target_os = "linux")]
            linux_window: linux_window::WindowFrame::default(),
            workspace,
            focus,
            overlay_focus: cx.focus_handle(),
            log_focus: cx.focus_handle(),
            commit_files_focus: cx.focus_handle(),
            search,
            repo_filter,
            repo_filter_mode: sidebar::RepoFilterMode::All,
            nested_visible_limits: BTreeMap::new(),
            nested_limits_version: 0,
            sidebar_group_order: prefs.sidebar_group_order,
            prioritize_changed_children: prefs.prioritize_changed_children,
            group_repo_order: prefs.group_repo_order.clone(),
            nested_repo_order: prefs.nested_repo_order,
            nested_order_holds: prefs.nested_order_holds,
            repo_order_version: 0,
            sidebar_board_cache: sidebar::SidebarBoardCache::default(),
            sidebar_repaint: None,
            batch_ui: batch::BatchUi::default(),
            sidebar_list_state: ListState::new(0, ListAlignment::Top, px(240.)),
            recent_repos: prefs.recent_repos,
            repo_tabs,
            window_placement: prefs.window_placement,
            placement_save: None,
            cross: cross_search::CrossSearch::new(cx),
            adopt_nested_scroll: UniformListScrollHandle::new(),
            overlay: None,
            archive_job: None,
            tooltip_scope: TooltipScope::default(),
            main_window: Some(window.window_handle()),
            installed_menu: Default::default(),
            panel_menu_pending: Default::default(),
            #[cfg(target_os = "macos")]
            navigation_paint: Default::default(),
            popup_menu: None,
            popup_menu_kind: None,
            popup_menu_seq: 0,
            #[cfg(target_os = "macos")]
            popup_ns_window: None,
            previous_focus: None,
            notice: None,
            path_prompt_open: false,
            sidebar_visible: true,
            task_workspace_active: false,
            compact_history_details: false,
            remember_sidebar_width: prefs.remember_sidebar_width,
            show_repository_notes: prefs.show_repository_notes,
            sidebar_width: prefs.sidebar_width,
            sidebar_drag: None,
            preferred_group: None,
            log_scroll: UniformListScrollHandle::new(),
            change_scroll: UniformListScrollHandle::new(),
            commit_refs_scroll: UniformListScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            project_scroll: UniformListScrollHandle::new(),
            main_tabs: history::MainTabs::default(),
            file_search_ui: Default::default(),
            history_details: HistoryDetails::default(),
            reader: Default::default(),
            snapshot: history::Snapshot::default(),
            history_dock: history::HistoryDock::new(
                prefs.commit_details_width,
                prefs.commit_preview_width,
            ),
            images: Default::default(),
            custom_tabs: change_menu::CustomTabsUi::default(),
            comparison_sidebar: None,
            comparison_file_column_width: px(240.),
            comparison_file_column_drag: None,
            branches_ui,
            tag_locations: Default::default(),
            file_viewer_ui,
            daily_ui: DailyUi::default(),
            stash_ui: StashUi::default(),
            shelf_ui: ShelfUi::default(),
            worktrees_ui,
            stash_sub_tab: StashSubTab::Stash,
            compare_base: None,
            data_form: None,
            settings_section: admin::SettingsSection::Appearance,
            settings_filter,
            shortcut_filter,
            sync_hover: Default::default(),
            panel_highlight: Default::default(),
            language_pref: prefs.language,
            theme_pref: prefs.theme,
            ui_scale,
            code_font_size: normalize_code_font_size(prefs.code_font_size),
            code_line_height: prefs.code_line_height,
            code_font_family: prefs.code_font_family,
            code_tab_size: normalize_tab_size(prefs.code_tab_size),
            diff_ignore_whitespace: prefs.diff_ignore_whitespace,
            diff_show_whitespace: prefs.diff_show_whitespace,
            editor_soft_wrap: prefs.editor_soft_wrap,
            editor_show_line_numbers: prefs.editor_show_line_numbers,
            editor_show_git_markers: prefs.editor_show_git_markers,
            editor_show_inline_blame: prefs.editor_show_inline_blame,
            monospace_fonts_cache: None,
            fonts_loading: false,
            default_pull_strategy: prefs.pull_strategy,
            commit_time_format: prefs.commit_time_format,
            history_display: prefs.history_display,
            ref_drag: None,
            ref_hint_visible: std::cell::Cell::new(false),
            dismissed_ref_focus: None,
            local_avatar_repos: prefs.local_avatar_repos,
            automatic_avatar_repos: prefs.automatic_avatar_repos,
            automatic_avatar_default: prefs.automatic_avatar_default,
            avatar_projects: prefs.avatar_projects,
            portraits: history::Portraits::new(cx),
            relative_time_ticker: None,
            show_commit_details: prefs.show_commit_details,
            commit_details_position: prefs.commit_details_position,
            commit_diff_in_history: prefs.commit_diff_in_history,
            commit_details_bottom_height: px(f32::from(normalize_commit_details_bottom_height(
                prefs.commit_details_bottom_height,
            ))),
            commit_details_bottom_drag: None,
            commit_details_right_split: prefs.commit_details_right_split,
            commit_details_right_drag: None,
            diff_layout: prefs.diff_layout,
            diff_side_by_side: prefs.diff_layout != DiffLayout::Unified,
            show_branches_panel: prefs.show_branches_panel,
            show_branches_drawer: prefs.show_branches_drawer,
            branches_drawer_height: px(prefs.branch_pane_height as f32),
            branches_drawer_drag: None,
            branches_group_by_dir: prefs.branches_group_by_dir,
            branches_show_tags: prefs.branches_show_tags,
            branches_only_favorites: prefs.branches_only_favorites,
            branches_click_mode: prefs.branches_click_mode,
            default_favorites: prefs.favorite_branches.clone(),
            repo_favorites: prefs.repo_favorites,
            favorite_branches: prefs.favorite_branches,
            commit_files_width: prefs.commit_files_width,
            project_files_width: prefs.project_files_width,
            file_column_drag: None,
            commit_group_by_dir: prefs.commit_group_by_dir,
            commit_staging_view: prefs.commit_staging_view,
            commit_review_before: prefs.commit_review_before,
            commit_sign_off: prefs.commit_sign_off,
            commit_no_verify: prefs.commit_no_verify,
            commit_show_conventional: prefs.commit_show_conventional,
            markdown_view_mode: prefs.markdown_view_mode,
            markdown_show_toc: prefs.markdown_show_toc,
            commit_diff_expanded: false,
            commit_diff_block_idx: 0,
            fullscreen_diff: None,
            fullscreen_restore_full_context: None,
            fullscreen_pending_line: None,
            active_diff_patch: None,
            rendered_diff: Default::default(),
            commit_refs_expanded: prefs.commit_refs_expanded,
            multi_commit_details_expanded: false,
            multi_commit_details_height: px(220.),
            multi_commit_details_drag: None,
            direct_sync: None,
            pending_push_commit: None,
            pending_pull_after_switch: None,
            hovered_hint_bar,
            allow_window_close: false,
            pending_open_new_branch: false,
            pending_open_stash_save: false,
            auto_check_updates: prefs.auto_check_updates,
            update_download_source: prefs.update_download_source,
            update_mirror_url: prefs.update_mirror_url.clone(),
            update_mirror_input,
            mirror_probe: None,
            advanced_downloads_open: false,
            editing_mirror: prefs.update_download_source == UpdateDownloadSource::Custom,
            auto_fetch_interval: prefs.auto_fetch_interval,
            auto_fetch_scope: prefs.auto_fetch_scope,
            auto_fetch_background: prefs.auto_fetch_background,
            auto_fetch_on_focus: prefs.auto_fetch_on_focus,
            focus_return: FocusReturn::default(),
            focus_fetch_delay: None,
            recovery_check: None,
            window_active: window.is_window_active(),
            auto_fetch_generation: 0,
            terminal: terminal::TerminalState::new(prefs.terminal, prefs.terminal_profiles),
            git_path: prefs.git_path,
            repo_git_paths: prefs.repo_git_paths,
            proxy_mode: prefs.proxy_mode,
            proxy_url: prefs.proxy_url,
            proxy_no_proxy: prefs.proxy_no_proxy,
            proxy_apply_to_updates: prefs.proxy_apply_to_updates,
            repo_proxy_roots: prefs.repo_proxies.keys().cloned().collect(),
            repo_proxy_scroll: UniformListScrollHandle::new(),
            repo_proxies: prefs.repo_proxies,
            default_clone_dir: prefs.default_clone_dir,
            git_settings_generation: 0,
            proxy_settings_generation: 0,
            proxy_settings_applying: false,
            git_probe_seq: 0,
            git_probing: false,
            git_probe_cache: None,
            proxy_inspect_seq: 0,
            last_update_check_epoch: prefs.last_update_check_epoch,
            skipped_update_version: prefs.skipped_update_version,
            app_update: updater_ui::AppUpdateState::Idle,
            auto_update_generation: 0,
            last_activation_reload: Some(Instant::now()),
            suppress_activation_reload_until: None,
            last_handled_conflict_seq: 0,
        };
        if let Some((update, settings)) = startup_proxy {
            view.apply_proxy_settings_in_background(update, settings, None, cx);
        }
        view.track_window_placement(window, true, cx);
        view.refresh_app_menus(cx);
        view.restart_auto_update_loop(true, cx);
        view.restart_auto_fetch_loop(cx);
        if githalo::profile::is_zip() && std::env::args_os().any(|arg| arg == "--profile-switched")
        {
            view.notice = Some(tr!(DATA_RESTART_NOTE).to_owned());
        }
        view.sync_relative_time_ticker(cx);
        let motion = cx.background_spawn(async { githalo::platform::reduced_motion() });
        cx.spawn(async move |weak, cx| {
            let reduced = motion.await;
            let _ = weak.update(cx, |view, cx| {
                view.repo_tabs.system_reduce_motion = reduced;
                cx.notify()
            });
        })
        .detach();
        view
    }

    pub(super) fn suppress_activation_reload(&mut self, duration: Duration) {
        // Native pickers may close before their activation callback is delivered.
        self.focus_return.left_app = false;
        let until = Instant::now() + duration;
        self.suppress_activation_reload_until = Some(
            self.suppress_activation_reload_until
                .map_or(until, |prev| prev.max(until)),
        );
    }

    // A fast pointer move can enter the next row before leaving the old one.
    // Only the row that supplied the current status may clear it.
    fn hover_status_row(
        &self,
        key: (&'static str, usize),
        hint: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.hovered_hint_bar.update(cx, |bar, cx| {
            if hint.is_some() || bar.row_owner == Some(key) {
                bar.project_row = None;
                bar.set_hint(hint, cx);
                bar.row_owner = bar.hint.as_ref().map(|_| key);
            }
        });
    }

    pub(super) fn set_hovered_hint(&mut self, hint: Option<String>, cx: &mut Context<Self>) {
        self.hovered_hint_bar.update(cx, |bar, cx| {
            // A mouse-leave from the previous control can arrive just after
            // mouse-enter on a file whose Git decoration is still pending.
            if hint.is_some() || bar.project_row.is_none() {
                bar.project_row = None;
                bar.set_hint(hint, cx);
            }
        });
    }

    fn hover_project_row(&self, index: usize, hovered: bool, cx: &mut Context<Self>) {
        self.hovered_hint_bar.update(cx, |bar, cx| {
            if hovered {
                bar.project_row = self
                    .workspace
                    .tree
                    .get(index)
                    .map(|row| (index, row.path.clone()));
                bar.sync_project_hint(&self.workspace, cx);
            } else if bar.project_row.as_ref().is_some_and(|(i, _)| *i == index) {
                bar.project_row = None;
                bar.set_hint(None, cx);
            }
        });
    }

    pub(super) fn ensure_branches_loaded_if_visible(&mut self, cx: &mut Context<Self>) {
        let visible =
            self.branch_column_visible() || (self.board_visible() && self.show_branches_drawer);
        if visible && self.workspace.ensure_initial_branch_read() {
            cx.notify();
        }
    }

    fn track_window_placement(
        &mut self,
        window: &Window,
        display_changed: bool,
        cx: &mut Context<Self>,
    ) {
        let state = window.inner_window_bounds();
        let bounds = state.get_bounds();
        let width = f32::from(bounds.size.width).round() as u32;
        let height = f32::from(bounds.size.height).round() as u32;
        if width == 0 || height == 0 {
            return;
        }
        // Enumerate displays only when the monitor changes, not on every
        // resize. GPUI reports the normal restore frame for native fullscreen.
        let display = if display_changed || self.window_placement.is_none() {
            window
                .display(cx)
                .and_then(|d| d.uuid().ok())
                .map(|id| id.as_u128())
        } else {
            self.window_placement.and_then(|p| p.display)
        };
        let placement = i18n::WindowPlacement {
            display,
            x: f32::from(bounds.origin.x).round() as i32,
            y: f32::from(bounds.origin.y).round() as i32,
            width,
            height,
            maximized: matches!(state, gpui::WindowBounds::Maximized(_)),
        };
        // Observing the default frame alone should not rewrite a new or
        // unreadable profile. The next change will include the measured frame.
        let Some(previous) = self.window_placement.replace(placement) else {
            return;
        };
        if previous == placement {
            return;
        }
        self.placement_save = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = view.update(cx, |view, _| view.flush_window_placement());
        }));
    }

    fn flush_window_placement(&mut self) {
        if self.placement_save.take().is_some() {
            self.save_preferences();
        }
    }

    pub(super) fn save_preferences(&self) {
        if !self.data_switching() {
            self.save_preferences_with_completion(None);
        }
    }

    fn save_preferences_with_completion(&self, completion: Option<PreferencesSaveCompletion>) {
        let (open_tabs, active_tab, preview_tab) = self.repo_tabs.session();
        let prefs = AppPreferences {
            language: self.language_pref,
            theme: self.theme_pref,
            ui_scale: self.ui_scale,
            code_font_size: normalize_code_font_size(self.code_font_size),
            code_line_height: self.code_line_height,
            code_font_family: self.code_font_family.clone(),
            code_tab_size: normalize_tab_size(self.code_tab_size),
            diff_ignore_whitespace: self.diff_ignore_whitespace,
            diff_show_whitespace: self.diff_show_whitespace,
            editor_soft_wrap: self.editor_soft_wrap,
            editor_show_line_numbers: self.editor_show_line_numbers,
            editor_show_git_markers: self.editor_show_git_markers,
            editor_show_inline_blame: self.editor_show_inline_blame,
            pull_strategy: self.default_pull_strategy,
            commit_time_format: self.commit_time_format,
            history_display: self.history_display,
            history_first_parent: self.workspace.first_parent,
            local_avatar_repos: self.local_avatar_repos.clone(),
            automatic_avatar_repos: self.automatic_avatar_repos.clone(),
            automatic_avatar_default: self.automatic_avatar_default,
            avatar_projects: self.avatar_projects.clone(),
            show_commit_details: self.show_commit_details,
            commit_refs_expanded: self.commit_refs_expanded,
            commit_details_position: self.commit_details_position,
            commit_diff_in_history: self.commit_diff_in_history,
            commit_details_bottom_height: normalize_commit_details_bottom_height(
                f32::from(self.commit_details_bottom_height).round() as u16,
            ),
            commit_details_right_split: self.commit_details_right_split,
            commit_details_width: self.history_dock.details_width,
            commit_preview_width: self.history_dock.preview_width,
            diff_layout: self.diff_layout,
            show_branches_panel: self.show_branches_panel,
            show_branches_drawer: self.show_branches_drawer,
            branches_group_by_dir: self.branches_group_by_dir,
            branches_show_tags: self.branches_show_tags,
            branches_only_favorites: self.branches_only_favorites,
            branches_click_mode: self.branches_click_mode,
            favorite_branches: self.default_favorites.clone(),
            repo_favorites: self.repo_favorites.clone(),
            commit_files_width: self.commit_files_width,
            project_files_width: self.project_files_width,
            commit_group_by_dir: self.commit_group_by_dir,
            commit_staging_view: self.commit_staging_view,
            commit_review_before: self.commit_review_before,
            commit_sign_off: self.commit_sign_off,
            commit_no_verify: self.commit_no_verify,
            commit_show_conventional: self.commit_show_conventional,
            show_changes_to_parents: self.workspace.show_changes_to_parents,
            markdown_view_mode: self.markdown_view_mode,
            markdown_show_toc: self.markdown_show_toc,
            auto_check_updates: self.auto_check_updates,
            update_download_source: self.update_download_source,
            update_mirror_url: self.update_mirror_url.clone(),
            auto_fetch_interval: self.auto_fetch_interval,
            auto_fetch_scope: self.auto_fetch_scope,
            auto_fetch_background: self.auto_fetch_background,
            auto_fetch_on_focus: self.auto_fetch_on_focus,
            last_update_check_epoch: self.last_update_check_epoch,
            skipped_update_version: self.skipped_update_version.clone(),
            recent_repos: self.recent_repos.clone(),
            open_tabs,
            active_tab,
            preview_tab,
            window_placement: self.window_placement,
            remember_sidebar_width: self.remember_sidebar_width,
            show_repository_notes: self.show_repository_notes,
            sidebar_width: self.sidebar_width,
            branch_pane_width: self
                .branches_ui
                .width
                .map_or(260, |p| f32::from(p).round() as u16),
            branch_pane_height: f32::from(self.branches_drawer_height).round() as u16,
            reduce_motion: self.repo_tabs.reduce_motion,
            sidebar_group_order: self.sidebar_group_order.clone(),
            prioritize_changed_children: self.prioritize_changed_children,
            group_repo_order: self.group_repo_order.clone(),
            nested_repo_order: self.nested_repo_order.clone(),
            nested_order_holds: self.nested_order_holds.clone(),
            terminal: self.terminal.preference.clone(),
            terminal_profiles: self.terminal.profiles.clone(),
            git_path: self.git_path.clone(),
            repo_git_paths: self.repo_git_paths.clone(),
            proxy_mode: self.proxy_mode,
            proxy_url: self.proxy_url.clone(),
            proxy_no_proxy: self.proxy_no_proxy.clone(),
            proxy_apply_to_updates: self.proxy_apply_to_updates,
            repo_proxies: self.repo_proxies.clone(),
            default_clone_dir: self.default_clone_dir.clone(),
        };
        enqueue_save_preferences(prefs, completion);
    }

    pub(super) fn set_commit_details_position(
        &mut self,
        pos: CommitDetailsPosition,
        cx: &mut Context<Self>,
    ) {
        if self.commit_details_position != pos {
            self.commit_details_position = pos;
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    fn update_fetch_activity(&mut self, active: bool, internal: bool, cx: &mut Context<Self>) {
        let returned = self
            .focus_return
            .changed(self.window_active, active, internal);
        self.window_active = active;
        if self.data_switching() {
            return;
        }
        self.workspace
            .set_auto_fetch_activity(active, self.auto_fetch_background);
        if !active {
            self.focus_fetch_delay = None;
        }
        if !returned || !self.auto_fetch_on_focus || !self.workspace.reserve_focus_fetch() {
            return;
        }
        // Reserve before the periodic resume. A second activation cannot
        // extend a running batch, and losing focus drops this timer.
        self.focus_fetch_delay = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = view.update(cx, |view, _| {
                if view.auto_fetch_on_focus && view.window_active {
                    let visible = view.visible_sidebar_repositories();
                    view.workspace.start_focus_fetch(&visible);
                }
            });
        }));
    }

    fn toggle_focus_fetch(&mut self, cx: &mut Context<Self>) {
        self.auto_fetch_on_focus = !self.auto_fetch_on_focus;
        if !self.auto_fetch_on_focus {
            self.focus_fetch_delay = None;
            self.workspace.cancel_focus_fetch();
        }
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn restart_auto_fetch_loop(&mut self, cx: &mut Context<Self>) {
        self.auto_fetch_generation = self.auto_fetch_generation.wrapping_add(1);
        let generation = self.auto_fetch_generation;
        if self.auto_fetch_interval == AutoFetchInterval::Off {
            return;
        }
        cx.spawn(async move |view, cx| {
            // 避开首屏加载 5 秒后再做首次静默检查，避免与启动首屏状态/历史争抢。
            cx.background_executor().timer(Duration::from_secs(5)).await;
            loop {
                let mut keep_going = false;
                let updated = view.update(cx, |view, _| {
                    if view.auto_fetch_generation != generation
                        || view.auto_fetch_interval == AutoFetchInterval::Off
                    {
                        return;
                    }
                    keep_going = true;
                    // Scheduling alone does not change the visible workspace.
                    view.workspace.check_due_auto_fetches();
                });
                if updated.is_err() || !keep_going {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
            }
        })
        .detach();
    }

    fn set_commit_time_format(&mut self, format: CommitTimeFormat, cx: &mut Context<Self>) {
        if self.commit_time_format != format {
            self.commit_time_format = format;
            self.sync_relative_time_ticker(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    fn sync_relative_time_ticker(&mut self, cx: &mut Context<Self>) {
        if self.commit_time_format == CommitTimeFormat::Absolute {
            // Dropping the task cancels its timer, including any pending wake-up.
            self.relative_time_ticker = None;
            return;
        }
        self.relative_time_ticker = Some(cx.spawn(async move |view, cx| {
            let mut last_date = chrono::Local::now().date_naive();
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(60))
                    .await;
                let keep_going = view
                    .update(cx, |view, cx| {
                        if !view.window_active {
                            return;
                        }
                        let now = chrono::Local::now();
                        let today = now.date_naive();
                        let crossed_midnight = today != last_date;
                        last_date = today;
                        let has_recent_minute_commit =
                            view.workspace.commits.iter().take(32).any(|c| {
                                c.timestamp
                                    .is_some_and(|ts| (0..3720).contains(&(now.timestamp() - ts)))
                            });
                        if crossed_midnight || has_recent_minute_commit {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        }));
    }

    pub(super) fn set_auto_fetch_interval(
        &mut self,
        interval: AutoFetchInterval,
        cx: &mut Context<Self>,
    ) {
        if self.auto_fetch_interval == interval {
            return;
        }
        self.auto_fetch_interval = interval;
        self.apply_auto_fetch_settings(cx);
        self.restart_auto_fetch_loop(cx);
    }

    pub(super) fn set_auto_fetch_scope(&mut self, scope: AutoFetchScope, cx: &mut Context<Self>) {
        if self.auto_fetch_scope != scope {
            self.auto_fetch_scope = scope;
            self.apply_auto_fetch_settings(cx);
        }
    }

    fn apply_auto_fetch_settings(&mut self, cx: &mut Context<Self>) {
        self.save_preferences();
        self.workspace
            .set_auto_fetch_activity(self.window_active, self.auto_fetch_background);
        self.workspace
            .dispatch(Action::ConfigureAutoFetch(AutoFetchConfig {
                interval: self.auto_fetch_interval,
                scope: self.auto_fetch_scope,
            }));
        self.workspace.check_due_auto_fetches();
        cx.notify();
    }

    pub(super) fn set_ui_scale(&mut self, scale: u16, window: &mut Window, cx: &mut Context<Self>) {
        let normalized = normalize_ui_scale(scale);
        if self.ui_scale != normalized {
            self.finish_ref_drag(false, cx);
            self.ui_scale = normalized;
            window.set_rem_size(px(16. * (normalized as f32 / 100.)));
            self.sidebar_list_state.remeasure();
            self.file_viewer_ui.remeasure_previews(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn step_ui_scale(
        &mut self,
        delta: i16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = (self.ui_scale as i16 + delta).clamp(90, 130) as u16;
        self.set_ui_scale(next, window, cx);
    }

    pub(super) fn set_diff_side_by_side(&mut self, side_by_side: bool, cx: &mut Context<Self>) {
        self.set_diff_layout(
            if side_by_side {
                DiffLayout::Split
            } else {
                DiffLayout::Unified
            },
            cx,
        );
    }

    fn split_for_width(&self, width: Pixels) -> bool {
        self.diff_layout
            .split_for(f32::from(width), self.ui_scale, self.code_font_size)
    }

    fn set_diff_layout(&mut self, mode: DiffLayout, cx: &mut Context<Self>) {
        if self.diff_layout != mode {
            self.diff_layout = mode;
            self.diff_side_by_side = mode != DiffLayout::Unified;
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    fn sync_code_style_global(&self) {
        code_style::apply_code_style(&CodeStyleSnapshot {
            font_size: self.code_font_size,
            line_height: self.code_line_height,
            font_family: self.code_font_family.clone(),
            tab_size: self.code_tab_size,
            show_whitespace: self.diff_show_whitespace,
            editor_soft_wrap: self.editor_soft_wrap,
            editor_show_line_numbers: self.editor_show_line_numbers,
            editor_show_git_markers: self.editor_show_git_markers,
            editor_show_inline_blame: self.editor_show_inline_blame,
        });
    }

    fn notify_code_views_style_changed(&mut self, cx: &mut Context<Self>) {
        self.file_viewer_ui.invalidate_editor_layouts(cx);
        self.custom_tabs.invalidate_editor_layouts(cx);
        self.file_viewer_ui.remeasure_previews(cx);
    }

    pub(super) fn set_code_font_size(&mut self, size: u16, cx: &mut Context<Self>) {
        let normalized = normalize_code_font_size(size);
        if self.code_font_size != normalized {
            self.code_font_size = normalized;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn step_code_font_size(&mut self, delta: i16, cx: &mut Context<Self>) {
        let next = (self.code_font_size as i16 + delta)
            .clamp(MIN_CODE_FONT_SIZE as i16, MAX_CODE_FONT_SIZE as i16) as u16;
        self.set_code_font_size(next, cx);
    }

    pub(super) fn set_code_line_height(&mut self, lh: CodeLineHeight, cx: &mut Context<Self>) {
        if self.code_line_height != lh {
            self.code_line_height = lh;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_code_font_family(&mut self, family: String, cx: &mut Context<Self>) {
        let trimmed = family.trim().to_owned();
        if self.code_font_family != trimmed {
            self.code_font_family = trimmed;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_code_tab_size(&mut self, tab_size: u8, cx: &mut Context<Self>) {
        let normalized = normalize_tab_size(tab_size);
        if self.code_tab_size != normalized {
            self.code_tab_size = normalized;
            self.sync_code_style_global();
            self.rebuild_active_patches_for_tab_size(cx);
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn reset_code_typography(&mut self, cx: &mut Context<Self>) {
        let tab_changed = self.code_tab_size != DEFAULT_TAB_SIZE;
        self.code_font_size = DEFAULT_CODE_FONT_SIZE;
        self.code_line_height = CodeLineHeight::Default;
        self.code_font_family.clear();
        self.code_tab_size = DEFAULT_TAB_SIZE;
        self.sync_code_style_global();
        if tab_changed {
            self.rebuild_active_patches_for_tab_size(cx);
        }
        self.notify_code_views_style_changed(cx);
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }

    fn rebuild_active_patches_for_tab_size(&mut self, cx: &mut Context<Self>) {
        self.sync_history_view(cx);
        self.sync_daily_view(cx);
        self.sync_stash_view(cx);
        self.sync_shelf_view(cx);
        self.rebuild_custom_diff_patches_for_tab_size(cx);
    }

    pub(super) fn set_diff_ignore_whitespace(&mut self, ignore: bool, cx: &mut Context<Self>) {
        if self.diff_ignore_whitespace != ignore {
            self.diff_ignore_whitespace = ignore;
            self.dispatch(Action::SetDiffIgnoreWhitespace(ignore), cx);
            self.refresh_all_custom_diff_tabs(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn set_diff_show_whitespace(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.diff_show_whitespace != show {
            self.diff_show_whitespace = show;
            self.sync_code_style_global();
            self.notify_code_views_style_changed(cx);
            self.save_preferences();
            self.refresh_app_menus(cx);
            cx.notify();
        }
    }

    pub(super) fn record_editor_default_soft_wrap(&mut self, on: bool) {
        if self.editor_soft_wrap != on {
            self.editor_soft_wrap = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn record_editor_default_line_numbers(&mut self, on: bool) {
        if self.editor_show_line_numbers != on {
            self.editor_show_line_numbers = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn record_editor_default_git_markers(&mut self, on: bool) {
        if self.editor_show_git_markers != on {
            self.editor_show_git_markers = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn record_editor_default_inline_blame(&mut self, on: bool) {
        if self.editor_show_inline_blame != on {
            self.editor_show_inline_blame = on;
            self.sync_code_style_global();
            self.save_preferences();
        }
    }

    pub(super) fn set_editor_default_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_soft_wrap != on {
            self.editor_soft_wrap = on;
            self.sync_code_style_global();
            self.file_viewer_ui.set_editors_soft_wrap(on, cx);
            self.custom_tabs.set_editors_soft_wrap(on, cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_editor_default_line_numbers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_show_line_numbers != on {
            self.editor_show_line_numbers = on;
            self.sync_code_style_global();
            self.file_viewer_ui.set_editors_line_numbers(on, cx);
            self.custom_tabs.set_editors_line_numbers(on, cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_editor_default_git_markers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_show_git_markers != on {
            self.editor_show_git_markers = on;
            self.sync_code_style_global();
            self.file_viewer_ui.set_editors_git_markers(on, cx);
            self.custom_tabs.set_editors_git_markers(on, cx);
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_editor_default_inline_blame(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.editor_show_inline_blame != on {
            self.editor_show_inline_blame = on;
            self.sync_code_style_global();
            let paths = self.file_viewer_ui.set_editors_inline_blame(on, cx);
            if on {
                for path in paths {
                    let needs_load = self
                        .workspace
                        .open_project_files
                        .iter()
                        .find(|f| f.path == path)
                        .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
                    if needs_load {
                        self.dispatch(Action::LoadProjectFileBlame(path), cx);
                    }
                }
            }
            self.save_preferences();
            cx.notify();
        }
    }

    pub(super) fn set_markdown_view_mode(
        &mut self,
        mode: MarkdownViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.markdown_view_mode == mode {
            return;
        }
        self.markdown_view_mode = mode;
        if mode != MarkdownViewMode::Source
            && let Some(active_path) = self.workspace.active_project_file.clone()
        {
            self.ensure_markdown_preview_for_path(&active_path, window, cx);
        }
        if mode == MarkdownViewMode::Preview {
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.replace_bar_open = false;
            self.file_viewer_ui.goto_bar_open = false;
            self.focus_markdown_preview(window, cx);
        }
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn toggle_markdown_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_active_md = self
            .workspace
            .active_project_file
            .as_deref()
            .is_some_and(githalo::markdown::is_markdown_path);
        if !is_active_md {
            return;
        }
        let next = match self.markdown_view_mode {
            MarkdownViewMode::Split => MarkdownViewMode::Preview,
            MarkdownViewMode::Preview | MarkdownViewMode::Source => MarkdownViewMode::Split,
        };
        self.set_markdown_view_mode(next, window, cx);
    }

    pub(super) fn toggle_markdown_toc(&mut self, cx: &mut Context<Self>) {
        self.markdown_show_toc = !self.markdown_show_toc;
        self.file_viewer_ui
            .set_markdown_toc_visible(self.markdown_show_toc, cx);
        self.save_preferences();
        cx.notify();
    }

    pub(super) fn diff_mode_toggle(&self, id: &'static str, cx: &mut Context<Self>) -> Div {
        self.diff_mode_toggle_for(id, self.diff_side_by_side, false, cx)
    }

    fn diff_mode_toggle_for(
        &self,
        id: &'static str,
        split: bool,
        show_auto: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        // In automatic mode the measured layout is not a second selection.
        let auto = show_auto && self.diff_layout == DiffLayout::Auto;
        diff_toggle_group()
            .when(show_auto, |d| {
                d.child(
                    diff_toggle_option((id, 2usize), auto, true)
                        .px(px(7.))
                        .aria_label(tr!(DIFF_AUTO_WIDTH))
                        .tooltip(tooltip(
                            tr!(SETTINGS_COMPARE_OLD_NEW_SIDE_SIDE_INLINE_WORD_HIGHLIGHTS)
                                .to_owned(),
                        ))
                        .child(tr!(DIFF_AUTO))
                        .on_click(
                            cx.listener(|v, _, _, cx| v.set_diff_layout(DiffLayout::Auto, cx)),
                        ),
                )
            })
            .child(
                diff_toggle_option((id, 0usize), !auto && split, true)
                    .aria_label(tr!(WINDOW_SIDE_SIDE))
                    .child(tr!(WINDOW_SPLIT))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_diff_side_by_side(true, cx);
                    })),
            )
            .child(
                diff_toggle_option((id, 1usize), !auto && !split, true)
                    .aria_label(tr!(WINDOW_UNIFIED_DIFF))
                    .child(tr!(COMMON_UNIFIED))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_diff_side_by_side(false, cx);
                    })),
            )
    }

    fn diff_context_toggle(
        &self,
        id: &'static str,
        mode: impl Into<history::context::Mode>,
        enabled: bool,
        disabled_tip: Option<&'static str>,
        on_change: impl Fn(&mut Self, bool, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        use history::context::Mode;
        let mode = mode.into();
        let full_selected = enabled && matches!(mode, Mode::Full);
        let expanded = matches!(mode, Mode::Expanded(_));
        let on_change = Rc::new(on_change);
        let on_full = on_change.clone();
        let on_changes = on_change;
        let full_btn = diff_toggle_option((id, 0usize), full_selected, enabled)
            .aria_label(tr!(WINDOW_FULL_FILE))
            .when(enabled, |btn| {
                btn.tooltip(tooltip(
                    tr!(WINDOW_SHOW_FULL_FILE_CONTENTS_COMPLETE_CONTEXT).to_owned(),
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    on_full(view, true, cx);
                }))
            })
            .when(!enabled, |btn| {
                btn.when_some(disabled_tip, |b, tip| b.tooltip(tooltip(tip.to_owned())))
            })
            .child(tr!(WINDOW_FULL_FILE));
        // After expanding individual hunks the second button is a collapse action.
        let changes_btn = diff_toggle_option((id, 1usize), !expanded && !full_selected, enabled)
            .aria_label(if expanded {
                tr!(LOG_CONTEXT_COLLAPSE)
            } else {
                tr!(WINDOW_CHANGES_ONLY)
            })
            .when(expanded, |s| {
                s.text_color(rgb(theme().brand_text))
                    .font_weight(FontWeight::MEDIUM)
            })
            .when(enabled, |btn| {
                btn.tooltip(tooltip(
                    if expanded {
                        tr!(LOG_CONTEXT_COLLAPSE_HINT)
                    } else {
                        tr!(WINDOW_SHOW_ONLY_CHANGED_HUNKS_COMPACT_3_LINE_CONTEXT)
                    }
                    .to_owned(),
                ))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Mode::Expanded(tab) = mode {
                        view.collapse_context(tab, cx);
                    } else {
                        on_changes(view, false, cx);
                    }
                }))
            })
            .child(if expanded {
                tr!(LOG_CONTEXT_COLLAPSE)
            } else {
                tr!(WINDOW_CHANGES)
            });
        diff_toggle_group()
            .when(!enabled, |row| row.opacity(0.45))
            .child(full_btn)
            .child(changes_btn)
    }

    pub(super) fn diff_whitespace_controls(
        &self,
        id: &'static str,
        allow_ignore_ws: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let ignore_on = self.diff_ignore_whitespace;
        let show_on = self.diff_show_whitespace;
        let mut group = diff_toggle_group().gap(px(1.5));

        if allow_ignore_ws {
            group = group.child(
                diff_toggle_option((id, 0usize), ignore_on, true)
                    .px(px(7.))
                    .aria_label(tr!(WINDOW_IGNORE_WHITESPACE_CHANGES))
                    .tooltip(tooltip(
                        tr!(WINDOW_IGNORE_ALL_WHITESPACE_INDENTATION_CHANGES_IGNORE_ALL_SPACE)
                            .to_owned(),
                    ))
                    .child(tr!(WINDOW_IGNORE_WS))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.set_diff_ignore_whitespace(!view.diff_ignore_whitespace, cx);
                    })),
            );
        }

        group.child(
            diff_toggle_option((id, 1usize), show_on, true)
                .px(px(7.))
                .aria_label(tr!(COMMON_SHOW_WHITESPACE_CHARACTERS))
                .tooltip(tooltip(
                    tr!(WINDOW_VISUALIZE_SPACES_TABS_TRAILING_WHITESPACE).to_owned(),
                ))
                .child(tr!(WINDOW_WS))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
                })),
        )
    }

    fn whitespace_options(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        [
            overlay::menu_item(
                "diff-ignore-ws",
                checked_option(
                    self.diff_ignore_whitespace,
                    tr!(WINDOW_IGNORE_WHITESPACE_CHANGES_WINDOW),
                ),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.set_diff_ignore_whitespace(!view.diff_ignore_whitespace, cx);
                },
            ),
            overlay::menu_item(
                "diff-show-ws",
                checked_option(self.diff_show_whitespace, tr!(WINDOW_SHOW_WHITESPACE)),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
                },
            ),
        ]
    }

    pub(super) fn diff_ignored_whitespace_empty(
        &self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .px(px(24.))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme().muted))
                    .child(tr!(
                        WINDOW_ONLY_WHITESPACE_OR_INDENTATION_CHANGES_FILE_IGNORE
                    )),
            )
            .child(
                text_button((id, 0usize), tr!(WINDOW_SHOW_ALL_CHANGES), true).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.set_diff_ignore_whitespace(false, cx);
                    }),
                ),
            )
            .into_any_element()
    }

    fn should_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.data_switching() && !self.allow_window_close {
            return false;
        }
        match window_close_action(
            self.allow_window_close,
            self.fullscreen_diff.is_some(),
            || self.file_viewer_ui.has_dirty_editors(cx),
        ) {
            WindowCloseAction::ExitFullscreenDiff => self.exit_fullscreen_diff(window, cx),
            WindowCloseAction::ConfirmUnsaved => {
                self.open_confirmation(
                    Dialog::UnsavedChanges(PendingDirtyAction::CloseWindow),
                    window,
                    cx,
                );
            }
            WindowCloseAction::QuitApp => self.quit_app(cx),
            WindowCloseAction::CloseWindow => {
                self.flush_window_placement();
                self.destroy_popup_menu(cx);
                return true;
            }
        }
        false
    }

    fn titlebar_shell(&self, _cx: &mut Context<Self>) -> Div {
        let bar = div()
            .h(rems(toolbar::TITLEBAR_HEIGHT))
            .flex_shrink_0()
            .pl(px(toolbar::TITLEBAR_LEFT))
            .pr(px(toolbar::TITLEBAR_RIGHT))
            .flex()
            .items_center()
            .bg(rgb(theme().chrome));
        #[cfg(target_os = "linux")]
        let bar = self.linux_window.titlebar(bar, _cx);
        bar
    }

    pub(super) fn fullscreen_header_shell(&self, cx: &mut Context<Self>) -> Div {
        self.titlebar_shell(cx)
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(self.fullscreen_back_button(cx))
            .child(vertical_rule())
    }

    fn titlebar_drag_region(&self) -> Div {
        let area = div().flex_1().h_full().min_w(px(24.));
        #[cfg(target_os = "macos")]
        let area = area.on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        });
        #[cfg(target_os = "linux")]
        let area = self.linux_window.drag_region(area);
        area
    }

    pub(super) fn fullscreen_drag_region(&self) -> Div {
        self.titlebar_drag_region()
            .min_w(px(32.))
            .flex()
            .items_center()
            .gap(px(6.))
            .overflow_hidden()
    }

    fn fullscreen_back_button(&self, cx: &mut Context<Self>) -> Control {
        let t = theme();
        div()
            .id("exit-fullscreen-diff")
            .role(Role::Button)
            .aria_label(tr!(WINDOW_BACK))
            .tab_index(0)
            .tooltip(tooltip(
                tr!(WINDOW_BACK_MAIN_VIEW_EXIT_FULLSCREEN_ESC).to_owned(),
            ))
            .h(px(23.))
            .pl(px(5.))
            .pr(px(8.))
            .gap(px(3.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(t.border_strong))
            .bg(rgb(t.card))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(t.text))
            .map(|b| Control::new(b, true, Tone::Tool))
            .child(icon_sized(Icon::ChevronLeft, t.muted, 13.))
            .child(tr!(WINDOW_BACK))
            .on_click(cx.listener(|view, _, window, cx| {
                view.exit_fullscreen_diff(window, cx);
            }))
    }

    fn source_current_full_context(&self, source: FullscreenDiffSource) -> bool {
        match source {
            FullscreenDiffSource::Commit => self.workspace.diff_full_context,
            FullscreenDiffSource::Working => self.workspace.daily.diff_full_context,
            FullscreenDiffSource::Stash => self.workspace.stashes.diff_full_context,
            FullscreenDiffSource::Shelf => false,
            FullscreenDiffSource::CustomTab(tab_id) => self.custom_diff_tab_full_context(tab_id),
        }
    }

    fn set_fullscreen_source_full_context(
        &mut self,
        source: FullscreenDiffSource,
        full_context: bool,
        cx: &mut Context<Self>,
    ) {
        match source {
            FullscreenDiffSource::Commit => {
                self.dispatch(Action::SetDiffFullContext(full_context), cx);
            }
            FullscreenDiffSource::Working => {
                self.dispatch(
                    Action::Daily(DailyAction::SetDiffFullContext(full_context)),
                    cx,
                );
            }
            FullscreenDiffSource::Stash => {
                self.dispatch(
                    Action::Stash(Box::new(StashAction::SetDiffFullContext(full_context))),
                    cx,
                );
            }
            FullscreenDiffSource::Shelf => {}
            FullscreenDiffSource::CustomTab(tab_id) => {
                self.set_custom_diff_full_context(tab_id, full_context, cx);
            }
        }
    }

    pub(super) fn enter_fullscreen_diff(
        &mut self,
        source: FullscreenDiffSource,
        full_context: bool,
        target_line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.fullscreen_diff == Some(FullscreenDiffSource::Commit)
            && source != FullscreenDiffSource::Commit
        {
            self.end_commit_reader();
            if let Some(original) = self.fullscreen_restore_full_context.take()
                && original != self.workspace.diff_full_context
            {
                self.set_fullscreen_source_full_context(FullscreenDiffSource::Commit, original, cx);
            }
        }
        let prev_full = self.source_current_full_context(source);
        if self.fullscreen_diff != Some(source) && source == FullscreenDiffSource::Commit {
            self.begin_commit_reader(window, cx);
        }
        if self.fullscreen_diff.is_none() || self.fullscreen_restore_full_context.is_none() {
            self.fullscreen_restore_full_context = Some(prev_full);
        }
        self.fullscreen_diff = Some(source);
        self.fullscreen_pending_line =
            if source == FullscreenDiffSource::Working && !prev_full && full_context {
                let visible = self.capture_working_viewport();
                target_line.or(visible)
            } else {
                target_line
            };
        if prev_full != full_context {
            self.set_fullscreen_source_full_context(source, full_context, cx);
        } else {
            self.sync_commit_reader(cx);
            self.apply_pending_fullscreen_scroll(source);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn exit_fullscreen_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.end_commit_reader();
        let source = self.fullscreen_diff.take();
        let restore = self.fullscreen_restore_full_context.take();
        self.fullscreen_pending_line = None;
        if let (Some(src), Some(original)) = (source, restore)
            && (!original || src == FullscreenDiffSource::Commit)
            && original != self.source_current_full_context(src)
        {
            self.set_fullscreen_source_full_context(src, original, cx);
        }
        if let Some(FullscreenDiffSource::CustomTab(id)) = source
            && self.resume_comparison(id, window, cx)
        {
            return;
        }
        focus.as_ref().unwrap_or(&self.focus).focus(window, cx);
        cx.notify();
    }

    pub(super) fn apply_pending_fullscreen_scroll(&mut self, source: FullscreenDiffSource) {
        if self.fullscreen_diff != Some(source) {
            return;
        }
        let Some(target_line) = self.fullscreen_pending_line else {
            return;
        };
        match source {
            FullscreenDiffSource::Commit => {
                if !self.workspace.diff_loading
                    && let Some(patch) = self.history_details.patch_ref()
                    && let Some(row) =
                        patch.row_for_new_line(target_line, self.diff_side_by_side, true)
                {
                    self.diff_scroll.scroll_to_item(row, ScrollStrategy::Center);
                    self.fullscreen_pending_line = None;
                }
            }
            FullscreenDiffSource::Working => {
                self.scroll_fullscreen_working_diff_to_line(target_line);
            }
            FullscreenDiffSource::Stash => {
                self.scroll_fullscreen_stash_diff_to_line(target_line);
            }
            FullscreenDiffSource::Shelf => {
                self.scroll_fullscreen_shelf_diff_to_line(target_line);
            }
            FullscreenDiffSource::CustomTab(tab_id) => {
                self.scroll_fullscreen_custom_diff_to_line(tab_id, target_line);
            }
        }
    }

    fn render_fullscreen_diff(
        &self,
        source: FullscreenDiffSource,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        match source {
            FullscreenDiffSource::Commit => self.render_fullscreen_commit_diff(width, cx),
            FullscreenDiffSource::Working => self.render_fullscreen_working_diff(width, cx),
            FullscreenDiffSource::Stash => self.render_fullscreen_stash_diff(cx),
            FullscreenDiffSource::Shelf => self.render_fullscreen_shelf_diff(cx),
            FullscreenDiffSource::CustomTab(tab_id) => {
                self.render_fullscreen_custom_diff(tab_id, width, cx)
            }
        }
    }

    fn main_pane(&self) -> MainPane {
        if let Some(source) = self.fullscreen_diff {
            return MainPane::Fullscreen(source);
        }
        MainPane::resolve(
            self.workspace.panel,
            self.task_workspace_active,
            self.stash_sub_tab,
            self.custom_tabs.active_id,
            self.commit_diff_expanded && self.workspace.selected_file.is_some(),
            self.workspace.active_project_file.is_some(),
        )
    }

    fn diff_selection_host(&self, cx: &mut Context<Self>) -> history::DiffSelectionHost {
        // Only an interactive text diff can receive selection commands. A hidden
        // details dock, an image or a compact composer may keep a cached patch.
        self.rendered_diff.set(self.main_pane().diff_source());
        let activate_view = cx.entity().downgrade();
        let menu_view = cx.entity().downgrade();
        history::DiffSelectionHost {
            context: None,
            on_activate: Rc::new(move |patch, window, app| {
                let _ = activate_view.update(app, |view, cx| {
                    view.activate_diff_patch(patch, window, cx);
                });
            }),
            on_context_menu: Rc::new(move |patch, side, clicked_row, anchor, window, app| {
                let _ = menu_view.update(app, |view, cx| {
                    view.open_diff_text_menu(patch, side, clicked_row, anchor, window, cx);
                });
            }),
        }
    }

    fn activate_diff_patch(
        &mut self,
        patch: &Rc<history::ParsedPatch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.active_diff_patch.as_ref().and_then(Weak::upgrade)
            && !Rc::ptr_eq(&prev, patch)
        {
            prev.selection.clear();
        }
        self.active_diff_patch = Some(Rc::downgrade(patch));
        self.focus.focus(window, cx);
    }

    fn custom_diff_patch_by_id(&self, tab_id: u64) -> Option<Rc<history::ParsedPatch>> {
        self.custom_tabs
            .find(tab_id)
            .and_then(|tab| match &tab.kind {
                change_menu::CustomMainTabKind::Diff { patch, .. } => patch.clone(),
                change_menu::CustomMainTabKind::RepoVersion { .. } => None,
            })
    }

    fn resolve_active_diff_patch(&self) -> Option<Rc<history::ParsedPatch>> {
        let source = self.main_pane().visible_diff(self.rendered_diff.get())?;
        match source {
            FullscreenDiffSource::Commit => self.history_details.patch_rc(),
            FullscreenDiffSource::Working => self.daily_ui.working_patch_rc(),
            FullscreenDiffSource::Stash => self.stash_ui.patch_rc(),
            FullscreenDiffSource::Shelf => self.shelf_ui.patch_rc(),
            FullscreenDiffSource::CustomTab(tab_id) => self.custom_diff_patch_by_id(tab_id),
        }
    }

    fn copy_with_feedback(&self, text: String, feedback: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        // Use the independent hint bar. Copying must not displace Git errors,
        // invalidate the log, or schedule a new detail read.
        self.hovered_hint_bar.update(cx, |bar, cx| {
            bar.feedback = Some((
                feedback,
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1400))
                        .await;
                    let _ = weak.update(cx, |bar, cx| {
                        bar.feedback = None;
                        cx.notify();
                    });
                }),
            ));
            cx.notify();
        });
    }

    pub(super) fn copy_diff_text_to_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        let line_count = text.split('\n').count();
        self.notice = Some(if line_count > 1 {
            tr_format!(WindowCopiedLines, line_count)
        } else {
            tr!(WINDOW_COPIED_SELECTION).to_owned()
        });
        cx.notify();
    }

    pub(super) fn try_copy_diff_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(patch) = self.resolve_active_diff_patch() else {
            return false;
        };
        self.copy_patch_selection(&patch, cx)
    }

    fn copy_patch_selection(
        &mut self,
        patch: &history::ParsedPatch,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(text) = patch.selected_text() {
            self.copy_diff_text_to_clipboard(text, cx);
            return true;
        }
        if let Some((side, row)) = patch.selection.caret_row()
            && let Some(line) = patch.code_line_at(side, row)
        {
            self.copy_diff_text_to_clipboard(line, cx);
            return true;
        }
        false
    }

    pub(super) fn try_select_all_diff(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(patch) = self.resolve_active_diff_patch() else {
            return false;
        };
        let split = if self
            .history_details
            .patch_rc()
            .is_some_and(|p| Rc::ptr_eq(&p, &patch))
        {
            self.history_details.rendered_split.get()
        } else {
            self.diff_side_by_side
        };
        Self::select_patch_text(&patch, split, cx)
    }

    fn select_patch_text(
        patch: &history::ParsedPatch,
        split: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let preferred_side = if !split {
            history::DiffSelectionSide::Unified
        } else {
            patch
                .selection
                .active_side()
                .filter(|s| {
                    matches!(
                        s,
                        history::DiffSelectionSide::SplitLeft
                            | history::DiffSelectionSide::SplitRight
                    )
                })
                .unwrap_or(history::DiffSelectionSide::SplitRight)
        };
        if patch.select_all_for_side(preferred_side) {
            cx.notify();
            return true;
        }
        if split
            && preferred_side == history::DiffSelectionSide::SplitRight
            && patch.select_all_for_side(history::DiffSelectionSide::SplitLeft)
        {
            cx.notify();
            return true;
        }
        false
    }

    fn open_diff_text_menu(
        &mut self,
        patch: Rc<history::ParsedPatch>,
        side: history::DiffSelectionSide,
        clicked_row: Option<usize>,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            return;
        }
        self.open_menu(
            MenuKind::DiffText {
                patch,
                side,
                clicked_row,
            },
            anchor,
            window,
            cx,
        );
    }

    pub(super) fn set_theme(
        &mut self,
        pref: ThemePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_pref = pref;
        let window_override = match pref {
            ThemePreference::System => None,
            ThemePreference::Dark => Some(WindowAppearance::Dark),
            ThemePreference::Light => Some(WindowAppearance::Light),
        };
        cx.set_window_appearance(window_override);
        let mode = match pref {
            ThemePreference::System => {
                // On macOS clearing the override may notify `observe_window_appearance` asynchronously;
                // resolve synchronously via OS preference so the UI updates on the exact same frame.
                if cfg!(target_os = "macos") {
                    app_theme::detect_system_theme()
                } else {
                    theme_mode_from_appearance(window.appearance())
                }
            }
            ThemePreference::Dark => ThemeMode::Dark,
            ThemePreference::Light => ThemeMode::Light,
        };
        self.save_preferences();
        self.apply_effective_theme(mode, cx);
        self.refresh_app_menus(cx);
        cx.notify();
    }

    pub(super) fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if app_theme::is_light() {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        self.set_theme(next, window, cx);
    }

    fn apply_effective_theme(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        if app_theme::current_theme() == mode {
            return;
        }
        app_theme::set_theme(mode);
        self.file_viewer_ui.rehighlight_all(cx);
        self.rehighlight_edit_baseline(cx);
        self.rehighlight_custom_tabs(cx);
        if let Some((patch, job)) = self.history_details.rehighlight_patch() {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        if let Some(patch) = self.daily_ui.working_patch_ref() {
            self.schedule_patch_highlight(patch, patch.prepare_rehighlight(), cx);
        }
        if let Some((patch, job)) = self.stash_ui.rehighlight_patch() {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        if let Some((patch, job)) = self.shelf_ui.rehighlight_patch() {
            self.schedule_patch_highlight(&patch, Some(job), cx);
        }
        cx.notify();
    }

    pub(super) fn set_language(&mut self, pref: LanguagePreference, cx: &mut Context<Self>) {
        self.language_pref = pref;
        let previous = i18n::current_locale();
        if i18n::apply_preference(pref) != previous {
            self.notice = None;
            self.workspace.on_language_changed();
        }
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }

    pub(super) fn open_stash_panel(
        &mut self,
        sub_tab: Option<StashSubTab>,
        cx: &mut Context<Self>,
    ) {
        let next_sub = match sub_tab {
            Some(tab) => tab,
            None => {
                let stash_empty = self
                    .stash_snapshot()
                    .is_some_and(|s| s.entries().is_empty());
                let shelf_empty = self
                    .shelf_snapshot()
                    .is_some_and(|s| s.entries().is_empty());
                match self.stash_sub_tab {
                    StashSubTab::Stash if stash_empty && !shelf_empty => StashSubTab::Shelf,
                    StashSubTab::Shelf if shelf_empty && !stash_empty => StashSubTab::Stash,
                    other => other,
                }
            }
        };
        self.stash_sub_tab = next_sub;
        self.dispatch(Action::ShowPanel(Panel::Stash), cx);
        self.refresh_app_menus(cx);
    }

    fn dispatch(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.data_switching() {
            return;
        }
        if action.cancels_commit_location() {
            self.snapshot.cancel_reveal();
            self.history_details.cancel_file_location();
            self.cancel_tab_file();
        }
        if matches!(
            &action,
            Action::PreviewProjectFile(_)
                | Action::OpenProjectFile(_)
                | Action::ActivateProjectFile(_)
                | Action::ShowPanel(_)
                | Action::CloseProjectFile(_)
        ) {
            self.main_tabs.reveal();
            self.expect_navigation_paint(cx);
        }
        if matches!(action, Action::PreviewProjectFile(_)) {
            // A file preview does not change history, the index or task panels.
            self.workspace.dispatch(action);
            self.sync_file_viewer(None, cx);
            cx.notify();
            return;
        }
        if let Action::ShowPanel(panel) = &action {
            self.set_hovered_hint(None, cx);
            self.dismiss_group_inspection(cx);
            self.task_workspace_active = matches!(panel, Panel::Commit | Panel::Stash);
            self.compact_history_details = false;
            self.daily_ui.compact_composer_open = false;
        }
        self.workspace.dispatch(action);
        self.sync_after_dispatch(cx);
    }
    fn sync_after_dispatch(&mut self, cx: &mut Context<Self>) {
        self.sync_recovery_check(cx);
        self.sync_history_view(cx);
        self.sync_branches_panel(None, cx);
        self.ensure_branches_loaded_if_visible(cx);
        self.sync_file_viewer(None, cx);
        self.preview_first_task_file();
        self.sync_daily_view(cx);
        self.sync_stash_view(cx);
        self.sync_shelf_view(cx);
        self.sync_worktrees_view(cx);
        self.sync_conflict_attention(cx);
        self.sync_rebase_dialog(cx);
        self.sync_worktree_sync_dialog(cx);
        cx.notify();
    }

    fn sync_conflict_attention(&mut self, cx: &mut Context<Self>) {
        let seq = self.workspace.repo_ops.conflict_attention_seq;
        if seq == self.last_handled_conflict_seq {
            return;
        }
        self.last_handled_conflict_seq = seq;
        if self
            .workspace
            .repo_ops
            .conflict_attention_target
            .as_ref()
            .is_some_and(|target| Some(target) == self.active_worktree())
        {
            self.workspace.daily.selection = None;
            self.workspace.daily.diff = None;
            if self.workspace.panel != Panel::Commit || !self.task_workspace_active {
                self.task_workspace_active = true;
                self.compact_history_details = false;
                self.daily_ui.compact_composer_open = false;
                self.workspace.dispatch(Action::ShowPanel(Panel::Commit));
                self.sync_daily_view(cx);
            }
            self.refresh_app_menus(cx);
        }
    }

    fn preview_first_task_file(&mut self) {
        if !self.task_workspace_active {
            return;
        }
        match self.workspace.panel {
            Panel::Commit => {
                let state = &self.workspace.daily;
                if !state.changes_loading
                    && state.selection.is_none()
                    && let Some(snapshot) = &state.changes
                {
                    use githalo::staging::{ChangeKind, DiffSide};
                    if let Some((side, file)) = snapshot
                        .unstaged
                        .iter()
                        .find(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
                        .map(|f| (DiffSide::Unstaged, f))
                        .or_else(|| {
                            snapshot
                                .staged
                                .iter()
                                .find(|f| matches!(f.kind, ChangeKind::Conflicted(_)))
                                .map(|f| (DiffSide::Staged, f))
                        })
                        .or_else(|| {
                            self.active_merge()
                                .and_then(|_| snapshot.staged.first())
                                .map(|f| (DiffSide::Staged, f))
                        })
                        .or_else(|| snapshot.unstaged.first().map(|f| (DiffSide::Unstaged, f)))
                        .or_else(|| snapshot.staged.first().map(|f| (DiffSide::Staged, f)))
                    {
                        self.workspace
                            .dispatch(Action::Daily(DailyAction::OpenChange {
                                snapshot: snapshot.clone(),
                                side,
                                path: file.path.clone(),
                            }));
                    }
                }
            }
            Panel::Stash => match self.stash_sub_tab {
                StashSubTab::Stash => {
                    let state = &self.workspace.stashes;
                    if !state.loading
                        && !state.files_loading
                        && state.selected_file.is_none()
                        && state.error.is_none()
                        && let (Some(entry), Some(file)) = (&state.selected, state.files.first())
                    {
                        self.workspace.dispatch(Action::Stash(Box::new(
                            githalo::workspace::StashAction::SelectFile {
                                entry: entry.clone(),
                                file: file.clone(),
                            },
                        )));
                    }
                }
                StashSubTab::Shelf => {
                    let state = &self.workspace.shelves;
                    if !state.loading
                        && !state.diff_loading
                        && state.diff.is_none()
                        && state.error.is_none()
                        && let Some(entry) = &state.selected
                        && let Some(file) =
                            state.selected_file.as_ref().or_else(|| entry.files.first())
                    {
                        self.workspace.dispatch(Action::Shelf(Box::new(
                            githalo::workspace::ShelfAction::SelectFile {
                                entry: entry.clone(),
                                file: file.clone(),
                            },
                        )));
                    }
                }
            },
            _ => {}
        }
    }

    fn sync_history_view(&mut self, cx: &mut Context<Self>) {
        self.history_details
            .sync_log(&self.workspace, &mut self.log_scroll);
        self.reveal_file_commit(cx);
        let (selection, job) =
            self.history_details
                .update_async(&mut self.workspace, &mut self.reader, cx);
        self.sync_snapshot(cx);
        if let Some(patch) = self.history_details.patch_ref() {
            self.schedule_patch_highlight(patch, job, cx);
        }
        if selection.worktree {
            self.project_scroll = UniformListScrollHandle::new();
        }
        if selection.commit {
            self.change_scroll = UniformListScrollHandle::new();
            self.commit_refs_scroll = UniformListScrollHandle::new();
        }
        if let Some(row) = selection.located_row {
            self.change_scroll
                .scroll_to_item_strict(row, gpui::ScrollStrategy::Center);
        }
        if selection.file {
            self.set_hovered_hint(None, cx);
            self.diff_scroll = UniformListScrollHandle::new();
            self.commit_diff_block_idx = 0;
        }
        self.sync_commit_reader(cx);
        self.apply_pending_fullscreen_scroll(FullscreenDiffSource::Commit);
    }

    fn dismiss_search(
        &self,
        input: &Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if input.read(cx).is_composing() {
            return;
        }
        if input.read(cx).text().is_empty() {
            self.focus.focus(window, cx);
        } else {
            input.update(cx, |field, cx| field.clear(window, cx));
        }
    }

    fn select_repo(
        &mut self,
        id: WorktreeId,
        group: Option<Option<GroupId>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_tab(id, group, false, None, window, cx);
    }

    pub(super) fn select_linked_worktree(
        &mut self,
        path: Option<PathBuf>,
        open_commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_target = match &path {
            None => self.workspace.active_linked.is_none(),
            Some(p) => self.active_worktree().is_some_and(|t| &t.root == p),
        };
        if same_target {
            if open_commit {
                self.dispatch(Action::ShowPanel(Panel::Commit), cx);
                self.refresh_app_menus(cx);
            }
            return;
        }
        if self.file_viewer_ui.has_dirty_editors(cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::SwitchLinkedWorktree {
                    path,
                    open_commit,
                }),
                window,
                cx,
            );
            return;
        }
        self.force_select_linked_worktree(path, open_commit, window, cx);
    }

    pub(super) fn force_select_linked_worktree(
        &mut self,
        path: Option<PathBuf>,
        open_commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.commit_diff_expanded = false;
        self.discard_comparison(cx);
        self.end_commit_reader();
        self.fullscreen_diff = None;
        self.fullscreen_restore_full_context = None;
        self.fullscreen_pending_line = None;
        self.pending_open_new_branch = false;
        self.pending_open_stash_save = false;
        self.custom_tabs.clear();
        self.search
            .update(cx, |search, cx| search.clear(window, cx));
        self.branches_ui
            .search
            .update(cx, |search, cx| search.clear(window, cx));
        self.file_viewer_ui
            .tree_filter
            .update(cx, |search, cx| search.clear(window, cx));
        self.file_viewer_ui
            .find_input
            .update(cx, |search, cx| search.clear(window, cx));
        self.dispatch(Action::SelectLinkedWorktree(path), cx);
        if open_commit {
            self.dispatch(Action::ShowPanel(Panel::Commit), cx);
            self.refresh_app_menus(cx);
        }
    }

    pub(super) fn request_quit_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data_switching() {
            return;
        }
        if self.file_viewer_ui.has_dirty_editors(cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::QuitApp),
                window,
                cx,
            );
            return;
        }
        self.quit_app(cx);
    }

    fn quit_app(&mut self, cx: &mut Context<Self>) {
        self.allow_window_close = true;
        // On macOS let app termination dispose of the cached panel as well.
        #[cfg(not(target_os = "macos"))]
        self.destroy_popup_menu(cx);
        cx.quit();
    }

    pub(super) fn request_restart_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needs_guard = matches!(
            &self.app_update,
            updater_ui::AppUpdateState::ReadyToRestart { prepared }
                if prepared.can_in_place_restart()
        );
        if needs_guard && self.file_viewer_ui.has_dirty_editors(cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::RestartUpdate),
                window,
                cx,
            );
            return;
        }
        if needs_guard {
            self.allow_window_close = true;
            self.destroy_popup_menu(cx);
        }
        self.install_prepared_update(window, cx);
    }

    fn apply_pending_dirty_action_now(
        &mut self,
        action: PendingDirtyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PendingDirtyAction::CloseFile(path) => {
                self.force_close_project_file(path, cx);
            }
            PendingDirtyAction::ReloadFile(path) => {
                self.force_reload_project_file(path, cx);
            }
            PendingDirtyAction::SwitchRepo(request) => {
                self.apply_tab_switch(request, window, cx);
            }
            PendingDirtyAction::SwitchLinkedWorktree { path, open_commit } => {
                self.force_select_linked_worktree(path, open_commit, window, cx);
            }
            PendingDirtyAction::SyncWorktree { path } => {
                self.force_open_sync_worktree_for(path, window, cx);
            }
            PendingDirtyAction::CloseWindow => {
                self.allow_window_close = true;
                if self.should_close_window(window, cx) {
                    window.remove_window();
                }
            }
            PendingDirtyAction::QuitApp => self.quit_app(cx),
            PendingDirtyAction::RestartUpdate => {
                self.allow_window_close = true;
                self.destroy_popup_menu(cx);
                self.install_prepared_update(window, cx);
            }
        }
    }

    fn execute_pending_dirty_action(
        &mut self,
        action: PendingDirtyAction,
        save_first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        if !save_first {
            self.apply_pending_dirty_action_now(action, window, cx);
            return;
        }
        let saves = match &action {
            PendingDirtyAction::CloseFile(path) | PendingDirtyAction::ReloadFile(path) => self
                .file_viewer_ui
                .collect_dirty_save_for_path(path, cx)
                .into_iter()
                .collect(),
            _ => self.file_viewer_ui.collect_dirty_saves(cx),
        };
        if saves.is_empty() {
            self.apply_pending_dirty_action_now(action, window, cx);
            return;
        }
        self.save_editor_changes(saves, Some(action), window, cx);
    }

    fn show_editor_save_error(&mut self, err: String, window: &mut Window, cx: &mut Context<Self>) {
        // The dialog owns this error. A second copy in the status
        // bar would keep claiming edits are pending after reload.
        if self.workspace.message.as_ref() == Some(&err) {
            self.workspace.message = None;
        }
        self.open_confirmation(
            Dialog::ErrorDetail {
                title: tr!(WINDOW_FAILED_SAVE_FILE).to_owned(),
                content: err,
            },
            window,
            cx,
        );
    }

    fn save_editor_changes(
        &mut self,
        saves: Vec<project_files::ProjectFileSave>,
        action: Option<PendingDirtyAction>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let reply = self.workspace.save_project_files(saves);
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(result) = reply.recv().await else {
                return;
            };
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.active_worktree() != Some(&target) {
                        return;
                    }
                    if let Err(err) = result {
                        view.show_editor_save_error(err, window, cx);
                    } else if let Some(action) = action {
                        // Never close on edits made while the save was in flight.
                        let dirty = match &action {
                            PendingDirtyAction::CloseFile(path)
                            | PendingDirtyAction::ReloadFile(path) => {
                                view.file_viewer_ui.is_dirty(path, cx)
                            }
                            _ => view.file_viewer_ui.has_dirty_editors(cx),
                        };
                        if !dirty {
                            view.apply_pending_dirty_action_now(action, window, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn unsaved_changes_dialog(&self, action: &PendingDirtyAction, cx: &mut Context<Self>) -> Div {
        let dirty_paths: Vec<PathBuf> = match action {
            PendingDirtyAction::CloseFile(path) | PendingDirtyAction::ReloadFile(path) => {
                vec![path.clone()]
            }
            _ => self.file_viewer_ui.dirty_editor_paths(cx),
        };
        let count = dirty_paths.len().max(1);
        let desc = match action {
            PendingDirtyAction::CloseFile(_) => {
                tr!(WINDOW_FILE_HAS_UNSAVED_CHANGES_SAVE_BEFORE_CLOSING_TAB).to_owned()
            }
            PendingDirtyAction::ReloadFile(_) => {
                tr!(WINDOW_FILE_HAS_UNSAVED_CHANGES_RELOADING_DISK_WILL).to_owned()
            }
            PendingDirtyAction::SwitchRepo(_)
            | PendingDirtyAction::SwitchLinkedWorktree { .. }
            | PendingDirtyAction::SyncWorktree { .. } => {
                tr_format!(WindowUnsavedSwitch, count)
            }
            PendingDirtyAction::CloseWindow => {
                tr_format!(WindowUnsavedClose, count)
            }
            PendingDirtyAction::QuitApp => {
                tr_format!(WindowUnsavedQuit, count)
            }
            PendingDirtyAction::RestartUpdate => {
                tr_format!(WindowUnsavedRestart, count)
            }
        };
        let is_reload = matches!(action, PendingDirtyAction::ReloadFile(_));
        let discard_action = action.clone();
        let save_action = action.clone();
        let listed = dirty_paths
            .iter()
            .take(8)
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>();
        let extra = dirty_paths.len().saturating_sub(listed.len());

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(COMMON_UNSAVED_CHANGES)))
            .child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(rgb(theme().text))
                    .child(desc),
            )
            .when(!listed.is_empty(), |dlg| {
                dlg.child(
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .bg(rgb(theme().panel))
                        .px(px(10.))
                        .py(px(7.))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .font_family(history::mono_font())
                        .text_size(px(11.5))
                        .text_color(rgb(theme().muted))
                        .children(listed.into_iter().map(elide))
                        .when(extra > 0, |box_div| {
                            box_div.child(
                                div()
                                    .text_color(rgb(theme().subtle))
                                    .child(tr_format!(WindowMoreFile, extra)),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("unsaved-cancel", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button(
                            "unsaved-discard",
                            if is_reload {
                                tr!(WINDOW_DISCARD_RELOAD)
                            } else {
                                tr!(WINDOW_DISCARD_CONTINUE)
                            },
                            true,
                        )
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.execute_pending_dirty_action(
                                    discard_action.clone(),
                                    false,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .when(!is_reload, |row| {
                        row.child(
                            text_button(
                                "unsaved-save-continue",
                                if count > 1 {
                                    tr!(WINDOW_SAVE_ALL_CONTINUE)
                                } else {
                                    tr!(WINDOW_SAVE_CONTINUE)
                                },
                                true,
                            )
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.execute_pending_dirty_action(
                                        save_action.clone(),
                                        true,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
    }

    pub(super) fn error_detail_dialog(
        &self,
        title: &str,
        content: &str,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let copy_text = content.to_owned();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(title.to_owned()))
            .child(
                div()
                    .id("error-detail-body")
                    .max_h((viewport_height * 0.5).clamp(px(140.), px(360.)))
                    .overflow_y_scroll()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .p(px(10.))
                    .font_family(history::mono_font())
                    .text_size(px(11.5))
                    .line_height(px(17.))
                    .text_color(rgb(theme().text))
                    .child(content.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("error-detail-copy", tr!(WINDOW_COPY_DETAILS), false).on_click(
                            cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                                view.notice = Some(tr!(WINDOW_COPIED_CLIPBOARD).to_owned());
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        text_button("error-detail-close", tr!(COMMON_CLOSE), true).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            )
    }

    fn sync_pending_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_open_new_branch && !self.workspace.daily.branches_loading {
            self.pending_open_new_branch = false;
            if self.overlay.is_none()
                && let Some(snapshot) = self.active_branch_snapshot()
            {
                self.open_branch_form(snapshot, window, cx);
            }
        }
        if self.pending_open_stash_save && !self.workspace.stashes.loading {
            self.pending_open_stash_save = false;
            if self.overlay.is_none() && self.stash_snapshot().is_some() {
                self.open_stash_save(window, cx);
            }
        }
    }

    fn titlebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let selected = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id));
        let active_linked = self
            .workspace
            .active_linked
            .as_ref()
            .filter(|w| Some(w.owner_id) == self.workspace.selected);
        let title = selected.map_or(tr!(WINDOW_SELECT_REPOSITORY), |repo| repo.name.as_str());
        let has_nested = selected.is_some_and(|repo| {
            self.workspace
                .nested
                .get(&repo.target.id)
                .is_some_and(|n| !n.children.is_empty())
        });
        let writable = self.daily_can_write();
        let active_branch = self.workspace.active_branch();
        let branch = selected.map(|_| {
            let current = active_branch.unwrap_or("—");
            let open = self.menu_open(&MenuKind::Branches);
            div()
                .id("current-branch")
                .role(Role::Button)
                .aria_label(format!("{} {current}", tr!(WINDOW_LOCAL_BRANCH)))
                .aria_expanded(open)
                .when(open, |b| b.bg(rgb(theme().control_hover)))
                .flex()
                .items_center()
                .gap(px(5.))
                .min_w_0()
                .h(rems(1.75))
                .px(px(8.))
                .max_w(px(280.))
                .rounded(px(6.))
                .child(icon(Icon::Branch, theme().brand))
                .child(elide(current).font_weight(FontWeight::MEDIUM))
                .child(icon(
                    if open {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    },
                    theme().subtle,
                ))
                .map(|b| Control::new(b, writable, Tone::Tool))
                .when(writable, |button| {
                    button.on_click(cx.listener(|view, event: &gpui::ClickEvent, window, cx| {
                        view.open_branches(event.position(), window, cx);
                    }))
                })
        });

        if selected.is_none() {
            self.sync_hover = Default::default();
        }
        let pull_action = self.sync_button(RemoteOperation::Pull, None);
        let push_action = self.sync_button(RemoteOperation::Push, None);
        let multiple_remotes = self
            .active_branch_snapshot()
            .is_some_and(|s| s.has_push_choices());
        let checking_pull = self.checking_remote(RemoteOperation::Pull);
        let checking_push = self.checking_remote(RemoteOperation::Push);
        let action_group: Option<AnyElement> = selected.map(|repo| {
            let repo_id = repo.target.id;
            let fetching = repo.fetching;
            let (raw_counts, sync_issue, historical) = self
                .workspace
                .active_sync_counts()
                .unwrap_or((None, None, false));
            let sync_counts = raw_counts.filter(|_| sync_issue.is_none() || historical);
            let behind = sync_counts.map_or(0, |counts| counts.behind);
            let current = repo
                .branch_summary
                .as_ref()
                .filter(|_| {
                    self.workspace.active_linked.is_none() && !repo.summary_failed && !historical
                })
                .and_then(|s| s.current())
                .filter(|b| b.name == repo.branch);
            let ahead = current.map_or_else(
                || sync_counts.map_or(0, |counts| counts.ahead),
                |b| b.counts.ahead,
            );
            let historical = repo.historical;

            let pull_badge = format_sync_badge_count(behind).map(|text| {
                let (bg, border, fg) = if !writable {
                    (theme().hover, theme().border, theme().subtle)
                } else if historical {
                    (theme().warn_bg, theme().warn_border, theme().warning)
                } else {
                    (theme().accent_bg, theme().accent_border, theme().link)
                };
                (text, bg, border, fg)
            });
            let push_badge = format_sync_badge_count(ahead).map(|text| {
                let (bg, border, fg) = if !writable {
                    (theme().hover, theme().border, theme().subtle)
                } else if historical {
                    (theme().warn_bg, theme().warn_border, theme().warning)
                } else {
                    (theme().success_bg, theme().success_border, theme().success)
                };
                (text, bg, border, fg)
            });

            let active_write = self.workspace.active_write(repo_id);
            let pulling =
                active_write.is_some_and(|w| w.kind == githalo::workspace::WriteKind::Pull);
            let pushing =
                active_write.is_some_and(|w| w.kind == githalo::workspace::WriteKind::Push);

            // Checking and writing share one uninterrupted activity indicator.
            let pull_busy = pulling || checking_pull;
            let push_busy = pushing || checking_push;
            let percent = active_write.and_then(|w| w.percent);

            let pull_tip = format_remote_action_tip(
                RemoteOperation::Pull,
                active_branch,
                active_write.filter(|_| pulling),
                behind,
                sync_counts.is_some(),
                historical,
            );

            let push_tip = format_remote_action_tip(
                RemoteOperation::Push,
                active_branch,
                active_write.filter(|_| pushing),
                ahead,
                sync_counts.is_some(),
                historical,
            );

            let pull_tip = if checking_pull {
                tr!(DIRECT_SYNC_CHECKING).to_owned()
            } else if writable {
                pull_action.toolbar_tip().unwrap_or(pull_tip)
            } else {
                pull_tip
            };
            let push_report = active_linked
                .map(|w| &w.target)
                .or(Some(&repo.target))
                .filter(|t| pushing && self.workspace.address_report(t).is_some())
                .and_then(|t| self.workspace.write_serial(t).map(|id| (t.clone(), id)));
            let push_tip = if push_report.is_some() {
                tr!(PUSH_URL_OPEN).to_owned()
            } else if checking_push {
                tr!(DIRECT_SYNC_CHECKING).to_owned()
            } else if writable {
                if multiple_remotes {
                    tr!(PUSH_SELECT_ACTION).to_owned()
                } else {
                    push_action.toolbar_tip().unwrap_or(push_tip)
                }
            } else {
                push_tip
            };
            let pull_icon_tint = if pull_busy {
                Some(theme().link)
            } else if behind > 0 {
                Some(if historical {
                    theme().warning
                } else {
                    theme().link
                })
            } else {
                None
            };
            let push_icon_tint = if push_busy {
                Some(theme().success)
            } else if ahead > 0 {
                Some(if historical {
                    theme().warning
                } else {
                    theme().success
                })
            } else {
                None
            };

            let animate = window.is_visible()
                && !self.repo_tabs.reduce_motion
                && !self.repo_tabs.system_reduce_motion
                && !cx.reduce_motion();
            let enabled = [
                !fetching && !repo.unavailable(),
                writable,
                writable || push_report.is_some(),
            ];
            let (opacity, motion) = self.sync_hover.frame(
                repo_id,
                enabled,
                [fetching, pull_busy, push_busy],
                animate,
                window,
                cx,
            );
            let seg = |action: toolbar::SyncAction,
                       label: &'static str,
                       tip: String,
                       active_bg: Option<u32>,
                       text_tint: Option<u32>,
                       icon_tint: Option<u32>,
                       badge: Option<(String, u32, u32, u32)>| {
                let enabled = enabled[action as usize];
                let ink = text_tint.unwrap_or(if enabled {
                    theme().text
                } else {
                    theme().subtle
                });
                let icon_color = icon_tint.or(text_tint).unwrap_or(if enabled {
                    theme().muted
                } else {
                    theme().subtle
                });
                let activity = motion[action as usize];
                div()
                    .id(action.id())
                    .role(Role::Button)
                    .aria_label(tip.clone())
                    .tooltip(tooltip(tip))
                    .relative()
                    .h_full()
                    .flex_shrink_0()
                    .rounded_t(px(6.))
                    .pr(rems(0.75))
                    .flex()
                    .items_center()
                    .when_some(active_bg, |b, bg| b.bg(rgb(bg).opacity(activity.opacity)))
                    .text_size(rems(0.76))
                    .text_color(rgb(ink))
                    .child(action.glyph(icon_color, badge, activity))
                    .child(label)
                    .when_some(
                        percent.filter(|_| {
                            active_bg.is_some() && action != toolbar::SyncAction::Fetch
                        }),
                        |button, progress| {
                            button.child(toolbar::SyncAction::indicator(ink, progress))
                        },
                    )
                    .map(|button| action.style(button, opacity[action as usize], enabled, cx))
            };
            div()
                .flex_shrink_0()
                .h_full()
                .rounded_t(px(6.))
                .overflow_hidden()
                .flex()
                .items_center()
                .child(
                    seg(
                        toolbar::SyncAction::Fetch,
                        tr!(WINDOW_FETCH),
                        if fetching {
                            tr!(COMMON_FETCHING_ACTION)
                        } else {
                            tr!(WINDOW_FETCH_REMOTE_UPDATES_T)
                        }
                        .to_owned(),
                        fetching.then_some(theme().brand_bg),
                        fetching.then_some(theme().brand_text),
                        (opacity[toolbar::SyncAction::Fetch as usize] > 0.)
                            .then_some(theme().brand_text),
                        None,
                    )
                    .when(!fetching, |b| {
                        b.on_click(cx.listener(move |view, _, _, cx| {
                            view.dispatch(Action::FetchRepo(repo_id), cx);
                        }))
                    }),
                )
                .child(vertical_rule())
                .child(
                    seg(
                        toolbar::SyncAction::Pull,
                        tr!(COMMON_PULL),
                        pull_tip,
                        pull_busy.then_some(theme().accent_bg),
                        pull_busy.then_some(theme().link),
                        pull_icon_tint,
                        pull_badge,
                    )
                    .when(writable, |b| {
                        b.on_click(cx.listener(move |view, e: &gpui::ClickEvent, window, cx| {
                            pull_action.invoke(view, e.modifiers().shift, window, cx);
                        }))
                        .on_aux_click(cx.listener(
                            |view, e: &gpui::ClickEvent, window, cx| {
                                if e.is_right_click() {
                                    cx.stop_propagation();
                                    view.prepare_remote(RemoteOperation::Pull, window, cx);
                                }
                            },
                        ))
                    }),
                )
                // Keep the quick action's original hit area. This sibling always
                // opens a read-only review, regardless of the fast-forward policy.
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(rems(1.5))
                        .child(div().h(px(13.)).w(px(1.)).bg(rgb(theme().border_strong)))
                        .child(
                            available_icon_button(
                                "preview-pull",
                                Icon::ChevronDown,
                                tr!(REVIEW_OPEN_PULL_PREVIEW),
                                writable,
                            )
                            .w(px(24.))
                            .h(rems(1.5))
                            .when(writable, |b| {
                                b.cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        cx.stop_propagation();
                                        view.prepare_pull_popup(window, cx);
                                    }))
                            }),
                        ),
                )
                .child(vertical_rule())
                .child(
                    seg(
                        toolbar::SyncAction::Push,
                        tr!(COMMON_PUSH),
                        push_tip,
                        push_busy.then_some(theme().success_bg),
                        push_busy.then_some(theme().success),
                        push_icon_tint,
                        push_badge,
                    )
                    .when_some(push_report, |b, (target, serial)| {
                        b.on_click(cx.listener(move |v, _, w, cx| {
                            if v.active_worktree() == Some(&target)
                                && v.workspace.write_serial(&target) == Some(serial)
                            {
                                v.open_confirmation(
                                    Dialog::AddressPush {
                                        target: target.clone(),
                                        serial,
                                    },
                                    w,
                                    cx,
                                );
                            }
                        }))
                    })
                    .when(writable, |b| {
                        b.on_click(cx.listener(move |view, e: &gpui::ClickEvent, window, cx| {
                            push_action.invoke(view, e.modifiers().shift, window, cx);
                        }))
                        .on_aux_click(cx.listener(
                            |view, e: &gpui::ClickEvent, window, cx| {
                                if e.is_right_click() {
                                    cx.stop_propagation();
                                    view.prepare_remote(RemoteOperation::Push, window, cx);
                                }
                            },
                        ))
                    }),
                )
                .into_any_element()
        });

        let repo_picker_open = self.toolbar_picker_open(PickerKind::Repositories);
        let more_open = self.toolbar_picker_open(PickerKind::Actions);

        self.titlebar_shell(cx)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    if matches!(view.overlay, Some(Overlay::Toolbar(_))) {
                        view.close_overlay(window, cx);
                    }
                }),
            )
            .gap(px(7.))
            .when(
                self.workspace.ready && self.workspace.repos.is_empty(),
                |r| {
                    r.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(app_mark(21.))
                            .child("GitHalo"),
                    )
                },
            )
            .when(
                !self.workspace.ready || !self.workspace.repos.is_empty(),
                |r| {
                    r.child(
                        div()
                            .id("worktree-picker")
                            .role(Role::Button)
                            .aria_expanded(repo_picker_open)
                            .aria_label(format!("{} {title}", tr!(WINDOW_REPOSITORY)))
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(rems(1.75))
                            .px(px(8.))
                            .min_w(px(96.))
                            .max_w(px(260.))
                            .rounded(px(6.))
                            .map(|b| Control::new(b, true, Tone::Tool))
                            .child(icon(
                                if has_nested {
                                    Icon::Stack
                                } else {
                                    Icon::RepoBook
                                },
                                theme().muted,
                            ))
                            .when(repo_picker_open, |b| b.bg(rgb(theme().control_hover)))
                            .child(elide(title).font_weight(FontWeight::MEDIUM))
                            .child(icon(
                                if repo_picker_open {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                theme().subtle,
                            ))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.toggle_toolbar_picker(PickerKind::Repositories, window, cx);
                            })),
                    )
                },
            )
            .when_some(active_linked, |row, linked| {
                let linked_path = abbreviate_home_path(&linked.target.root.to_string_lossy());
                row.child(
                    div()
                        .id("active-linked-wt-pill")
                        .h(rems(1.55))
                        .px(px(7.))
                        .rounded(px(5.))
                        .bg(rgb(theme().brand_bg))
                        .border_1()
                        .border_color(rgb(theme().brand_border))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .max_w(px(210.))
                        .child(icon(Icon::Branch, theme().brand_text))
                        .child(
                            div()
                                .id("active-linked-wt-open")
                                .min_w_0()
                                .cursor_pointer()
                                .text_size(rems(0.73))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme().brand_text))
                                .tooltip(tooltip(linked_path))
                                .child(elide(format!("WT · {}", linked.name)))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.dispatch(Action::ShowPanel(Panel::Worktrees), cx);
                                    view.refresh_app_menus(cx);
                                })),
                        )
                        .child(
                            icon_button(
                                "exit-linked-wt",
                                Icon::Close,
                                tr!(WINDOW_RETURN_MAIN_REPOSITORY),
                            )
                            .size(px(16.))
                            .on_click(cx.listener(
                                |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.select_linked_worktree(None, false, window, cx);
                                },
                            )),
                        ),
                )
            })
            .children(selected.map(|_| vertical_rule()))
            .children(branch)
            .child(self.titlebar_drag_region())
            .children(action_group)
            .child(
                icon_button(
                    "open-preferences",
                    Icon::Settings,
                    tr!(SETTINGS_PREFERENCES),
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|v, _, w, cx| v.open_settings_dialog(w, cx))),
            )
            .child(
                icon_button("more-actions", Icon::More, toolbar::more_actions_tooltip())
                    .aria_expanded(more_open)
                    .relative()
                    .when(self.has_update_notice(), |button| {
                        button
                            .aria_description(tr!(WINDOW_SOFTWARE_UPDATE_MORE_ACTIONS))
                            .child(
                                div()
                                    .absolute()
                                    .top(px(3.))
                                    .right(px(3.))
                                    .size(px(5.))
                                    .rounded_full()
                                    .bg(rgb(theme().brand)),
                            )
                    })
                    .when(more_open, |b| b.bg(rgb(theme().control_hover)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.toggle_toolbar_picker(PickerKind::Actions, window, cx);
                    })),
            )
    }

    fn first_workspace(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        div()
            .id("welcome-workspace")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(rems(1.0))
            .bg(rgb(theme().panel))
            .p(rems(1.5))
            .drag_over::<gpui::ExternalPaths>(|s, _, _, _| s.bg(rgb(theme().brand_bg)))
            .on_drop::<gpui::ExternalPaths>(cx.listener(|v, paths: &gpui::ExternalPaths, w, cx| {
                v.drop_external_paths(paths, None, None, w, cx)
            }))
            .child(app_mark(76.))
            .child(
                div()
                    .text_size(rems(1.75))
                    .line_height(rems(2.2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!(WINDOW_OPEN_FIRST_REPOSITORY)),
            )
            .child(
                div()
                    .text_color(rgb(theme().muted))
                    .child(tr!(WINDOW_DROP_LOCAL_REPOSITORY_FOLDER_HERE_OR_CHOOSE)),
            )
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .gap(px(10.))
                    .child(
                        icon_text_button(
                            "welcome-add",
                            Icon::Folder,
                            tr!(WINDOW_ADD_LOCAL_REPOSITORY_ACTION),
                            true,
                            true,
                        )
                        .h(rems(2.2))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.select_path(overlay::PathOperation::Add(None), w, cx)
                        })),
                    )
                    .child(
                        icon_text_button(
                            "welcome-clone",
                            Icon::Download,
                            tr!(WINDOW_CLONE_REPOSITORY_ACTION),
                            false,
                            true,
                        )
                        .h(rems(2.2))
                        .on_click(cx.listener(|v, _, w, cx| v.open_clone_dialog(None, w, cx))),
                    ),
            )
            .when(
                githalo::profile::active().is_some_and(|p| p.managed.is_none()),
                |d| {
                    d.child(
                        text_button("welcome-data", tr!(DATA_RESTORE), false)
                            .on_click(cx.listener(|v, _, w, cx| v.recover_from_welcome(w, cx))),
                    )
                },
            )
            .child(
                div()
                    .id("welcome-init")
                    .role(Role::Button)
                    .aria_label(tr!(WINDOW_INITIALIZE_REPOSITORY))
                    .tab_index(0)
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(rgb(theme().brand_text))
                    .rounded(px(4.))
                    .hover(|b| b.bg(rgb(theme().brand_bg)))
                    .focus_visible(|b| b.bg(rgb(theme().brand_bg)))
                    .child(tr!(WINDOW_INITIALIZE_NEW_REPOSITORY_ACTION))
                    .on_click(cx.listener(|v, _, w, cx| v.open_init_dialog(None, w, cx))),
            )
    }

    const SIDEBAR_SASH_WIDTH: Pixels = px(4.);

    fn main_content_width(&self, viewport: Pixels) -> Pixels {
        if self.sidebar_visible && !navigation::uses_drawer(viewport, self.ui_scale as f32 / 100.) {
            viewport - self.sidebar_width_for(viewport) - Self::SIDEBAR_SASH_WIDTH
        } else {
            viewport
        }
    }

    fn sidebar_width_for(&self, viewport: Pixels) -> Pixels {
        let preferred = self
            .sidebar_drag
            .as_ref()
            .map(|drag| drag.current)
            .or_else(|| self.sidebar_width.map(|width| px(f32::from(width))));
        navigation::repository_width(viewport, self.ui_scale as f32 / 100., preferred)
    }

    fn set_sidebar_width(&mut self, width: Option<u16>) {
        if self.sidebar_width != width {
            self.sidebar_width = width;
            if self.remember_sidebar_width {
                self.save_preferences();
            }
        }
    }

    fn finish_panel_resize(&mut self, cx: &mut Context<Self>) {
        self.finish_ref_drag(true, cx);
        if self.branches_ui.drag.is_some() || self.branches_drawer_drag.is_some() {
            self.save_preferences();
        }
        if let Some(drag) = self.sidebar_drag.take() {
            if let Some(width) = drag.changed_width() {
                self.set_sidebar_width(Some(width));
            }
            cx.notify();
        }
        self.finish_file_column_drag(cx);
        self.finish_comparison_file_resize(cx);
        if self.reader.finish_drag(self.ui_scale as f32 / 100.) {
            cx.notify();
        }
        self.branches_ui.drag = None;
        self.branches_drawer_drag = None;
        self.daily_ui.draft_drag = None;
        self.multi_commit_details_drag = None;
        if self.commit_details_bottom_drag.take().is_some() {
            self.save_preferences();
        }
        self.finish_commit_details_split(cx);
        if self.history_dock.dragging() {
            if self.history_dock.finish() {
                self.save_preferences();
            }
            cx.notify();
        }
        self.file_viewer_ui.markdown_split_drag = None;
    }

    pub(super) fn start_comparison_file_resize(
        &mut self,
        event: &gpui::MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.click_count >= 2 {
            self.comparison_file_column_width = px(240.);
            self.comparison_file_column_drag = None;
        } else {
            self.comparison_file_column_drag = Some(navigation::ColumnDrag::new(
                event.position.x,
                self.comparison_file_column_width,
            ));
        }
        cx.notify();
    }

    pub(super) fn finish_comparison_file_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.comparison_file_column_drag.take() {
            self.comparison_file_column_width = drag.current;
            cx.notify();
        }
    }

    fn sash(&self, width: Pixels, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        vertical_splitter(
            "repository-sidebar-sash",
            Self::SIDEBAR_SASH_WIDTH,
            tr!(SIDEBAR_RESIZE_REPOS),
            self.sidebar_drag.is_some(),
        )
        .border_l_1()
        .border_color(rgb(theme().border))
        .bg(rgb(theme().panel))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                if event.click_count >= 2 {
                    view.sidebar_drag = None;
                    view.set_sidebar_width(None);
                } else {
                    view.sidebar_drag = Some(navigation::ColumnDrag::new(event.position.x, width));
                }
                cx.notify();
                cx.stop_propagation();
            }),
        )
    }

    fn status_bar(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.daily;
        let active_write = self
            .workspace
            .selected
            .and_then(|id| self.workspace.active_write(id));
        let checking_pull = self.checking_remote(RemoteOperation::Pull);
        let checking_push = self.checking_remote(RemoteOperation::Push);
        let checking = checking_pull || checking_push;
        let fetching = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
            .is_some_and(|r| r.fetching);
        let saving = self.snapshot.saving.as_ref();
        let running = active_write.is_some() || checking || fetching || saving.is_some();
        let active_msg = active_write.map(|active| match active.progress.as_deref() {
            Some(detail) => format!("{} · {detail}", active.label),
            None => active.label.clone(),
        });
        let idle_color = if checking_pull {
            theme().link
        } else if checking_push {
            theme().success
        } else {
            theme().brand_text
        };
        let active_color = active_write.map_or(idle_color, |active| match active.kind {
            githalo::workspace::WriteKind::Pull => theme().link,
            githalo::workspace::WriteKind::Push => theme().success,
            _ => theme().brand_text,
        });
        let label: gpui::SharedString = if let Some(active) = active_write {
            match (active.kind, active.percent) {
                (githalo::workspace::WriteKind::Pull, Some(p)) => tr_format!(CommonPullP, p).into(),
                (githalo::workspace::WriteKind::Push, Some(p)) => tr_format!(CommonPushP, p).into(),
                (githalo::workspace::WriteKind::Pull, _) => tr!(WINDOW_PULLING).into(),
                (githalo::workspace::WriteKind::Push, _) => tr!(WINDOW_PUSHING).into(),
                (githalo::workspace::WriteKind::Commit, _) => tr!(WINDOW_COMMITTING).into(),
                _ => tr!(WINDOW_BUSY).into(),
            }
        } else if saving.is_some() {
            tr!(WINDOW_BUSY).into()
        } else if checking {
            tr!(DIRECT_SYNC_CHECKING).into()
        } else if fetching {
            tr!(COMMON_FETCHING_ACTION).into()
        } else {
            tr!(WINDOW_READY).into()
        };
        let message: Option<(String, u32, bool, bool)> = if let Some(text) = active_msg {
            Some((text, active_color, false, false))
        } else if let Some(file) = saving {
            Some((
                tr_format!(SnapshotSaveProgress, file = file.path.display()),
                active_color,
                false,
                false,
            ))
        } else if let Some(error) = &state.error {
            Some((error.clone(), theme().error, true, true))
        } else if self.workspace.pending_nested_imports > 0 {
            Some((
                tr_format!(NestedAdding, count = self.workspace.pending_nested_imports),
                theme().brand_text,
                false,
                false,
            ))
        } else if let Some(notice) = &self.notice {
            Some((notice.clone(), theme().warning, true, false))
        } else if let Some(notice) = &state.notice {
            Some((notice.clone(), theme().muted, true, false))
        } else {
            self.workspace
                .message
                .clone()
                .map(|message| (message, theme().warning, true, false))
        };

        div()
            .h(rems(1.625))
            .flex_shrink_0()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_t_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().chrome))
            .text_size(rems(0.72))
            .text_color(rgb(theme().subtle))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(div().size(px(6.)).rounded(px(999.)).bg(rgb(if running {
                        active_color
                    } else {
                        theme().brand
                    })))
                    .w(rems(4.875))
                    .child(elide(label)),
            )
            .child(
                div()
                    .id("status-path-target")
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .child(self.hovered_hint_bar.clone())
                    .when_some(self.workspace.selected, |r, id| {
                        r.role(Role::Button)
                            .aria_label(tr!(SIDEBAR_NAVIGATE_PATH))
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(theme().link)))
                            .on_click(cx.listener(move |view, ev: &gpui::ClickEvent, w, cx| {
                                if view.workspace.selected == Some(id) {
                                    view.open_menu(
                                        overlay::MenuKind::RepositoryPath(id),
                                        ev.position(),
                                        w,
                                        cx,
                                    );
                                }
                            }))
                    }),
            )
            .children(message.map(|(message, color, dismissible, is_error)| {
                // Keep full Git diagnostics off the status bar and hover layout.
                let first_line: String = message
                    .chars()
                    .take_while(|c| !matches!(c, '\r' | '\n'))
                    .take(180)
                    .collect();
                let detail_title = if is_error {
                    tr!(WINDOW_ERROR_DETAILS).to_owned()
                } else {
                    tr!(WINDOW_MESSAGE_DETAILS).to_owned()
                };
                div()
                    .min_w_0()
                    .max_w(px(620.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(rgb(color))
                    .child(
                        div()
                            .id("workspace-message")
                            .role(Role::Status)
                            .aria_label(first_line.clone())
                            .min_w_0()
                            .flex_1()
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .tooltip(tooltip(tr_format!(WindowFirstLine, first_line)))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_confirmation(
                                    Dialog::ErrorDetail {
                                        title: detail_title.clone(),
                                        content: message.clone(),
                                    },
                                    window,
                                    cx,
                                );
                            }))
                            .child(elide(first_line)),
                    )
                    .when(dismissible, |bar| {
                        bar.child(
                            icon_button("clear-message", Icon::Close, tr!(WINDOW_DISMISS))
                                .size(px(18.))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.notice = None;
                                    view.dispatch(Action::ClearMessage, cx);
                                })),
                        )
                    })
            }))
            .children(self.render_status_bar_update_pill(cx))
    }
}

fn checked_option(on: bool, label: &str) -> String {
    format!("{} {label}", if on { "✓" } else { "  " })
}

fn home_prefix() -> Option<&'static str> {
    static HOME_PREFIX: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOME_PREFIX
        .get_or_init(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| h.trim_end_matches('/').to_owned())
                .filter(|h| !h.is_empty())
        })
        .as_deref()
}

pub(super) fn abbreviate_home_path(raw: &str) -> String {
    let path = githalo::platform::display_path(std::path::Path::new(raw));
    let raw = path.to_string_lossy();
    let raw = raw.as_ref();
    if let Some(home) = home_prefix()
        && let Some(rest) = raw.strip_prefix(home)
    {
        if rest.is_empty() {
            return "~".to_owned();
        }
        if rest.starts_with('/') {
            return format!("~{rest}");
        }
    }
    raw.to_owned()
}

impl Render for DesktopView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        self.linux_window.update(window, cx);
        #[cfg(target_os = "macos")]
        self.navigation_paint.begin_frame();
        self.queue_panel_menu_after_paint(cx);
        self.sync_portrait_source(window.is_visible(), cx);
        self.ref_hint_visible.set(false);
        let fullscreen_image = match self.fullscreen_diff {
            Some(FullscreenDiffSource::Commit) => self.workspace.image_diff.as_ref(),
            _ => None,
        };
        self.images.begin_frame(fullscreen_image, |texture| {
            cx.drop_image(texture, Some(window))
        });
        self.rendered_diff.set(None);
        self.tag_locations.begin_frame();
        // An input-driven paint has already picked up the latest row data.
        self.sidebar_repaint = None;
        self.sync_sidebar_board_cache(cx);
        self.sync_container_discovery_dialog(window, cx);
        self.sync_pending_dialogs(window, cx);
        if self.data_form.is_none()
            && self.settings_section == admin::SettingsSection::Workspace
            && matches!(self.overlay, Some(Overlay::Dialog(Dialog::Settings)))
        {
            self.sync_terminal_program(cx);
        }
        self.show_direct_issue(window, cx);
        self.sync_containing_popup(window, cx);
        if let Some(Overlay::CommitRefs(popup)) = &self.overlay
            && !popup.is_current(&self.workspace.commits)
        {
            self.close_overlay(window, cx);
        }
        self.tooltip_scope
            .sync(self.overlay.as_ref(), self.popup_menu_kind.is_some());
        self.ensure_project_file_editors(window, cx);
        self.ensure_branches_loaded_if_visible(cx);
        let fallback_path = self
            .active_worktree()
            .map(|target| abbreviate_home_path(&target.root.to_string_lossy()));
        self.hovered_hint_bar.update(cx, |bar, cx| {
            bar.set_fallback(fallback_path, cx);
            bar.sync_project_hint(&self.workspace, cx);
        });
        let viewport = window.viewport_size().width;
        let viewport_height = window.viewport_size().height;
        let diff_width = match self.fullscreen_diff {
            Some(FullscreenDiffSource::Commit) => self.update_reader_panels(viewport, window, cx),
            Some(FullscreenDiffSource::CustomTab(id))
                if self
                    .comparison_sidebar
                    .as_ref()
                    .is_some_and(|side| side.tab_id == id) =>
            {
                self.comparison_widths(viewport).1
            }
            Some(_) => viewport,
            None => self.task_layout(self.main_content_width(viewport)).1,
        };
        self.diff_side_by_side = self.split_for_width(diff_width);
        self.sync_working_edit(cx);
        let sidebar_counts = self.sidebar_badge_counts();
        let root = div()
            .id("main-window")
            .on_drop::<gpui::ExternalPaths>(cx.listener(|v, paths, w, cx| {
                v.route_patch_drop(paths, None, w, cx);
            }))
            // Also cover local menus (for example Markdown) that never set
            // DesktopView::overlay and consume the right click themselves.
            .capture_any_mouse_down(cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                if event.button == MouseButton::Right {
                    view.tooltip_scope.invalidate();
                    cx.notify();
                }
            }))
            .key_context("GitClient")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme().chrome))
            .text_color(rgb(theme().text))
            .text_size(rems(0.8125))
            .line_height(rems(1.22))
            .on_action(cx.listener(|view, _: &Dismiss, window, cx| {
                if view.close_push_menu(cx)
                    || view.escape_archive(window, cx)
                    || view.dismiss_compare_menu(cx)
                {
                    return;
                }
                if view.ref_hint_visible.replace(false) {
                    view.tooltip_scope.invalidate();
                    cx.notify();
                    return;
                }
                if view.finish_ref_drag(false, cx) {
                    return;
                }
                if view.dismiss_cross_flyout(window, cx) {
                    return;
                }
                let pane = view.main_pane();
                let inline = pane.inline_preview(view.history_details.preview_position());
                if view.popup_menu_kind.is_some() {
                    view.close_popup_menu(cx);
                    view.focus.focus(window, cx);
                } else if view.overlay.is_some() {
                    if !view.return_to_pull(window, cx)
                        && !view.cancel_admin_removal(cx)
                        && !view.cancel_address_edit(window, cx)
                    {
                        view.close_overlay(window, cx);
                    }
                } else if view
                    .file_viewer_ui
                    .tree_filter
                    .focus_handle(cx)
                    .is_focused(window)
                {
                    view.dismiss_search(&view.file_viewer_ui.tree_filter, window, cx);
                } else if view.batch_ui.selecting
                    && !view.repo_filter.focus_handle(cx).is_focused(window)
                {
                    view.exit_batch_selection(cx);
                } else if view.repo_tabs.drawer {
                    view.repo_tabs.drawer = false;
                    cx.notify();
                } else if view.dismiss_reader_drawer(window, cx) {
                    // The file drawer is local to the fullscreen reader.
                } else if view.dismiss_working_edit(window, cx) {
                    // Escape leaves the editor before exiting the containing diff.
                } else if view.fullscreen_diff.is_some() {
                    view.exit_fullscreen_diff(window, cx);
                } else if view.repo_filter.focus_handle(cx).is_focused(window) {
                    view.dismiss_search(&view.repo_filter, window, cx);
                } else if view.branches_ui.search.focus_handle(cx).is_focused(window) {
                    view.dismiss_search(&view.branches_ui.search, window, cx);
                } else if view.search.focus_handle(cx).is_focused(window) {
                    view.dismiss_search(&view.search, window, cx);
                } else if view.dismiss_group_inspection(cx) {
                    view.focus.focus(window, cx);
                } else if pane == MainPane::Files {
                    // A file preview can leave focus at the root. Escape must
                    // not dismiss a diff, search or multi-selection behind it.
                    view.dismiss_editor_bars(window, cx);
                } else if inline == Some(CommitDetailsPosition::Right)
                    && view.workspace.selected_file.is_some()
                {
                    view.close_diff(cx);
                    view.log_focus.focus(window, cx);
                } else if pane == MainPane::History
                    && view.compact_history_details
                    && view.main_content_width(window.viewport_size().width)
                        < px(680. * view.ui_scale as f32 / 100.)
                {
                    view.compact_history_details = false;
                    cx.notify();
                } else if let MainPane::Custom(active_id) = pane {
                    view.close_custom_tab(active_id, window, cx);
                } else if pane == MainPane::Working
                    && view.daily_ui.compact_composer_open
                    && window.viewport_size().height < px(600. * view.ui_scale as f32 / 100.)
                {
                    view.daily_ui.compact_composer_open = false;
                    view.focus.focus(window, cx);
                    cx.notify();
                } else if pane == MainPane::Working && view.dismiss_batch_selection(cx) {
                    view.commit_files_focus.focus(window, cx);
                } else if pane == MainPane::Working {
                    view.task_workspace_active = false;
                    view.dispatch_daily(DailyAction::CloseChange, cx);
                } else if pane == MainPane::Stash {
                    view.close_stash_patch(cx);
                } else if pane == MainPane::Shelf {
                    view.close_shelf_patch(cx);
                } else if pane == MainPane::Expanded {
                    view.commit_diff_expanded = false;
                    cx.notify();
                } else if !view.search.read(cx).text().is_empty() {
                    view.search
                        .update(cx, |search, cx| search.clear(window, cx));
                } else if inline.is_some() && view.workspace.selected_file.is_some() {
                    view.close_diff(cx);
                } else if view.workspace.selected_commits.len() > 1
                    && let Some(primary) = view
                        .workspace
                        .selected_commit
                        .clone()
                        .or_else(|| view.workspace.selected_commits.first().cloned())
                {
                    view.dispatch(Action::SelectCommit(primary), cx);
                }
            }))
            .on_action(cx.listener(|view, _: &FocusNext, window, cx| {
                view.dismissed_ref_focus = None;
                view.advance_focus(false, window, cx);
            }))
            .on_action(cx.listener(|view, _: &FocusPrevious, window, cx| {
                view.dismissed_ref_focus = None;
                view.advance_focus(true, window, cx);
            }))
            .on_action(cx.listener(|view, _: &ShowSelectedDiff, _, cx| {
                if view.overlay.is_none() {
                    view.trigger_selected_change_show_diff(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &EditSelectedSource, window, cx| {
                if view.overlay.is_none() {
                    view.trigger_selected_change_edit_source(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &DiffCopy, window, cx| {
                if view.overlay.is_none() && view.focus.is_focused(window) {
                    view.try_copy_diff_selection(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &DiffSelectAll, window, cx| {
                if view.overlay.is_none() && view.focus.is_focused(window) {
                    view.try_select_all_diff(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &OpenTerminal, window, cx| {
                if view.overlay.is_some()
                    || view.popup_menu_kind.is_some()
                    || view.path_prompt_open
                    || window
                        .context_stack()
                        .iter()
                        .any(|ctx| ctx.contains("TextField") || ctx.contains("CodeEditor"))
                {
                    cx.propagate();
                    return;
                }
                view.open_active_terminal(window, cx);
            }))
            .on_action(cx.listener(|view, _: &OpenCommandPalette, window, cx| {
                view.open_toolbar_picker(PickerKind::Actions, window, cx);
            }))
            .on_action(cx.listener(|view, _: &OpenCommit, window, cx| {
                if view.overlay.is_none() {
                    view.dispatch(Action::ShowPanel(Panel::Commit), cx);
                    view.focus_commit_message(window, cx);
                    view.refresh_app_menus(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &Quit, window, cx| {
                view.request_quit_app(window, cx);
            }))
            .on_action(cx.listener(|view, _: &TriggerPull, window, cx| {
                if view.overlay.is_none() {
                    view.prepare_remote(RemoteOperation::Pull, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &TriggerPush, window, cx| {
                if view.overlay.is_none() {
                    view.prepare_remote(RemoteOperation::Push, window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &FocusSearch, window, cx| {
                if view.overlay.is_none() {
                    view.search.focus_handle(cx).focus(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleBranches, _, cx| {
                if view.overlay.is_none() {
                    view.toggle_branches_panel(cx);
                    view.refresh_app_menus(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &SaveFile, window, cx| {
                if view.overlay.is_none() && !view.save_diff_editor(window, cx) {
                    view.save_active_project_file(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &ToggleMarkdownPreview, window, cx| {
                if view.overlay.is_none() {
                    view.toggle_markdown_preview(window, cx);
                }
            }));
        let root = self
            .attach_menu_actions(root, cx)
            .on_mouse_move(
                cx.listener(|view, event: &gpui::MouseMoveEvent, window, cx| {
                    #[cfg(target_os = "linux")]
                    view.linux_window.handle_drag(event, window);
                    view.move_ref_drag(event.position.x, cx);
                    if let Some((origin, width)) = view.branches_ui.drag {
                        view.branches_ui.width = Some(width + event.position.x - origin);
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.branches_drawer_drag {
                        let next =
                            (start_h + origin_y - event.position.y).clamp(px(140.), px(460.));
                        view.branches_drawer_height = next;
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.daily_ui.draft_drag {
                        let next = (start_h + origin_y - event.position.y).clamp(px(64.), px(260.));
                        view.daily_ui.draft_height = next;
                        view.sync_commit_draft_height(cx);
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.multi_commit_details_drag {
                        let next =
                            (start_h + origin_y - event.position.y).clamp(px(120.), px(520.));
                        view.multi_commit_details_height = next;
                        cx.notify();
                    } else if let Some((origin_y, start_h)) = view.commit_details_bottom_drag {
                        let max_h =
                            (window.viewport_size().height - px(220.)).clamp(px(200.), px(640.));
                        let next = (start_h + origin_y - event.position.y).clamp(px(180.), max_h);
                        view.commit_details_bottom_height = next;
                        cx.notify();
                    } else if view.commit_details_right_drag.is_some() {
                        view.move_commit_details_split(event, window, cx);
                    } else if let Some((origin, start_w)) = view.file_viewer_ui.markdown_split_drag
                    {
                        let requested = start_w + event.position.x - origin;
                        view.resize_markdown_split(requested, window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    if view.popup_menu_kind.is_some() {
                        view.close_popup_menu(cx);
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_panel_resize(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _, _, cx| {
                    view.finish_panel_resize(cx);
                }),
            );
        let root = if let Some(source) = self.fullscreen_diff {
            self.sync_hover = Default::default();
            root.child(self.render_fullscreen_diff(source, viewport, cx))
        } else {
            root.child(self.titlebar(window, cx))
                .child(if self.workspace.ready && self.workspace.repos.is_empty() {
                    self.first_workspace(cx).into_any_element()
                } else {
                    self.navigation(viewport, viewport_height, sidebar_counts, cx)
                        .into_any_element()
                })
                .child(self.status_bar(cx))
        };
        // A pending diff blocks pointer input to the stale preview. Keep an
        // active resize above that layer without lifting the preview's guard.
        let resizing = self.reader.dragging()
            || self.sidebar_drag.is_some()
            || self.file_column_drag.is_some()
            || self.history_dock.dragging()
            || self.comparison_file_column_drag.is_some();
        let root = root.when(resizing, |root| {
            root.child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_move(cx.listener(Self::move_column_resize)),
            )
        });
        #[cfg(target_os = "linux")]
        let root = self.linux_window.with_resize_handles(root);
        root.children(self.render_overlay(window, cx)).children(
            self.archive_toast(cx)
                .map(|toast| gpui::deferred(toast).with_priority(3)),
        )
    }
}

fn format_sync_badge_count(count: u64) -> Option<String> {
    match count {
        0 => None,
        1..=999 => Some(count.to_string()),
        _ => Some("999+".to_owned()),
    }
}

fn format_remote_action_tip(
    op: RemoteOperation,
    active_branch: Option<&str>,
    active_write: Option<&githalo::workspace::ActiveWrite>,
    count: u64,
    has_sync_counts: bool,
    historical: bool,
) -> String {
    if let Some(write) = active_write {
        return match write.progress.as_deref() {
            Some(detail) => format!("{} · {detail}", write.label),
            None => write.label.clone(),
        };
    }
    let branch_suffix = active_branch
        .filter(|b| !b.is_empty() && *b != "—")
        .map(|b| format!(" {b}"))
        .unwrap_or_default();
    let (base, shortcut, count_label, synced) = match op {
        RemoteOperation::Pull => (
            tr!(WINDOW_PULL_CURRENT_BRANCH),
            concat!(primary_key!(), "T"),
            tr!(WINDOW_PULL),
            tr!(WINDOW_UP_DATE),
        ),
        RemoteOperation::Push => (
            tr!(WINDOW_PUSH_CURRENT_BRANCH),
            concat!(primary_key!(shift), "K"),
            tr!(WINDOW_PUSH),
            tr!(WINDOW_NOTHING_PUSH),
        ),
    };
    let head = format!("{base}{branch_suffix} ({shortcut})");
    if count > 0 && historical {
        tr_format!(WindowCached, head, count, count_label)
    } else if count > 0 {
        tr_format!(WindowHeadCountCountLabel, head, count, count_label)
    } else if has_sync_counts && !historical {
        format!("{head} · {synced}")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        AppPreferences, CommitDetailsPosition, FullscreenDiffSource as Diff, MainPane, Panel,
        PreferencesSaveRequest, StashSubTab, WindowCloseAction, format_sync_badge_count,
        pending_preferences, should_reload_on_window_activation, window_close_action,
        write_preferences,
    };

    #[test]
    fn shutdown_waits_for_latest_avatar_choice_without_overwriting_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        let (tx, rx) = std::sync::mpsc::channel();
        let (saved, result) = async_channel::bounded(1);
        let mut prefs = AppPreferences::default();
        tx.send(PreferencesSaveRequest {
            snapshot: Some(prefs.clone()),
            completion: Some(saved),
        })
        .unwrap();
        prefs.local_avatar_repos.insert(7);
        tx.send(PreferencesSaveRequest {
            snapshot: Some(prefs.clone()),
            completion: None,
        })
        .unwrap();
        let pending = pending_preferences(&tx);
        assert!(pending.is_empty());
        drop(tx);
        write_preferences(rx, path.clone());
        result.try_recv().unwrap().unwrap();
        pending.try_recv().unwrap().unwrap();
        assert_eq!(AppPreferences::load(&path), prefs);
    }

    #[test]
    fn shutdown_without_a_save_does_not_create_a_preferences_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.ini");
        let (tx, rx) = std::sync::mpsc::channel();
        let pending = pending_preferences(&tx);
        drop(tx);
        write_preferences(rx, path.clone());
        pending.try_recv().unwrap().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn file_previews_cannot_select_copy_or_dismiss_background_diffs() {
        for panel in [Panel::ProjectFiles, Panel::Commit, Panel::Stash] {
            let pane = MainPane::resolve(panel, false, StashSubTab::Stash, None, false, true);
            assert_eq!(pane, MainPane::Files);
            for source in [Diff::Commit, Diff::Working, Diff::Stash, Diff::Shelf] {
                assert_eq!(pane.visible_diff(Some(source)), None);
            }
            for side in [CommitDetailsPosition::Right, CommitDetailsPosition::Bottom] {
                assert_eq!(pane.inline_preview(Some(side)), None);
                assert_eq!(MainPane::History.inline_preview(Some(side)), Some(side));
            }
        }
        assert_eq!(MainPane::History.inline_preview(None), None);
        assert_eq!(MainPane::History.visible_diff(None), None);
    }

    #[test]
    fn diff_shortcuts_follow_the_visible_tab_including_fullscreen() {
        use StashSubTab::{Shelf, Stash};
        let pane = MainPane::resolve;
        for (current, source) in [
            (
                pane(Panel::Commit, false, Stash, None, false, false),
                Diff::Commit,
            ),
            (
                pane(Panel::Commit, true, Stash, Some(7), true, true),
                Diff::Working,
            ),
            (
                pane(Panel::Stash, true, Stash, None, false, true),
                Diff::Stash,
            ),
            (
                pane(Panel::Stash, true, Shelf, None, false, true),
                Diff::Shelf,
            ),
            (
                pane(Panel::Commit, false, Stash, None, true, true),
                Diff::Commit,
            ),
            (
                pane(Panel::Commit, false, Stash, Some(7), true, true),
                Diff::CustomTab(7),
            ),
        ] {
            assert_eq!(current.visible_diff(Some(source)), Some(source));
            assert_eq!(current.visible_diff(Some(Diff::CustomTab(8))), None);
            assert_eq!(
                MainPane::Fullscreen(source).visible_diff(Some(source)),
                Some(source)
            );
        }
    }

    #[test]
    fn close_exits_fullscreen_diff_before_asking_about_edits() {
        assert_eq!(
            window_close_action(false, true, || panic!("must leave the diff first")),
            WindowCloseAction::ExitFullscreenDiff,
        );
        assert_eq!(
            window_close_action(false, false, || true),
            WindowCloseAction::ConfirmUnsaved,
        );
    }

    #[test]
    fn clean_and_confirmed_closes_use_the_same_platform_exit_path() {
        #[cfg(target_os = "macos")]
        let expected = WindowCloseAction::QuitApp;
        #[cfg(not(target_os = "macos"))]
        let expected = WindowCloseAction::CloseWindow;
        assert_eq!(window_close_action(false, false, || false), expected);
        assert_eq!(
            window_close_action(true, false, || panic!("already confirmed")),
            expected,
        );
    }

    #[test]
    fn sync_badge_hides_zero_and_caps_large_counts() {
        assert_eq!(format_sync_badge_count(0), None);
        assert_eq!(format_sync_badge_count(1).as_deref(), Some("1"));
        assert_eq!(format_sync_badge_count(999).as_deref(), Some("999"));
        assert_eq!(format_sync_badge_count(1000).as_deref(), Some("999+"));
    }

    #[test]
    fn focus_fetch_requires_a_departure_and_excludes_in_app_focus_changes() {
        let mut focus = super::FocusReturn::default();
        assert!(!focus.changed(false, true, false)); // Startup.
        assert!(!focus.changed(true, true, false));
        assert!(!focus.changed(true, false, true)); // Picker or popup.
        assert!(!focus.changed(false, true, false));
        assert!(!focus.changed(true, false, false));
        assert!(!focus.changed(false, true, true)); // Internal return.
        for _ in 0..2 {
            assert!(!focus.changed(true, false, false));
            assert!(focus.changed(false, true, false));
            assert!(!focus.changed(true, true, false));
        }
    }

    #[test]
    fn window_activation_reload_respects_suppression_and_cooldown() {
        let base = Instant::now();
        let after_cooldown = base + Duration::from_secs(5);

        assert!(!should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            None,
            true,
            false,
        ));
        assert!(!should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            None,
            false,
            true,
        ));
        assert!(!should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            Some(after_cooldown + Duration::from_millis(500)),
            false,
            false,
        ));
        assert!(!should_reload_on_window_activation(
            base + Duration::from_secs(2),
            Some(base),
            None,
            false,
            false,
        ));
        assert!(should_reload_on_window_activation(
            after_cooldown,
            Some(base),
            Some(after_cooldown - Duration::from_millis(1)),
            false,
            false,
        ));
        assert!(should_reload_on_window_activation(
            after_cooldown,
            None,
            None,
            false,
            false,
        ));
    }
}
