use githalo::i18n::LocalizedText;
use githalo::tr;
use githalo::tr_format;
use std::cell::Cell;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use githalo::branch_ops::BranchSnapshot;
use githalo::history_ops::RevertStatus;
use githalo::i18n::{GROUP_NAME, GROUP_NAME_REQUIRED};
use githalo::merge_ops::MergeStatus;
use githalo::rebase_ops::RebaseStatus;
use githalo::repo_admin::LinkedWorktreeInfo;
use githalo::workspace::{
    Action, CherryPickAction, DailyAction, DirectoryScope, GroupId, RepoOpAction, WorktreeId,
};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnimationExt, AnyElement, Bounds, BoxShadow, ClickEvent, Context, Entity, FocusHandle,
    Focusable, FontWeight, MouseButton, PathPromptOptions, Pixels, Point, Role, ScrollHandle,
    SharedString, Size, WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, anchored, div, point, prelude::*, px, rems, rgb, rgba, size,
};

use super::admin::{
    CloneRepoForm, CompareRevisionsDialog, FileInspectDialog, GitPathConfigDialog, InitRepoForm,
    ProxyConfigDialog, RemotesDialog, TagsDialog,
};
use super::branches::{
    BranchMenuTarget, CheckoutAndRebaseDialog, CheckoutRemoteForm, DeleteRemoteBranchDialog,
    short_branch_display,
};
use super::change_menu::{
    CommitChangeDirTarget, CommitChangeFileTarget, CreatePatchDialog, DropChangesDialog,
    ExtractChangesDialog, GetFromRevisionDialog,
};
use super::cherry_pick::{
    BatchCherryPickDialog, BatchRevertDialog, CherryPickAbortDialog, CherryPickDialog,
};
use super::components::*;
use super::daily::WorkingChangeMenuTarget;
use super::file_viewer::{
    DeleteProjectEntryDialog, GutterHunkPreviewDialog, ProjectEntryForm, ProjectEntryMenuTarget,
};
use super::history::{DiffSelectionSide, ParsedPatch};
use super::nested::AdoptNestedDialog;
use super::operations::{BranchForm, ReviewDialog, SetUpstreamForm};
use super::rebase::{InteractiveRebaseDialog, RebaseDialog};
use super::repo_ops::{
    AmendDialog, BranchAtForm, DeleteBranchForm, DeleteTagDialog, MergeDialog, RenameBranchForm,
    ResetDialog, ResolveConflictDialog, RevertDialog, RollbackDialog, TagForm, UndoCommitDialog,
};
use super::shelf::{DeleteShelfDialog, ShelveForm, UnshelveDialog};
use super::stash::{StashReview, StashSaveForm};
use super::toolbar::ToolbarPicker;
use super::worktrees::{CreateWorktreeForm, RemoveWorktreeDialog, SyncWorktreeDialog};
use super::{Confirm, DesktopView, Dismiss, TextField};

#[derive(Clone)]
pub(super) enum MenuKind {
    RepoTab(githalo::worktree::WorktreeId),
    RepositoryPath(WorktreeId),
    BranchPlacement,
    EditorTools,
    HistoryScope,
    HistoryHash(super::history::HashTarget),
    AuthorAvatar(githalo::avatars::Author),
    WorkingDiffActions,
    WorkingDiffView,
    DiffEncoding(super::history::encoding::Target),
    CommitDiffOptions(super::history::CommitTools),
    StashActions,
    ShelfActions,
    DiffText {
        patch: Rc<ParsedPatch>,
        side: DiffSelectionSide,
        clicked_row: Option<usize>,
    },
    WorktreeItem(LinkedWorktreeInfo),
    Branches,
    BranchActions {
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        name: String,
        is_current: bool,
        occupied: bool,
    },
    BranchTreeItem(BranchMenuTarget),
    BranchTreeSettings,
    TagRemotes,
    ProjectEntry(ProjectEntryMenuTarget),
    EditorGutter {
        path: PathBuf,
        line_idx: usize,
    },
    EditorBlameCommit {
        target: WorktreeTarget,
        oid: String,
        path: PathBuf,
        line_idx: usize,
    },
    WorkingChange(WorkingChangeMenuTarget),
    CommitViewOptions,
    CommitHistory,
    CommitOptions,
    Commit(String),
    Commits(Vec<String>),
    CommitChangedFile(CommitChangeFileTarget),
    SnapshotFile(Arc<githalo::history_ops::FileVersion>),
    CommitChangedDir(CommitChangeDirTarget),
    Add,
    Group(Option<GroupId>),
    Repository {
        id: WorktreeId,
        group: Option<GroupId>,
        nested_parent: Option<WorktreeId>,
    },
    Membership {
        id: WorktreeId,
        move_from: Option<GroupId>,
    },
}

#[derive(Clone, Copy)]
pub(super) enum PathOperation {
    Add(Option<GroupId>),
    Repair(WorktreeId),
}

#[derive(Clone, Debug)]
pub(super) enum PendingDirtyAction {
    CloseFile(PathBuf),
    ReloadFile(PathBuf),
    SwitchRepo(super::repo_tabs::Switch),
    SwitchLinkedWorktree {
        path: Option<PathBuf>,
        open_commit: bool,
    },
    SyncWorktree {
        path: PathBuf,
    },
    CloseWindow,
    QuitApp,
    RestartUpdate,
}

const FIRST_PARENT_HINT: (&str, usize) = ("history-first-parent", 0);

/// Only the display popover has a parent page to return to. An author
/// menu opens avatar preferences directly, at the position of that menu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HistoryPanel {
    Columns,
    AvatarsFromColumns,
    AvatarsFromAuthor,
    MoreFromAuthor,
    MoreFromColumns,
}

impl HistoryPanel {
    pub(super) fn parent(self) -> Option<Self> {
        match self {
            Self::MoreFromAuthor => Some(Self::AvatarsFromAuthor),
            Self::MoreFromColumns => Some(Self::AvatarsFromColumns),
            Self::AvatarsFromColumns => Some(Self::Columns),
            Self::Columns | Self::AvatarsFromAuthor => None,
        }
    }
}

pub(super) enum Overlay {
    AvatarPicker {
        anchor: Point<Pixels>,
        author: githalo::avatars::Author,
        directory: std::sync::Arc<githalo::avatars::hosting::Directory>,
        selected: Option<usize>,
    },
    HistoryDisplay {
        anchor: Point<Pixels>,
        page: HistoryPanel,
    },
    CommitRefs(super::history::RefPopup),
    ContainingRefs(Box<super::history::ContainingPopup>),
    Menu {
        kind: MenuKind,
        anchor: Point<Pixels>,
    },
    Dialog(Dialog),
    Toolbar(ToolbarPicker),
}

pub(super) enum Dialog {
    Terminal(Box<super::terminal::Picker>),
    TerminalOptions(Entity<super::terminal::Editor>),
    Typography(Box<super::admin::TypographyMenu>),
    CrossHistory,
    GroupName {
        group: Option<GroupId>,
        input: Entity<TextField>,
        error: Option<LocalizedText>,
    },
    DeleteGroup {
        id: GroupId,
        remove_repos: bool,
    },
    ClearGroup(Option<GroupId>),
    RemoveRepository {
        id: WorktreeId,
        remove_nested: bool,
    },
    BatchBranch(Entity<TextField>),
    BatchReview,
    NewBranch(BranchForm),
    SetUpstream(SetUpstreamForm),
    AddressPush {
        target: WorktreeTarget,
        serial: u64,
    },
    GitReview {
        picker: Option<Box<super::sync_review::BranchPicker>>,
        remote: Option<Box<super::operations::RemoteReviewState>>,
        kind: ReviewDialog,
        target: WorktreeTarget,
    },
    SaveStash(StashSaveForm),
    ReviewStash(StashReview),
    CherryPick(CherryPickDialog),
    BatchCherryPick(BatchCherryPickDialog),
    BatchRevert(BatchRevertDialog),
    AbortCherryPick(CherryPickAbortDialog),
    UndoCommit(UndoCommitDialog),
    Reset(ResetDialog),
    Revert(RevertDialog),
    Merge(MergeDialog),
    AbortMerge(Arc<MergeStatus>),
    ConfirmMergeCommit {
        status: Arc<MergeStatus>,
        snapshot: Arc<githalo::staging::ChangesSnapshot>,
        message: String,
    },
    AbortRevert(Arc<RevertStatus>),
    CreateTag(TagForm),
    DeleteTag(DeleteTagDialog),
    CreateBranchAt(BranchAtForm),
    RenameBranch(RenameBranchForm),
    DeleteBranch(DeleteBranchForm),
    CheckoutRemote(CheckoutRemoteForm),
    DeleteRemoteBranch(DeleteRemoteBranchDialog),
    CheckoutAndRebase(CheckoutAndRebaseDialog),
    ProjectEntryName(ProjectEntryForm),
    DeleteProjectEntry(DeleteProjectEntryDialog),
    GutterHunkPreview(GutterHunkPreviewDialog),
    ResolveConflict(ResolveConflictDialog),
    RollbackFile(RollbackDialog),
    AmendCommit(AmendDialog),
    Rebase(RebaseDialog),
    InteractiveRebase(InteractiveRebaseDialog),
    AbortRebase(Arc<RebaseStatus>),
    Shelve(ShelveForm),
    Unshelve(UnshelveDialog),
    DeleteShelf(DeleteShelfDialog),
    CloneRepo(CloneRepoForm),
    RepositoryNote(super::repository_note::NoteDialog),
    InitRepo(InitRepoForm),
    Remotes(Box<RemotesDialog>),
    GitPathConfig(GitPathConfigDialog),
    ProxyConfig(ProxyConfigDialog),
    CreateWorktree(CreateWorktreeForm),
    RemoveWorktree(RemoveWorktreeDialog),
    SyncWorktree(SyncWorktreeDialog),
    FileInspect(FileInspectDialog),
    BranchCompare(Box<super::branch_compare::BranchComparison>),
    CompareRevisions(CompareRevisionsDialog),
    Tags(TagsDialog),
    AdoptNested(AdoptNestedDialog),
    ExtractSelectedChanges(ExtractChangesDialog),
    DropSelectedChanges(DropChangesDialog),
    GetFromRevision(GetFromRevisionDialog),
    RestoreFile(super::change_menu::RestoreDialog),
    CreatePatch(CreatePatchDialog),
    Archive(Box<super::archive::Form>),
    ExportPatch(Box<super::patch::Export>),
    ImportPatch(Box<super::patch::Import>),
    Settings,
    About,
    Shortcuts,
    AppUpdate,
    CloseRepoTab(githalo::worktree::WorktreeTarget),
    UnsavedChanges(PendingDirtyAction),
    ErrorDetail {
        title: String,
        content: String,
    },
}

const MENU_PADDING: f32 = 4.;
const MENU_ENTRY_PADDING: f32 = 8.;
const MENU_MARGIN: f32 = 8.;
const MENU_ROW: f32 = 27.;
const MENU_TWO_LINES: f32 = 45.;
const MENU_DIVIDER: f32 = 7.;
const MENU_VIEW_PICKER: f32 = 29.;

#[derive(Clone, Copy)]
struct MenuLayout {
    scale: u16,
    content_height: f32,
}

thread_local! {
    static MENU_LAYOUT: Cell<MenuLayout> = const { Cell::new(MenuLayout {scale:100,content_height:0.}) };
}

// Popups need their bounds before the first frame. Round each row once,
// then use that exact pixel height for both placement and GPUI layout.
fn menu_row(base: f32) -> gpui::Div {
    let height = MENU_LAYOUT.with(|slot| {
        let mut layout = slot.get();
        let height = (base * f32::from(layout.scale) / 100.).round();
        layout.content_height += height;
        slot.set(layout);
        height
    });
    div()
        .h(px(height))
        .flex_shrink_0()
        .line_height(rems(1.1875))
}

pub(super) fn menu_entry(has_subtitle: bool) -> gpui::Div {
    menu_row(if has_subtitle {
        MENU_TWO_LINES
    } else {
        MENU_ROW
    })
    .flex()
    .flex_col()
    .justify_center()
    .px(px(MENU_ENTRY_PADDING))
}

pub(super) fn menu_label(label: impl Into<SharedString>, subtitle: Option<String>) -> AnyElement {
    menu_entry(subtitle.is_some())
        .text_color(rgb(theme().muted))
        .child(elide(label))
        .children(subtitle.map(|text| {
            elide(text)
                .text_size(rems(0.6875))
                .text_color(rgb(theme().subtle))
        }))
        .into_any_element()
}

fn with_menu_layout<T>(scale: u16, build: impl FnOnce() -> T) -> (T, Pixels) {
    MENU_LAYOUT.with(|slot| {
        let previous = slot.replace(MenuLayout {
            scale,
            content_height: 0.,
        });
        let items = build();
        let layout = slot.replace(previous);
        // Both menu surfaces have fixed padding and a 1px border.
        (items, px(layout.content_height + 2. * (MENU_PADDING + 1.)))
    })
}

pub(super) fn menu_width_px(kind: &MenuKind) -> f32 {
    match kind {
        MenuKind::Group(_) | MenuKind::Repository { .. } => 258.,
        MenuKind::RepositoryPath(_) => 285.,
        MenuKind::HistoryScope => 222.,
        MenuKind::DiffEncoding(_) => 288.,
        MenuKind::Branches => 360.,
        MenuKind::BranchTreeItem(target) => branch_tree_menu_width_px(target),
        MenuKind::BranchTreeSettings | MenuKind::TagRemotes => 272.,
        MenuKind::ProjectEntry(_) => 264.,
        MenuKind::EditorGutter { .. } => 272.,
        MenuKind::EditorBlameCommit { .. } => 260.,
        MenuKind::WorkingChange(_) => 268.,
        MenuKind::CommitViewOptions => 260.,
        MenuKind::CommitHistory => 360.,
        MenuKind::CommitOptions => 286.,
        MenuKind::Commit(_) => 272.,
        MenuKind::Commits(_) => 292.,
        MenuKind::CommitChangedFile(_) => 308.,
        MenuKind::CommitChangedDir(_) => 300.,
        MenuKind::WorktreeItem(_) => 280.,
        MenuKind::DiffText { .. } => 228.,
        _ => 242.,
    }
}

const BRANCH_TREE_MENU_MIN_WIDTH: f32 = 320.;
const BRANCH_TREE_MENU_MAX_WIDTH: f32 = 720.;
const BRANCH_LABEL_WIDTH_MARGIN: f32 = 1.35;

/// Long branch names are included in several branch actions, such as merge and rebase.
/// Reserve enough width for those labels while keeping a hard upper bound so a malformed or
/// generated ref cannot create an unbounded popup. The popup bounds code still clamps the final
/// window to the active display.
fn branch_tree_menu_width_px(target: &BranchMenuTarget) -> f32 {
    match target {
        BranchMenuTarget::Head { current_label, .. } => {
            branch_tree_menu_width_for_names(current_label, None)
        }
        BranchMenuTarget::Local { snapshot, name, .. }
        | BranchMenuTarget::Remote {
            snapshot,
            full_name: name,
            ..
        } => {
            let current_name = snapshot
                .branch_ref()
                .map(|reference| short_branch_display(&reference.to_string_lossy()).to_owned())
                .unwrap_or_else(|| "HEAD".to_owned());
            branch_tree_menu_width_for_names(name, Some(&current_name))
        }
        BranchMenuTarget::Tag { name, .. } => branch_tree_menu_width_for_names(name, None),
        BranchMenuTarget::RemoteRoot { remote_name, .. } => {
            branch_tree_menu_width_for_names(remote_name.as_deref().unwrap_or(""), None)
        }
    }
}

fn branch_tree_menu_width_for_names(primary: &str, secondary: Option<&str>) -> f32 {
    let text_width = branch_label_width(primary) + secondary.map_or(0., branch_label_width);
    (220. + text_width * BRANCH_LABEL_WIDTH_MARGIN)
        .clamp(BRANCH_TREE_MENU_MIN_WIDTH, BRANCH_TREE_MENU_MAX_WIDTH)
}

// Bound the estimate even for generated refs. Avoid shaping text while building a menu.
fn branch_label_width(text: &str) -> f32 {
    let mut width = 0.;
    for ch in text.chars() {
        // In the system UI font, wide Latin letters can be as wide as CJK.
        width += if ch.is_ascii() && !matches!(ch, 'M' | 'W' | 'm' | 'w' | '@' | '%') {
            7.5
        } else {
            14.
        };
        if width >= BRANCH_TREE_MENU_MAX_WIDTH {
            break;
        }
    }
    width
}

fn branch_pair_lines(label: &str) -> Option<(&str, &str)> {
    // The translations mark a natural break between refs. Git refs cannot contain LF.
    let padding = 2. * (MENU_ENTRY_PADDING + MENU_PADDING + 1.);
    if branch_label_width(label) * BRANCH_LABEL_WIDTH_MARGIN + padding > BRANCH_TREE_MENU_MAX_WIDTH
    {
        label.split_once('\n')
    } else {
        None
    }
}

/// Compute screen-space bounds for an independent floating popup menu window.
///
/// Unlike an in-window popover, the menu may freely extend beyond the main application window
/// onto the desktop (matching Rebased / native macOS menus), and is only constrained by the
/// active display's visible bounds so it never clips off-screen or behind the Dock / menu bar.
fn compute_popup_menu_bounds(
    parent_origin: Point<Pixels>,
    anchor_in_parent: Point<Pixels>,
    menu_size: Size<Pixels>,
    display_visible: Bounds<Pixels>,
) -> Bounds<Pixels> {
    let margin = px(MENU_MARGIN);
    let max_w = (display_visible.size.width - margin * 2.).max(px(160.));
    let max_h = (display_visible.size.height - margin * 2.).max(px(120.));
    let win_w = menu_size.width.min(max_w);
    let win_h = menu_size.height.min(max_h);

    let cursor_x = parent_origin.x + anchor_in_parent.x;
    let cursor_y = parent_origin.y + anchor_in_parent.y;

    let vis_left = display_visible.origin.x + margin;
    let vis_top = display_visible.origin.y + margin;
    let vis_right = display_visible.origin.x + display_visible.size.width - margin;
    let vis_bottom = display_visible.origin.y + display_visible.size.height - margin;

    let mut x = cursor_x + px(2.);
    if x + win_w > vis_right {
        let flipped = cursor_x - win_w - px(2.);
        if flipped >= vis_left {
            x = flipped;
        } else {
            x = (vis_right - win_w).max(vis_left);
        }
    }

    let mut y = cursor_y + px(4.);
    if y + win_h > vis_bottom {
        let above = cursor_y - win_h - px(4.);
        if above >= vis_top {
            y = above;
        } else {
            y = (vis_bottom - win_h).max(vis_top);
        }
    }

    Bounds::new(point(x, y), size(win_w, win_h))
}

fn menu_fits_in_parent_window(
    parent_origin: Point<Pixels>,
    parent_viewport: Size<Pixels>,
    popup_bounds: Bounds<Pixels>,
) -> bool {
    let margin = px(MENU_MARGIN);
    let local_x = popup_bounds.origin.x - parent_origin.x;
    let local_y = popup_bounds.origin.y - parent_origin.y;
    local_x >= margin
        && local_y >= margin
        && local_x + popup_bounds.size.width <= parent_viewport.width - margin
        && local_y + popup_bounds.size.height <= parent_viewport.height - margin
}

/// Low-level AppKit helpers for `WindowKind::PopUp` on macOS:
/// - Disables macOS's ~180 ms `NSWindowAnimationBehaviorUtilityWindow` fade-out ghosting.
/// - Allows instant `orderOut:` hiding and single-window `setFrame:display:` + `makeKeyAndOrderFront:`
///   reuse so rapid right-clicking never recreates Metal surfaces or leaves ghost windows behind.
#[cfg(target_os = "macos")]
mod mac_popup {
    use std::ffi::{c_char, c_void};
    use std::mem::transmute;

    use gpui::{Bounds, Pixels};

    type Id = *mut c_void;
    type Sel = *const c_void;
    type Bool = i8;

    const NS_POPUP_WINDOW_LEVEL: isize = 101;
    const NS_WINDOW_ANIMATION_BEHAVIOR_NONE: isize = 2;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NSRect {
        origin: NSPoint,
        size: NSSize,
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
        #[cfg(target_arch = "x86_64")]
        fn objc_msgSend_stret();
    }

    unsafe fn sel(name: &[u8]) -> Sel {
        unsafe { sel_registerName(name.as_ptr().cast()) }
    }

    unsafe fn msg_id(obj: Id, s: Sel) -> Id {
        let f: unsafe extern "C" fn(Id, Sel) -> Id =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    unsafe fn msg_isize(obj: Id, s: Sel) -> isize {
        let f: unsafe extern "C" fn(Id, Sel) -> isize =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    unsafe fn msg_usize(obj: Id, s: Sel) -> usize {
        let f: unsafe extern "C" fn(Id, Sel) -> usize =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    unsafe fn msg_id_usize(obj: Id, s: Sel, arg: usize) -> Id {
        let f: unsafe extern "C" fn(Id, Sel, usize) -> Id =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, arg) }
    }

    unsafe fn msg_void_isize(obj: Id, s: Sel, arg: isize) {
        let f: unsafe extern "C" fn(Id, Sel, isize) =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, arg) }
    }

    unsafe fn msg_void_id(obj: Id, s: Sel, arg: Id) {
        let f: unsafe extern "C" fn(Id, Sel, Id) = unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, arg) }
    }

    unsafe fn msg_void_point(obj: Id, s: Sel, arg: NSPoint) {
        let f: unsafe extern "C" fn(Id, Sel, NSPoint) =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, arg) }
    }

    unsafe fn msg_void_rect_bool(obj: Id, s: Sel, rect: NSRect, flag: Bool) {
        let f: unsafe extern "C" fn(Id, Sel, NSRect, Bool) =
            unsafe { transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, rect, flag) }
    }

    unsafe fn msg_rect(obj: Id, s: Sel) -> NSRect {
        #[cfg(target_arch = "aarch64")]
        {
            let f: unsafe extern "C" fn(Id, Sel) -> NSRect =
                unsafe { transmute(objc_msgSend as *const ()) };
            unsafe { f(obj, s) }
        }
        #[cfg(target_arch = "x86_64")]
        {
            let f: unsafe extern "C" fn(*mut NSRect, Id, Sel) =
                unsafe { transmute(objc_msgSend_stret as *const ()) };
            let mut out = NSRect {
                origin: NSPoint { x: 0.0, y: 0.0 },
                size: NSSize {
                    width: 0.0,
                    height: 0.0,
                },
            };
            unsafe { f(&mut out, obj, s) };
            out
        }
    }

    unsafe fn shared_app() -> Id {
        let cls = unsafe { objc_getClass(c"NSApplication".as_ptr()) };
        if cls.is_null() {
            return std::ptr::null_mut();
        }
        unsafe { msg_id(cls, sel(b"sharedApplication\0")) }
    }

    /// Capture the freshly opened `WindowKind::PopUp` `NSPanel` (`level == NSPopUpWindowLevel`),
    /// disable its Utility fade animation, and return its raw pointer as `usize`.
    pub(super) fn capture_active_popup_window() -> Option<usize> {
        unsafe {
            let app = shared_app();
            if app.is_null() {
                return None;
            }
            let key_win = msg_id(app, sel(b"keyWindow\0"));
            if !key_win.is_null() && msg_isize(key_win, sel(b"level\0")) == NS_POPUP_WINDOW_LEVEL {
                msg_void_isize(
                    key_win,
                    sel(b"setAnimationBehavior:\0"),
                    NS_WINDOW_ANIMATION_BEHAVIOR_NONE,
                );
                return Some(key_win as usize);
            }
            let windows = msg_id(app, sel(b"windows\0"));
            if windows.is_null() {
                return None;
            }
            let count = msg_usize(windows, sel(b"count\0"));
            for i in (0..count).rev() {
                let win = msg_id_usize(windows, sel(b"objectAtIndex:\0"), i);
                if !win.is_null() && msg_isize(win, sel(b"level\0")) == NS_POPUP_WINDOW_LEVEL {
                    msg_void_isize(
                        win,
                        sel(b"setAnimationBehavior:\0"),
                        NS_WINDOW_ANIMATION_BEHAVIOR_NONE,
                    );
                    return Some(win as usize);
                }
            }
            None
        }
    }

    /// Hide the popup panel immediately with zero fade-out animation.
    pub(super) fn hide_window(raw: usize) {
        if raw == 0 {
            return;
        }
        unsafe {
            let win = raw as Id;
            msg_void_isize(
                win,
                sel(b"setAnimationBehavior:\0"),
                NS_WINDOW_ANIMATION_BEHAVIOR_NONE,
            );
            msg_void_id(win, sel(b"orderOut:\0"), std::ptr::null_mut());
        }
    }

    /// Reposition, resize, and show the reused popup panel immediately with zero animation.
    pub(super) fn reposition_and_show(raw: usize, bounds: Bounds<Pixels>) {
        if raw == 0 {
            return;
        }
        unsafe {
            let win = raw as Id;
            let app = shared_app();
            let main_win = if app.is_null() {
                std::ptr::null_mut()
            } else {
                msg_id(app, sel(b"mainWindow\0"))
            };
            let mut screen = if !main_win.is_null() {
                msg_id(main_win, sel(b"screen\0"))
            } else {
                std::ptr::null_mut()
            };
            if screen.is_null() {
                screen = msg_id(win, sel(b"screen\0"));
            }
            if screen.is_null() {
                let screen_cls = objc_getClass(c"NSScreen".as_ptr());
                if !screen_cls.is_null() {
                    screen = msg_id(screen_cls, sel(b"mainScreen\0"));
                }
            }
            if screen.is_null() {
                return;
            }
            let screen_frame = msg_rect(screen, sel(b"frame\0"));
            let w = bounds.size.width.as_f32() as f64;
            let h = bounds.size.height.as_f32() as f64;
            let x = screen_frame.origin.x + bounds.origin.x.as_f32() as f64;
            let y = screen_frame.origin.y + screen_frame.size.height
                - bounds.origin.y.as_f32() as f64
                - h;
            let rect = NSRect {
                origin: NSPoint { x, y },
                size: NSSize {
                    width: w,
                    height: h,
                },
            };
            msg_void_isize(
                win,
                sel(b"setAnimationBehavior:\0"),
                NS_WINDOW_ANIMATION_BEHAVIOR_NONE,
            );
            let cur_frame = msg_rect(win, sel(b"frame\0"));
            if (cur_frame.size.width - w).abs() < 0.5 && (cur_frame.size.height - h).abs() < 0.5 {
                msg_void_point(win, sel(b"setFrameOrigin:\0"), NSPoint { x, y });
            } else {
                msg_void_rect_bool(win, sel(b"setFrame:display:\0"), rect, 0);
            }
            msg_void_id(win, sel(b"makeKeyAndOrderFront:\0"), std::ptr::null_mut());
        }
    }
}

/// Native floating popup window (`WindowKind::PopUp`) hosting any `MenuKind`, allowing context
/// menus and dropdowns to extend freely outside the main application window without covering UI.
/// On macOS this single window is kept alive and reused across right-clicks (`orderOut:` /
/// `setFrame:display:` with `NSWindowAnimationBehaviorNone`) for sub-millisecond, zero-ghosting
/// response even under rapid clicking.
pub(super) struct PopupMenuWindow {
    parent: WeakEntity<DesktopView>,
    kind: MenuKind,
    focus: FocusHandle,
    scroll: ScrollHandle,
    ui_scale: u16,
    visible: bool,
    seen_active: bool,
    show_seq: u64,
}

impl PopupMenuWindow {
    fn new(
        parent: WeakEntity<DesktopView>,
        kind: MenuKind,
        ui_scale: u16,
        show_seq: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let seen_active = window.is_window_active();
        cx.observe_window_activation(window, |this, window, cx| {
            if !this.visible {
                return;
            }
            if window.is_window_active() {
                this.seen_active = true;
            } else if this.seen_active {
                this.hide_or_close(window, cx);
            }
        })
        .detach();
        Self {
            parent,
            kind,
            focus,
            scroll: ScrollHandle::new(),
            ui_scale,
            visible: true,
            seen_active,
            show_seq,
        }
    }

    fn hide_or_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.seen_active = false;
        let expected_seq = self.show_seq;
        let parent_weak = self.parent.clone();

        #[cfg(target_os = "macos")]
        {
            let _ = window;
            cx.defer(move |cx| {
                if let Some(parent) = parent_weak.upgrade() {
                    let ns_to_hide = parent.update(cx, |view, cx| {
                        if view.popup_menu_seq == expected_seq {
                            if view.popup_menu_kind.is_some() {
                                view.suppress_activation_reload(Duration::from_millis(1500));
                            }
                            view.popup_menu_kind = None;
                            cx.notify();
                            view.popup_ns_window
                        } else {
                            None
                        }
                    });
                    if let Some(raw) = ns_to_hide {
                        mac_popup::hide_window(raw);
                    }
                }
            });
        }

        #[cfg(not(target_os = "macos"))]
        {
            let this_handle = window.window_handle();
            window.remove_window();
            cx.defer(move |cx| {
                if let Some(parent) = parent_weak.upgrade() {
                    parent.update(cx, |view, cx| {
                        if view.popup_menu_seq == expected_seq
                            && view
                                .popup_menu
                                .as_ref()
                                .is_some_and(|h| gpui::AnyWindowHandle::from(*h) == this_handle)
                        {
                            if view.popup_menu_kind.is_some() {
                                view.suppress_activation_reload(Duration::from_millis(1500));
                            }
                            view.popup_menu = None;
                            view.popup_menu_kind = None;
                            cx.notify();
                        }
                    });
                }
            });
        }
    }
}

impl Render for PopupMenuWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.visible {
            return div().into_any_element();
        }
        let Some(parent) = self.parent.upgrade() else {
            window.remove_window();
            return div().into_any_element();
        };
        let scale = self.ui_scale as f32 / 100.;
        window.set_rem_size(px(16. * scale));
        let kind = self.kind.clone();
        let (items, _) = parent.update(cx, |view, cx| view.menu_layout(&kind, cx));
        div()
            .id("native-popup-menu")
            .key_context("GitClient")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                this.hide_or_close(window, cx);
            }))
            .role(Role::Menu)
            .size_full()
            .bg(rgb(theme().popup))
            .text_color(rgb(theme().text))
            .text_size(rems(0.8125))
            .line_height(rems(1.22))
            .border_1()
            .border_color(rgb(theme().border_strong))
            .rounded(px(8.))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(MENU_PADDING))
            .children(items)
            .into_any_element()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathPromptLaunchMode {
    Immediate,
    NextFrame,
    WaitMainWindowActive,
}

fn path_prompt_launch_mode(
    had_overlay: bool,
    had_popup_window: bool,
    main_window_active: bool,
) -> PathPromptLaunchMode {
    if had_popup_window || !main_window_active {
        PathPromptLaunchMode::WaitMainWindowActive
    } else if had_overlay {
        PathPromptLaunchMode::NextFrame
    } else {
        PathPromptLaunchMode::Immediate
    }
}

impl DesktopView {
    /// Hide the currently visible popup menu immediately (reusing the native panel on macOS for
    /// instant zero-ghosting re-opening).
    pub(super) fn close_popup_menu(&mut self, cx: &mut Context<Self>) {
        if self.popup_menu_kind.is_some() {
            self.suppress_activation_reload(Duration::from_millis(1500));
            cx.notify();
        }
        self.popup_menu_seq = self.popup_menu_seq.wrapping_add(1);
        self.popup_menu_kind = None;

        #[cfg(target_os = "macos")]
        if let Some(raw) = self.popup_ns_window {
            mac_popup::hide_window(raw);
            if let Some(handle) = self.popup_menu {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |popup, _, cx| {
                        popup.visible = false;
                        popup.seen_active = false;
                        cx.notify();
                    });
                });
            }
            return;
        }

        if let Some(handle) = self.popup_menu.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
    }

    /// Permanently destroy any cached popup menu window (called when the main window closes so
    /// `QuitMode::LastWindowClosed` exits cleanly).
    pub(super) fn destroy_popup_menu(&mut self, cx: &mut Context<Self>) {
        self.popup_menu_seq = self.popup_menu_seq.wrapping_add(1);
        self.popup_menu_kind = None;
        #[cfg(target_os = "macos")]
        if let Some(raw) = self.popup_ns_window.take() {
            mac_popup::hide_window(raw);
        }
        if let Some(handle) = self.popup_menu.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
    }

    /// Execute a menu item's action against the main application window so dialogs, focus, and
    /// tabs always target the main window even when the menu was rendered in an external popup.
    pub(super) fn run_menu_action<F>(
        &mut self,
        event: &ClickEvent,
        clicked_window: &mut Window,
        cx: &mut Context<Self>,
        run: Rc<F>,
    ) where
        F: Fn(&mut DesktopView, &ClickEvent, &mut Window, &mut Context<DesktopView>) + 'static,
    {
        let clicked_handle = clicked_window.window_handle();
        let main_handle = self.main_window.unwrap_or(clicked_handle);
        if clicked_handle == main_handle {
            run(self, event, clicked_window, cx);
            return;
        }
        let event = event.clone();
        let parent_entity = cx.entity().clone();
        cx.defer(move |cx| {
            let _ = main_handle.update(cx, |_, main_window, cx| {
                parent_entity.update(cx, |view, cx| {
                    run(view, &event, main_window, cx);
                    if view.popup_menu_kind.is_some()
                        && let Some(popup) = view.popup_menu
                    {
                        let _ = popup.update(cx, |_, _, cx| cx.notify());
                    }
                    // 当外部弹出菜单项打开主窗口对话框且并未切入异步目录选择器时，恢复主窗口前台激活态，
                    // 防止关闭 PopUp 窗口后焦点残留在即将销毁的临时窗口上。
                    if view.popup_menu_kind.is_none()
                        && !view.path_prompt_open
                        && !main_window.is_window_active()
                    {
                        main_window.activate_window();
                    }
                });
            });
        });
    }

    fn measure_menu_size(&mut self, kind: &MenuKind, cx: &mut Context<Self>) -> Size<Pixels> {
        let scale = self.ui_scale as f32 / 100.;
        let (_, height) = self.menu_layout(kind, cx);
        size(px(menu_width_px(kind) * scale.max(1.)), height)
    }

    // Probe once per menu, never while measuring or drawing it. The cells
    // belong to that particular menu instance, even in a native popup.
    fn check_menu_paths(&self, kind: &MenuKind, cx: &mut Context<Self>) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let (path, prior, file, dir) = match kind {
            MenuKind::CommitChangedFile(item) => (
                target.root.join(&item.file.path),
                item.file
                    .previous_path
                    .as_ref()
                    .map(|p| target.root.join(p)),
                Some(Rc::downgrade(&item.local)),
                None,
            ),
            MenuKind::CommitChangedDir(item) => (
                target.root.join(&item.dir_path),
                None,
                None,
                Some(Rc::downgrade(&item.exists)),
            ),
            _ => return,
        };
        let job = cx.background_executor().spawn(async move {
            if prior.is_none() {
                (path.is_file(), false, path.is_dir())
            } else {
                (path.is_file(), prior.is_some_and(|p| p.is_file()), false)
            }
        });
        cx.spawn(async move |view, cx| {
            let (exists, old, folder) = job.await;
            let _ = view.update(cx, |view, cx| {
                if view.active_worktree() != Some(&target) {
                    return;
                }
                if let Some(cell) = file.and_then(|v| v.upgrade()) {
                    cell.set((exists, old));
                } else if let Some(cell) = dir.and_then(|v| v.upgrade()) {
                    cell.set(folder);
                } else {
                    return;
                }
                if view.popup_menu_kind.is_some()
                    && let Some(handle) = view.popup_menu
                {
                    let _ = handle.update(cx, |_, _, cx| cx.notify());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Match only the kind of a toolbar menu. Native popups are separate
    /// windows, while the fallback and history scope live in the main overlay.
    pub(super) fn menu_open(&self, kind: &MenuKind) -> bool {
        let requested = std::mem::discriminant(kind);
        self.popup_menu_kind == Some(requested)
            || matches!(&self.overlay, Some(Overlay::Menu { kind, .. }) if std::mem::discriminant(kind)==requested)
    }

    pub(super) fn open_menu(
        &mut self,
        kind: MenuKind,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let main_handle = window.window_handle();
        self.main_window = Some(main_handle);
        self.remember_focus(window, cx);
        if matches!(self.overlay, Some(Overlay::Menu { .. })) {
            self.overlay = None;
            cx.notify();
        }

        // This toolbar dropdown belongs to its button, not the pointer. Its
        // in-window anchor is clamped by the overlay even at narrow widths.
        if matches!(
            kind,
            MenuKind::HistoryScope | MenuKind::RepositoryPath(_) | MenuKind::DiffEncoding(_)
        ) {
            if self.popup_menu_kind.is_some() {
                self.close_popup_menu(cx);
            }
            self.overlay = Some(Overlay::Menu {
                kind,
                anchor: anchor + point(px(0.), px(4.)),
            });
            self.overlay_focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.check_menu_paths(&kind, cx);
        let menu_size = self.measure_menu_size(&kind, cx);
        let parent_bounds = window.bounds();
        let viewport = window.viewport_size();
        let display = window.display(cx);
        let display_id = display.as_ref().map(|d| d.id());
        let display_visible = display
            .as_ref()
            .map(|d| d.visible_bounds())
            .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.))));
        let popup_bounds =
            compute_popup_menu_bounds(parent_bounds.origin, anchor, menu_size, display_visible);

        if menu_fits_in_parent_window(parent_bounds.origin, viewport, popup_bounds) {
            if self.popup_menu_kind.is_some() {
                self.close_popup_menu(cx);
            }
            let local_anchor = popup_bounds.origin - parent_bounds.origin;
            self.overlay = Some(Overlay::Menu {
                kind,
                anchor: local_anchor,
            });
            self.overlay_focus.focus(window, cx);
            cx.notify();
            return;
        }

        // Immediately hide any previously visible popup with zero fade-out before opening/moving.
        #[cfg(target_os = "macos")]
        if let Some(raw) = self.popup_ns_window {
            mac_popup::hide_window(raw);
        }
        #[cfg(not(target_os = "macos"))]
        self.close_popup_menu(cx);

        let seq = self.popup_menu_seq.wrapping_add(1);
        self.popup_menu_seq = seq;
        self.popup_menu_kind = Some(std::mem::discriminant(&kind));
        // The reused native panel does not redraw the parent on its own.
        cx.notify();
        let parent_entity = cx.entity().clone();
        let parent_weak = parent_entity.downgrade();
        let ui_scale = self.ui_scale;

        // Defer window mutation outside `DesktopView`'s active `&mut self` update borrow because
        // GPUI synchronously calls `window.draw(cx)` inside `open_window`, which renders
        // `PopupMenuWindow` and calls `parent.update(...)`.
        cx.defer(move |cx| {
            let (still_current, existing_handle) = {
                let view = parent_entity.read(cx);
                (view.popup_menu_seq == seq, view.popup_menu)
            };
            if !still_current {
                return;
            }

            // Fast path on macOS: reuse the existing `NSPanel` + Metal surface with zero flicker
            // and zero fade-out ghosting.
            #[cfg(target_os = "macos")]
            if let Some(handle) = existing_handle
                && let Some(raw) = parent_entity.read(cx).popup_ns_window
            {
                let popup_kind = kind.clone();
                let updated = handle.update(cx, |popup, popup_window, cx| {
                    popup.kind = popup_kind;
                    popup.ui_scale = ui_scale;
                    popup.visible = true;
                    popup.seen_active = false;
                    popup.show_seq = seq;
                    popup.scroll.set_offset(point(px(0.), px(0.)));
                    popup.focus.focus(popup_window, cx);
                    cx.notify();
                });
                if updated.is_ok() {
                    // Called outside `handle.update(...)` so `setFrame:display:` -> `resize_callback`
                    // never re-enters an active window borrow.
                    mac_popup::reposition_and_show(raw, popup_bounds);
                    return;
                }
                // Window was unexpectedly closed externally; clear stale handle and recreate below.
                parent_entity.update(cx, |view, _| {
                    view.popup_menu = None;
                    view.popup_ns_window = None;
                });
            }

            if let Some(stale) = existing_handle {
                parent_entity.update(cx, |view, _| {
                    if view.popup_menu == Some(stale) {
                        view.popup_menu = None;
                    }
                    #[cfg(target_os = "macos")]
                    {
                        view.popup_ns_window = None;
                    }
                });
                let _ = stale.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
            let popup_kind = kind.clone();
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(popup_bounds)),
                    titlebar: None,
                    focus: true,
                    show: true,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    display_id,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                move |popup_window, cx| {
                    cx.new(|cx| {
                        PopupMenuWindow::new(
                            parent_weak,
                            popup_kind,
                            ui_scale,
                            seq,
                            popup_window,
                            cx,
                        )
                    })
                },
            );

            match opened {
                Ok(handle) => {
                    #[cfg(target_os = "macos")]
                    let captured_ns = mac_popup::capture_active_popup_window();
                    parent_entity.update(cx, |view, cx| {
                        if view.popup_menu_seq == seq {
                            view.popup_menu = Some(handle);
                            view.popup_menu_kind = Some(std::mem::discriminant(&kind));
                            #[cfg(target_os = "macos")]
                            {
                                view.popup_ns_window = captured_ns;
                            }
                            cx.notify();
                        } else {
                            #[cfg(target_os = "macos")]
                            if let Some(raw) = captured_ns {
                                mac_popup::hide_window(raw);
                            }
                            cx.defer(move |cx| {
                                let _ = handle.update(cx, |_, window, _| {
                                    window.remove_window();
                                });
                            });
                        }
                    });
                }
                Err(_) => {
                    // Graceful fallback to in-window popover on platforms without PopUp window support.
                    let _ = main_handle.update(cx, |_, main_window, cx| {
                        parent_entity.update(cx, |view, cx| {
                            if view.popup_menu_seq == seq {
                                view.popup_menu_kind = None;
                                view.overlay = Some(Overlay::Menu {
                                    kind,
                                    anchor: anchor + point(px(1.), px(9.)),
                                });
                                view.overlay_focus.focus(main_window, cx);
                                cx.notify();
                            }
                        });
                    });
                }
            }
        });
    }

    pub(super) fn replace_menu(&mut self, kind: MenuKind, cx: &mut Context<Self>) {
        if self.popup_menu_kind.is_some()
            && let Some(handle) = self.popup_menu
        {
            self.popup_menu_kind = Some(std::mem::discriminant(&kind));
            let next_size = self.measure_menu_size(&kind, cx);
            let next_kind = kind;
            #[cfg(target_os = "macos")]
            let raw_ns = self.popup_ns_window;
            cx.defer(move |cx| {
                let mut resized_bounds: Option<Bounds<Pixels>> = None;
                let _ = handle.update(cx, |popup, window, cx| {
                    popup.kind = next_kind;
                    popup.scroll.set_offset(point(px(0.), px(0.)));
                    let cur = window.bounds();
                    let display_visible = window
                        .display(cx)
                        .map(|d| d.visible_bounds())
                        .unwrap_or_else(|| {
                            Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)))
                        });
                    let max_w = (display_visible.size.width - px(2. * MENU_MARGIN)).max(px(160.));
                    let max_h = (display_visible.size.height - px(2. * MENU_MARGIN)).max(px(120.));
                    let next_w = next_size.width.min(max_w);
                    let next_h = next_size.height.min(max_h);
                    let clamped_x = cur
                        .origin
                        .x
                        .min(
                            display_visible.origin.x + display_visible.size.width
                                - px(MENU_MARGIN)
                                - next_w,
                        )
                        .max(display_visible.origin.x + px(MENU_MARGIN));
                    let clamped_y = cur
                        .origin
                        .y
                        .min(
                            display_visible.origin.y + display_visible.size.height
                                - px(MENU_MARGIN)
                                - next_h,
                        )
                        .max(display_visible.origin.y + px(MENU_MARGIN));
                    resized_bounds = Some(Bounds::new(
                        point(clamped_x, clamped_y),
                        size(next_w, next_h),
                    ));
                    #[cfg(not(target_os = "macos"))]
                    window.resize(size(next_w, next_h));
                    cx.notify();
                });
                #[cfg(target_os = "macos")]
                if let (Some(raw), Some(bounds)) = (raw_ns, resized_bounds) {
                    mac_popup::reposition_and_show(raw, bounds);
                }
            });
            return;
        }
        if let Some(Overlay::Menu { kind: current, .. }) = &mut self.overlay {
            *current = kind;
            cx.notify();
        }
    }

    /// Dismiss the active overlay after a confirmed submit action has already been dispatched.
    /// Unlike `close_overlay`, this never emits `CancelPreview`/`CancelReview`/`CloseConflict`
    /// that would invalidate a just-dispatched execution referencing `preview_id`.
    pub(super) fn dismiss_overlay_after_submit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_popup_menu(cx);
        let _ = self.overlay.take();
        self.previous_focus
            .take()
            .unwrap_or_else(|| self.focus.clone())
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data_form.is_some()
            && matches!(self.overlay, Some(Overlay::Dialog(Dialog::Settings)))
        {
            self.dismiss_data_form(cx);
            return;
        }
        if self.restore_archive_origin(window, cx)
            || self.dismiss_typography_menu(window, cx)
            || self.return_to_terminal_settings(window, cx)
        {
            return;
        }
        self.close_popup_menu(cx);
        let previous = self.overlay.take();
        if matches!(previous, Some(Overlay::Dialog(Dialog::Remotes(_)))) {
            self.workspace.repo_ops.cancel_remote_list();
        }
        if matches!(previous, Some(Overlay::Dialog(Dialog::Settings))) {
            self.terminal.clear_test();
        }
        if matches!(previous, Some(Overlay::Dialog(Dialog::BatchReview))) {
            self.leave_batch_dialog();
        }
        if matches!(
            previous,
            Some(Overlay::Menu {
                kind: MenuKind::HistoryScope,
                ..
            })
        ) {
            self.hover_status_row(FIRST_PARENT_HINT, None, cx);
        }
        self.mirror_probe = None;
        if matches!(previous, Some(Overlay::Dialog(Dialog::CrossHistory))) {
            self.cross.dismiss()
        }
        if (matches!(previous, Some(Overlay::Dialog(Dialog::GitReview { .. })))
            || matches!(&previous, Some(Overlay::Dialog(Dialog::BranchCompare(c))) if c.has_preview()))
            && self.workspace.daily.has_review()
        {
            self.dispatch_daily(DailyAction::CancelReview, cx);
        }
        if matches!(previous, Some(Overlay::Dialog(Dialog::CherryPick(_))))
            && (self.workspace.cherry_pick.preparing
                || self.workspace.cherry_pick.preview.is_some())
        {
            self.dispatch_cherry_pick(CherryPickAction::CancelPreview, cx);
        }
        if matches!(
            previous,
            Some(Overlay::Dialog(
                Dialog::Reset(_)
                    | Dialog::Revert(_)
                    | Dialog::Merge(_)
                    | Dialog::Rebase(_)
                    | Dialog::InteractiveRebase(_),
            ))
        ) && (self.workspace.repo_ops.preparing || self.workspace.repo_ops.preview.is_some())
        {
            self.dispatch_repo_op(RepoOpAction::CancelPreview, cx);
        }
        if matches!(previous, Some(Overlay::Dialog(Dialog::ResolveConflict(_))))
            && (self.workspace.repo_ops.conflict_loading
                || self.workspace.repo_ops.conflict.is_some())
        {
            self.dispatch_repo_op(RepoOpAction::CloseConflict, cx);
        }
        if matches!(previous, Some(Overlay::Dialog(Dialog::AdoptNested(_))))
            && self.workspace.container_discovery.is_some()
        {
            self.workspace.dispatch(Action::ClearContainerDiscovery);
        }
        self.previous_focus
            .take()
            .unwrap_or_else(|| self.focus.clone())
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn remember_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.overlay.is_none() {
            self.previous_focus = window.focused(cx);
        }
    }

    pub(super) fn advance_focus(&self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            &self.overlay,
            Some(Overlay::Dialog(Dialog::Terminal(form))) if form.is_settings() && form.loading()
        ) {
            // The input shield has no tab stops until discovery finishes.
            return;
        }
        let step = |window: &mut Window, cx: &mut Context<Self>| {
            if reverse {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
        };
        step(window, cx);
        if self.overlay.is_some() && !self.overlay_focus.contains_focused(window, cx) {
            self.overlay_focus.focus(window, cx);
            window.focus_next(cx);
        }
    }

    pub(super) fn select_path(
        &mut self,
        operation: PathOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_path_prompt(window, cx, move |view, cx| {
            view.launch_path_prompt(operation, cx)
        });
    }

    // Folder pickers and Save As need the same handoff from a native popup
    // to the main window, particularly for dialog ownership on Windows.
    pub(super) fn begin_path_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        launch: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if self.path_prompt_open {
            return;
        }
        let had_overlay = self.overlay.is_some();
        let had_popup_window = self.popup_menu_kind.is_some()
            || (!cfg!(target_os = "macos") && self.popup_menu.is_some());
        let main_window_active = window.is_window_active();
        let main_handle = self.main_window.unwrap_or_else(|| window.window_handle());
        let launch_mode =
            path_prompt_launch_mode(had_overlay, had_popup_window, main_window_active);

        if had_overlay || had_popup_window {
            self.close_overlay(window, cx);
        }
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        self.notice = None;

        match launch_mode {
            PathPromptLaunchMode::Immediate => {
                launch(self, cx);
            }
            PathPromptLaunchMode::NextFrame => {
                let weak = cx.entity().downgrade();
                window.on_next_frame(move |_, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        launch(view, cx);
                    });
                });
            }
            PathPromptLaunchMode::WaitMainWindowActive => {
                // 在 Windows 上，外部 `WindowKind::PopUp` 窗口关闭后需等主窗口真正重新成为操作系统前台活动窗口，
                // 否则 `GetActiveWindow()` 可能命中刚关闭 `dialog_owner` 的弹窗或返回 NULL，导致原生目录选择器闪退。
                if !window.is_window_active() {
                    window.activate_window();
                }
                cx.spawn(async move |view, cx| {
                    for attempt in 0..16 {
                        cx.background_executor()
                            .timer(Duration::from_millis(16))
                            .await;
                        let popup_closed = view
                            .read_with(cx, |v, _| {
                                v.popup_menu_kind.is_none()
                                    && (cfg!(target_os = "macos") || v.popup_menu.is_none())
                            })
                            .unwrap_or(true);
                        let Ok(main_active) =
                            cx.update_window(main_handle, |_, w, _| w.is_window_active())
                        else {
                            let _ = view.update(cx, |view, cx| {
                                view.path_prompt_open = false;
                                cx.notify();
                            });
                            return;
                        };
                        if popup_closed && main_active {
                            break;
                        }
                        if popup_closed && !main_active && attempt == 1 {
                            let _ = cx.update_window(main_handle, |_, w, _| {
                                if !w.is_window_active() {
                                    w.activate_window();
                                }
                            });
                        }
                    }
                    let _ = view.update(cx, |view, cx| {
                        launch(view, cx);
                    });
                })
                .detach();
            }
        }
    }

    fn launch_path_prompt(&mut self, operation: PathOperation, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: matches!(operation, PathOperation::Add(_)),
            prompt: Some(
                match operation {
                    PathOperation::Add(_) => {
                        tr!(DIALOG_SELECT_LOCAL_REPOSITORY_DIRECTORY)
                    }
                    PathOperation::Repair(_) => {
                        tr!(DIALOG_SELECT_NEW_REPOSITORY_DIRECTORY)
                    }
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |view, cx| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(Duration::from_millis(1500));
                match result {
                    Ok(Ok(Some(paths))) => match operation {
                        PathOperation::Add(group) if !paths.is_empty() => {
                            view.dispatch(Action::AddRepos { paths, group }, cx);
                        }
                        PathOperation::Repair(id) => {
                            if let Some(path) = paths.into_iter().next() {
                                view.dispatch(Action::RepairRepo { id, path }, cx);
                            }
                        }
                        PathOperation::Add(_) => {}
                    },
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        view.notice = Some(tr_format!(DialogFailedSelectDirectory, error));
                    }
                    Err(_) => {
                        view.notice =
                            Some(tr!(DIALOG_DIRECTORY_PICKER_CLOSED_PLEASE_TRY_AGAIN).into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_group_name(
        &mut self,
        group: Option<GroupId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = group
            .and_then(|group| {
                self.workspace
                    .groups
                    .iter()
                    .find(|row| row.id == Some(group))
            })
            .map_or_else(String::new, |row| row.name.clone());
        let input = cx.new(|cx| TextField::new(GROUP_NAME, name, true, cx));
        self.close_popup_menu(cx);
        self.remember_focus(window, cx);
        input.focus_handle(cx).focus(window, cx);
        self.overlay = Some(Overlay::Dialog(Dialog::GroupName {
            group,
            input,
            error: None,
        }));
        cx.notify();
    }

    pub(super) fn open_confirmation(
        &mut self,
        dialog: Dialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_popup_menu(cx);
        self.remember_focus(window, cx);
        self.overlay_focus.focus(window, cx);
        self.overlay = Some(Overlay::Dialog(dialog));
        cx.notify();
    }

    fn confirm_group_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GroupName {
            group,
            input,
            error,
        })) = &mut self.overlay
        else {
            return;
        };
        let field = input.read(cx);
        if field.is_composing() {
            return;
        }
        let name = field.text().trim().to_string();
        if name.is_empty() {
            *error = Some(GROUP_NAME_REQUIRED);
            input.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let action = match group {
            Some(id) => Action::RenameGroup { id: *id, name },
            None => Action::CreateGroup(name),
        };
        self.close_overlay(window, cx);
        self.dispatch(action, cx);
    }

    pub(super) fn render_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let centered = || {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
        };
        let backdrop = div()
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.close_overlay(window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _, window, cx| {
                    view.close_overlay(window, cx);
                    cx.stop_propagation();
                }),
            );
        let overlay = match self.overlay.as_ref()? {
            Overlay::AvatarPicker {
                anchor,
                author,
                directory,
                selected,
            } => div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(self.avatar_picker(*anchor, author, directory, *selected, window, cx))
                .into_any_element(),
            Overlay::HistoryDisplay { anchor, page } => div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(self.history_display_panel(*anchor, *page, window, cx))
                .into_any_element(),
            Overlay::ContainingRefs(popup) => div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(popup.panel(self, window, cx))
                .into_any_element(),
            Overlay::CommitRefs(popup) => div()
                .absolute()
                .inset_0()
                .child(backdrop)
                .child(popup.panel(self, window, cx))
                .into_any_element(),
            Overlay::Menu { kind, anchor } => {
                let (items, _) = self.menu_layout(kind, cx);
                let scale = (self.ui_scale as f32 / 100.0).max(1.0);
                div()
                    .absolute()
                    .inset_0()
                    .child(backdrop)
                    .child(
                        anchored()
                            .position(*anchor)
                            .snap_to_window_with_margin(px(MENU_MARGIN))
                            .child(
                                div()
                                    .id("popup-menu")
                                    .role(Role::Menu)
                                    .track_focus(&self.overlay_focus)
                                    .tab_group()
                                    .occlude()
                                    .w(px(menu_width_px(kind) * scale))
                                    .max_h(window.viewport_size().height - px(2. * MENU_MARGIN))
                                    .overflow_y_scroll()
                                    .p(px(MENU_PADDING))
                                    .bg(rgb(theme().popup))
                                    .border_1()
                                    .border_color(rgb(theme().border_strong))
                                    .rounded(px(8.))
                                    .shadow(popup_shadow())
                                    .children(items)
                                    .map(|menu| {
                                        // Repeated file-tree actions should not redraw the
                                        // history and preview for an opacity transition.
                                        if matches!(kind, MenuKind::SnapshotFile(_)) {
                                            return menu.into_any_element();
                                        }
                                        menu.with_animation(
                                            "menu-enter",
                                            gpui::Animation::new(Duration::from_millis(85)),
                                            |menu, delta| menu.opacity(0.82 + 0.18 * delta),
                                        )
                                        .into_any_element()
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            Overlay::Toolbar(picker) => div()
                .absolute()
                .inset_0()
                .child(backdrop.top(rems(super::toolbar::TITLEBAR_HEIGHT)))
                .child(self.toolbar_popover(picker, window, cx))
                .into_any_element(),
            Overlay::Dialog(Dialog::GitReview {
                kind,
                target,
                remote: Some(state),
                ..
            }) if state.popup_rows.is_some() && self.can_show_pull_popup(kind, target) => {
                let size = window.viewport_size();
                div()
                    .absolute()
                    .inset_0()
                    .child(backdrop)
                    .child(
                        div()
                            .absolute()
                            .top(rems(super::toolbar::TITLEBAR_HEIGHT))
                            .right((size.width - px(462.)).clamp(px(8.), window.rem_size() * 8.7))
                            .w((size.width - px(16.)).min(px(450.)))
                            .id("pull-popover")
                            .role(Role::Dialog)
                            .aria_label(tr!(REVIEW_PULL_PREVIEW))
                            .track_focus(&self.overlay_focus)
                            .tab_group()
                            .occlude()
                            .bg(rgb(theme().panel))
                            .border_1()
                            .border_color(rgb(theme().border_strong))
                            .rounded(px(10.))
                            .shadow(popup_shadow())
                            .overflow_hidden()
                            .child(self.pull_popup(kind, state, size.height, cx)),
                    )
                    .into_any_element()
            }
            Overlay::Dialog(dialog @ Dialog::Typography(_)) => centered()
                .bg(rgba(theme().backdrop_rgba))
                .child(self.dialog(dialog, window.viewport_size(), false, cx))
                .child(backdrop)
                .into_any_element(),
            Overlay::Dialog(dialog)
                if matches!(dialog, Dialog::Terminal(form) if form.is_settings())
                    || matches!(dialog, Dialog::TerminalOptions(_)) =>
            {
                // Keep the settings subtree at the same element path so its scroll
                // state survives discovery, the picker and dismissal. Only the
                // top layer handles input. Dim just the panel, and only when ready.
                let size = window.viewport_size();
                let mut settings = self.dialog(&Dialog::Settings, size, false, cx);
                let mut picker = centered().id("terminal-settings-layer").child(backdrop);
                if matches!(dialog,Dialog::Terminal(form) if form.loading()) {
                    picker = picker.track_focus(&self.overlay_focus);
                } else {
                    settings =
                        settings.child(div().absolute().inset_0().bg(rgba(theme().backdrop_rgba)));
                    picker = picker.child(self.dialog(dialog, size, true, cx));
                }
                centered()
                    .bg(rgba(theme().backdrop_rgba))
                    .child(settings)
                    .child(picker)
                    .into_any_element()
            }
            Overlay::Dialog(Dialog::Terminal(form)) if !form.show => {
                backdrop.track_focus(&self.overlay_focus).into_any_element()
            }
            Overlay::Dialog(
                dialog @ Dialog::GitReview {
                    remote: Some(state),
                    ..
                },
            ) if let Some(menu) = self.push_menu_layer(state, window.viewport_size(), cx) => {
                centered()
                    .child(backdrop.bg(rgba(theme().backdrop_rgba)))
                    .child(self.dialog(dialog, window.viewport_size(), false, cx))
                    .child(menu)
                    .into_any_element()
            }
            Overlay::Dialog(dialog) => centered()
                .child(backdrop.bg(rgba(theme().backdrop_rgba)))
                .child(self.dialog(dialog, window.viewport_size(), true, cx))
                .into_any_element(),
        };
        Some(gpui::deferred(overlay).with_priority(2).into_any_element())
    }

    fn history_scope_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme();
        let row = |id: &'static str, glyph, label: &'static str, selected| {
            let color = if selected { t.brand_text } else { t.muted };
            menu_row(32.)
                .id(id)
                .tab_index(0)
                .aria_label(label)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(rems(0.55))
                .px(rems(0.6))
                .rounded(px(5.))
                .focus_visible(|s| s.bg(rgb(t.active)))
                .map(Control::menu)
                .child(icon(glyph, color))
                .child(elide(label).flex_1().text_size(rems(0.8)))
        };
        let scope = |head: bool, id, glyph, label| {
            let reference = head.then_some("HEAD");
            let selected = self.workspace.branch_filter.as_deref() == reference;
            row(id, glyph, label, selected)
                .role(Role::MenuItemRadio)
                .aria_toggled(if selected {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .when(selected, |r| {
                    r.bg(rgb(t.brand_bg))
                        .text_color(rgb(t.brand_text))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(Icon::Check, t.brand_text))
                })
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.close_overlay(window, cx);
                    view.branches_ui.selected_key =
                        Some(if head { "head" } else { "all" }.to_owned());
                    view.dispatch(Action::SetBranchFilter(reference.map(str::to_owned)), cx);
                }))
                .into_any_element()
        };
        let first = self.workspace.first_parent;
        let toggle = row(
            "history-first-parent",
            Icon::FirstParent,
            tr!(LOG_FIRST_PARENT),
            first,
        )
        .role(Role::MenuItemCheckBox)
        .aria_toggled(if first {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .aria_description(tr!(LOG_FIRST_PARENT_HINT))
        .on_hover(cx.listener(|view, over: &bool, _, cx| {
            let hint = over.then(|| tr!(LOG_FIRST_PARENT_HINT).to_owned());
            view.hover_status_row(FIRST_PARENT_HINT, hint, cx);
        }))
        .child(toggle_switch(first))
        .on_click(cx.listener(|view, _, window, cx| {
            cx.stop_propagation();
            view.close_overlay(window, cx);
            view.toggle_first_parent(cx);
        }));
        vec![
            scope(
                true,
                "history-head",
                Icon::Branch,
                tr!(COMMON_CURRENT_BRANCH),
            ),
            scope(false, "history-all", Icon::Stack, tr!(COMMON_ALL_BRANCHES)),
            menu_rule(),
            toggle.into_any_element(),
        ]
    }

    fn directory_mode_item(
        &self,
        group: Option<GroupId>,
        parent: Option<WorktreeId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chosen = match parent {
            Some(id) => Some(
                self.workspace
                    .directory_mode_in(group, DirectoryScope::Parent(id)),
            ),
            None => self
                .sidebar_board_cache
                .group_modes
                .get(&group)
                .copied()
                .unwrap_or_else(|| {
                    Some(self.workspace.directory_mode(DirectoryScope::Group(group)))
                }),
        };
        let title = if parent.is_some() {
            tr!(SIDEBAR_MEMBER_VIEW)
        } else if chosen.is_none() {
            tr!(SIDEBAR_MIXED_VIEW)
        } else {
            tr!(SIDEBAR_GROUP_VIEW)
        };
        let t = theme();
        // The underline belongs to the text only. The whole icon + label
        // remains a stable target in both languages, independent of selection.
        let scale = self.ui_scale as f32 / 100.;
        let button = |enabled: bool| {
            let active = chosen == Some(enabled);
            let ink = if active { t.brand_text } else { t.muted };
            let (glyph, label) = if enabled {
                (Icon::FolderHierarchy, tr!(SIDEBAR_VIEW_FOLDERS))
            } else {
                (Icon::FlatList, tr!(SIDEBAR_VIEW_FLAT))
            };
            let full = match (parent, enabled) {
                (Some(_), true) => tr!(SIDEBAR_CHILDREN_BY_DIRECTORY),
                (Some(_), false) => tr!(SIDEBAR_CHILDREN_FLAT),
                (None, true) => tr!(SIDEBAR_GROUP_BY_DIRECTORY),
                (None, false) => tr!(SIDEBAR_GROUP_FLAT),
            };
            let run = Rc::new(
                move |view: &mut DesktopView,
                      _: &ClickEvent,
                      window: &mut Window,
                      cx: &mut Context<Self>| {
                    view.close_overlay(window, cx);
                    if let Some(parent) = parent {
                        view.dispatch(
                            Action::SetMemberDirectoryMode {
                                group,
                                parent,
                                enabled,
                            },
                            cx,
                        );
                    } else {
                        view.dispatch(
                            Action::SetDirectoryMode(DirectoryScope::Group(group), enabled),
                            cx,
                        );
                    }
                },
            );
            div()
                .id(("directory-mode", usize::from(enabled)))
                .role(Role::MenuItemRadio)
                .aria_label(full)
                .aria_toggled(if active {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .tooltip(tooltip(full.to_owned()))
                .tab_index(0)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .w(rems(if enabled { 4.75 } else { 3.5 }))
                .h(rems(1.625))
                .gap(rems(0.25))
                .rounded(px(5.))
                .cursor_pointer()
                .border_1()
                .border_color(gpui::transparent_black())
                .text_size(rems(0.78125))
                .line_height(rems(1.0625))
                .text_color(rgb(ink))
                .map(Control::menu)
                .child(icon_sized(glyph, ink, 15. * scale))
                .child(
                    div()
                        .relative()
                        .flex_shrink_0()
                        .child(label)
                        .when(active, |text| {
                            text.font_weight(FontWeight::SEMIBOLD).child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom(rems(-0.1875))
                                    .h(rems(0.125))
                                    .rounded(px(1.))
                                    .bg(rgb(t.brand_text)),
                            )
                        }),
                )
                .on_click(cx.listener(move |v, e, w, cx| {
                    cx.stop_propagation();
                    v.run_menu_action(e, w, cx, run.clone());
                }))
        };
        menu_row(MENU_VIEW_PICKER)
            .flex()
            .items_center()
            .gap(px(2.))
            .pl(px(8.))
            .pr(px(4.))
            .child(elide(title).flex_1().text_color(rgb(t.text)))
            .child(button(false))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(1.))
                    .h(rems(0.94))
                    .bg(rgb(t.border_strong)),
            )
            .child(button(true))
            .into_any_element()
    }

    fn menu_layout(&self, kind: &MenuKind, cx: &mut Context<Self>) -> (Vec<AnyElement>, Pixels) {
        with_menu_layout(self.ui_scale, || self.menu_items(kind, cx))
    }

    fn menu_items(&self, kind: &MenuKind, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match kind {
            MenuKind::RepoTab(id) => self.repo_tab_menu(*id, cx),
            MenuKind::RepositoryPath(id) => self.repository_path_items(*id, cx),
            MenuKind::BranchPlacement => self.placement_menu(cx),
            MenuKind::EditorTools => self.editor_tools(cx),
            MenuKind::HistoryScope => self.history_scope_items(cx),
            MenuKind::CommitDiffOptions(tools) => self.commit_diff_options(*tools, cx),
            MenuKind::WorkingDiffView => self.working_view_options(cx),
            MenuKind::DiffEncoding(target) => self.encoding_items(*target, cx),
            MenuKind::WorkingDiffActions => self.working_diff_menu_items(cx),
            MenuKind::StashActions => self.stash_operation_items(cx),
            MenuKind::ShelfActions => self.shelf_operation_items(cx),
            MenuKind::DiffText {
                patch,
                side,
                clicked_row,
            } => self.diff_text_menu_items(patch, *side, *clicked_row, cx),
            MenuKind::WorktreeItem(wt) => self.worktree_item_menu_items(wt, cx),
            MenuKind::Branches => self.branch_menu_items(cx),
            MenuKind::BranchActions {
                snapshot,
                reference,
                name,
                is_current,
                occupied,
            } => self.branch_action_items(snapshot, reference, name, *is_current, *occupied, cx),
            MenuKind::BranchTreeItem(target) => self.branch_tree_item_menu(target, cx),
            MenuKind::BranchTreeSettings => self.branch_tree_settings_menu(cx),
            MenuKind::TagRemotes => self.tag_remote_menu(cx),
            MenuKind::ProjectEntry(target) => self.project_entry_menu_items(target, cx),
            MenuKind::EditorGutter { path, line_idx } => {
                self.editor_gutter_menu_items(path, *line_idx, cx)
            }
            MenuKind::EditorBlameCommit {
                target,
                oid,
                path,
                line_idx,
            } => self.editor_blame_commit_menu_items(target, oid, path, *line_idx, cx),
            MenuKind::WorkingChange(target) => self.working_change_menu_items(target, cx),
            MenuKind::CommitViewOptions => self.commit_view_options_menu(cx),
            MenuKind::CommitHistory => self.commit_history_menu(cx),
            MenuKind::CommitOptions => self.commit_options_menu(cx),
            MenuKind::HistoryHash(target) => target.menu(cx),
            MenuKind::AuthorAvatar(author) => self.avatar_menu(author, cx),
            MenuKind::Commit(oid) => self.commit_menu_items(oid, cx),
            MenuKind::Commits(oids) => self.multi_commit_menu_items(oids, cx),
            MenuKind::CommitChangedFile(target) => self.commit_changed_file_menu_items(target, cx),
            MenuKind::SnapshotFile(file) => self.snapshot_file_menu(file, cx),
            MenuKind::CommitChangedDir(target) => self.commit_changed_dir_menu_items(target, cx),
            MenuKind::Add => vec![
                add_worktree(None, cx),
                menu_item(
                    "clone-repo",
                    tr!(DIALOG_CLONE_REPOSITORY_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_clone_dialog(None, window, cx);
                    },
                ),
                menu_item(
                    "init-repo",
                    tr!(DIALOG_INITIALIZE_NEW_REPOSITORY_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_init_dialog(None, window, cx);
                    },
                ),
                menu_rule(),
                menu_item(
                    "create-group",
                    tr!(GROUP_NEW_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_group_name(None, window, cx);
                    },
                ),
            ],
            &MenuKind::Group(group) => {
                let has_members = self
                    .workspace
                    .groups
                    .iter()
                    .any(|row| row.id == group && !row.members.is_empty());
                let mut items = vec![
                    self.directory_mode_item(group, None, cx),
                    menu_rule(),
                    add_worktree(group, cx),
                ];
                if let Some(id) =
                    group.filter(|id| self.workspace.group_containers.contains_key(id))
                {
                    let scanning = self.workspace.scanning_folder(id);
                    items.push(menu_item(
                        "sync-container",
                        if scanning {
                            tr!(FOLDER_STOP_SCAN)
                        } else {
                            tr!(SIDEBAR_SYNC_CONTAINER)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(
                                if scanning {
                                    Action::CancelContainerScan(id)
                                } else {
                                    Action::SyncContainer(id)
                                },
                                cx,
                            );
                        },
                    ));
                }
                if has_members {
                    items.push(menu_item(
                        "search-group",
                        tr!(CROSS_FROM_GROUP),
                        None,
                        cx,
                        move |v, _, w, cx| {
                            v.close_overlay(w, cx);
                            v.cross_from_group(group, w, cx);
                        },
                    ));
                    if self.workspace.repo_batch().is_none() {
                        items.push(menu_item(
                            "batch-select-group",
                            tr!(BATCH_GROUP),
                            None,
                            cx,
                            move |v, _, w, cx| {
                                v.close_overlay(w, cx);
                                v.pick_group_repos(group, cx);
                            },
                        ));
                    }
                    self.append_group_status_menu(group, &mut items, cx);
                }
                if let Some(id) = group {
                    items.push(menu_rule());
                    items.push(menu_item(
                        "rename-group",
                        tr!(DIALOG_RENAME_GROUP_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| view.open_group_name(Some(id), window, cx),
                    ));
                    if !self.sidebar_group_order.is_empty() {
                        items.push(menu_item(
                            "reset-sidebar-group-order",
                            tr!(DIALOG_RESET_SIDEBAR_GROUP_ORDER),
                            None,
                            cx,
                            |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.sidebar_group_order.clear();
                                view.sidebar_order_changed(cx);
                            },
                        ));
                    }
                    items.push(menu_rule());
                    if has_members {
                        items.push(menu_item(
                            "clear-group",
                            tr!(DIALOG_CLEAR_GROUP_REPOSITORIES_ACTION),
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.open_confirmation(Dialog::ClearGroup(Some(id)), window, cx);
                            },
                        ));
                    }
                    items.push(menu_item(
                        "delete-group",
                        tr!(DIALOG_DELETE_GROUP_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_confirmation(
                                Dialog::DeleteGroup {
                                    id,
                                    remove_repos: true,
                                },
                                window,
                                cx,
                            );
                        },
                    ));
                } else if has_members {
                    items.extend([
                        menu_rule(),
                        menu_item(
                            "clear-ungrouped",
                            tr!(DIALOG_CLEAR_UNGROUPED_ACTION),
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.open_confirmation(Dialog::ClearGroup(None), window, cx);
                            },
                        ),
                    ]);
                }
                items
            }
            &MenuKind::Repository {
                id,
                group,
                nested_parent,
            } => {
                let Some(repo) = self.workspace.repo(id) else {
                    return vec![];
                };
                let path = repo.target.root.to_string_lossy().into_owned();
                let has_nested = self
                    .workspace
                    .nested
                    .get(&id)
                    .is_some_and(|n| !n.children.is_empty());
                let mut items = vec![menu_item(
                    "refresh-repo",
                    tr!(DIALOG_FETCH_REPOSITORY),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        view.dispatch(Action::FetchRepo(id), cx);
                    },
                )];
                if let Some(request) = self.workspace.sidebar_pull(id) {
                    items.push(menu_item(
                        "pull-repo",
                        tr!(COMMON_PULL_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.request_sidebar_pull(request.clone(), group, window, cx);
                        },
                    ));
                }
                if has_nested && self.workspace.can_extend_batch_fetch() {
                    items.push(menu_item(
                        "refresh-with-nested",
                        tr!(DIALOG_FETCH_REPO_ALL_NESTED),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(Action::RefreshWithNested(id), cx);
                        },
                    ));
                }
                items.push(menu_rule());
                if has_nested
                    && self
                        .workspace
                        .directory_view(DirectoryScope::Parent(id))
                        .is_some_and(|v| v.has_folders())
                {
                    items.push(self.directory_mode_item(group, Some(id), cx));
                }
                if has_nested && self.workspace.repo_batch().is_none() {
                    items.push(menu_item(
                        "batch-select-children",
                        tr!(BATCH_CHILDREN),
                        None,
                        cx,
                        move |v, _, w, cx| {
                            v.close_overlay(w, cx);
                            v.pick_child_repos(id, cx);
                        },
                    ));
                }
                items.extend([
                    menu_item(
                        "scan-nested",
                        tr!(DIALOG_SCAN_NESTED_REPOSITORIES_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_nested_scan(id, nested_parent, window, cx);
                        },
                    ),
                    menu_rule(),
                ]);
                items.extend([menu_item(
                    "pin-repo-top",
                    tr!(DIALOG_MOVE_TOP_PIN),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Some(parent_id) = nested_parent {
                            view.reorder_nested_repo(parent_id, id, None, cx);
                        } else {
                            view.reorder_group_repo(group, id, None, cx);
                        }
                    },
                )]);
                if self.has_custom_repo_order(group, nested_parent) {
                    items.push(menu_item(
                        "reset-repo-order",
                        if nested_parent.is_some() {
                            tr!(DIALOG_RESET_NESTED_SORT_ORDER)
                        } else {
                            tr!(DIALOG_RESET_GROUP_SORT_ORDER)
                        },
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if let Some(parent_id) = nested_parent {
                                view.reset_nested_repo_order(parent_id, cx);
                            } else {
                                view.reset_group_repo_order(group, cx);
                            }
                        },
                    ));
                }
                items.extend([menu_item(
                    "repository-note",
                    if self.workspace.repository_note(id).is_some() {
                        tr!(REPOSITORY_NOTE_EDIT_ACTION)
                    } else {
                        tr!(REPOSITORY_NOTE_ADD_ACTION)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| view.open_repository_note(id, window, cx),
                )]);
                items.push(super::terminal::menu_item(
                    super::terminal::Target::Registered(repo.target.clone()),
                    cx,
                ));
                items.extend([
                    menu_item(
                        "copy-path",
                        tr!(COMMON_COPY_REPOSITORY_PATH),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.copy_with_feedback(
                                path.clone(),
                                tr!(COMMON_COPIED_REPOSITORY_PATH).into(),
                                cx,
                            );
                            view.close_overlay(window, cx);
                        },
                    ),
                    menu_item(
                        "repair-path",
                        tr!(DIALOG_RELOCATE_REPOSITORY_PATH_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.select_path(PathOperation::Repair(id), window, cx);
                        },
                    ),
                    menu_rule(),
                    {
                        let repo_name = repo.name.clone();
                        let repo_root = repo.target.root.clone();
                        let has_custom = self.lookup_repo_git_override(&repo_root).is_some();
                        menu_item(
                            "configure-repo-git-path",
                            if has_custom {
                                tr!(DIALOG_CONFIGURE_GIT_VERSION_CUSTOM_ACTION)
                            } else {
                                tr!(DIALOG_CONFIGURE_GIT_VERSION_ACTION)
                            },
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.open_git_path_dialog(
                                    Some((Some(id), repo_name.clone(), repo_root.clone())),
                                    false,
                                    window,
                                    cx,
                                );
                            },
                        )
                    },
                    {
                        let repo_name = repo.name.clone();
                        let repo_root = repo.target.root.clone();
                        let proxy_label = match self.lookup_repo_proxy_override(&repo_root) {
                            Some((_, githalo::proxy::RepoProxyRule::Direct)) => {
                                tr!(DIALOG_CONFIGURE_REPOSITORY_PROXY_DIRECT_ACTION)
                            }
                            Some((_, githalo::proxy::RepoProxyRule::Custom(_))) => {
                                tr!(DIALOG_CONFIGURE_REPOSITORY_PROXY_CUSTOM_ACTION)
                            }
                            None => tr!(COMMON_CONFIGURE_REPOSITORY_PROXY_ACTION),
                        };
                        menu_item(
                            "configure-repo-proxy",
                            proxy_label,
                            None,
                            cx,
                            move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.open_proxy_dialog(
                                    Some((Some(id), repo_name.clone(), repo_root.clone())),
                                    false,
                                    window,
                                    cx,
                                );
                            },
                        )
                    },
                ]);
                let has_groups = self.workspace.groups.iter().any(|group| group.id.is_some());
                if nested_parent.is_some() || has_groups {
                    items.push(menu_rule());
                }
                if let Some(parent_id) = nested_parent {
                    items.push(menu_item(
                        "detach-nested",
                        tr!(DIALOG_DETACH_PARENT_REPO),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(
                                Action::DetachNested {
                                    parent: parent_id,
                                    child: id,
                                },
                                cx,
                            );
                        },
                    ));
                }
                if has_groups {
                    items.extend([menu_item(
                        "membership",
                        tr!(DIALOG_MANAGE_GROUPS_ACTION),
                        None,
                        cx,
                        move |view, _, _, cx| {
                            view.replace_menu(
                                MenuKind::Membership {
                                    id,
                                    move_from: None,
                                },
                                cx,
                            );
                        },
                    )]);
                }
                if let Some(from) = group {
                    if self
                        .workspace
                        .groups
                        .iter()
                        .any(|group| group.id.is_some() && group.id != Some(from))
                    {
                        items.push(menu_item(
                            "move-repo",
                            tr!(DIALOG_MOVE_ANOTHER_GROUP_ACTION),
                            None,
                            cx,
                            move |view, _, _, cx| {
                                view.replace_menu(
                                    MenuKind::Membership {
                                        id,
                                        move_from: Some(from),
                                    },
                                    cx,
                                );
                            },
                        ));
                    }
                    items.push(menu_item(
                        "remove-member",
                        tr!(DIALOG_REMOVE_GROUP),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.dispatch(Action::RemoveMember { id, group: from }, cx);
                        },
                    ));
                }
                items.extend([
                    menu_rule(),
                    menu_item(
                        "remove-repo",
                        tr!(DIALOG_REMOVE_REPOSITORY_ACTION),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.open_confirmation(
                                Dialog::RemoveRepository {
                                    id,
                                    remove_nested: true,
                                },
                                window,
                                cx,
                            );
                        },
                    ),
                ]);
                items
            }
            &MenuKind::Membership { id, move_from } => {
                self.workspace
                    .groups
                    .iter()
                    .filter_map(|row| {
                        let group = row.id?;
                        if Some(group) == move_from {
                            return None;
                        }
                        let is_member = row.members.contains(&id);
                        let label = if is_member {
                            format!("✓   {}", row.name)
                        } else {
                            row.name.clone()
                        };
                        Some(menu_item(
                            ("membership-group", group.get() as usize),
                            label,
                            None,
                            cx,
                            move |view, _, window, cx| {
                                let action =
                                    if let Some(from) = move_from {
                                        view.close_overlay(window, cx);
                                        Action::MoveMember {
                                            id,
                                            from,
                                            to: group,
                                        }
                                    } else if view.workspace.groups.iter().any(|row| {
                                        row.id == Some(group) && row.members.contains(&id)
                                    }) {
                                        Action::RemoveMember { id, group }
                                    } else {
                                        Action::AddMember { id, group }
                                    };
                                view.dispatch(action, cx);
                            },
                        ))
                    })
                    .collect()
            }
        }
    }

    fn dialog(
        &self,
        dialog: &Dialog,
        viewport_size: gpui::Size<Pixels>,
        active: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let viewport_height = viewport_size.height;
        let viewport_width = viewport_size.width;
        let mut container = div()
            .id("dialog")
            .when(active, |d| {
                d.role(Role::Dialog)
                    .track_focus(&self.overlay_focus)
                    .tab_group()
            })
            .occlude()
            .w(px(364.))
            .max_h((viewport_height - px(32.)).max(px(180.)))
            .bg(rgb(theme().panel))
            .border_1()
            .border_color(rgb(theme().border_strong))
            .rounded(px(12.))
            .shadow(popup_shadow())
            .flex()
            .flex_col()
            .gap(px(13.))
            .p(px(16.));
        let cancel = text_button("dialog-cancel", tr!(COMMON_CANCEL), false)
            .on_click(cx.listener(|view, _, window, cx| view.close_overlay(window, cx)));
        let buttons = div()
            .flex()
            .justify_end()
            .items_center()
            .gap(px(8.))
            .child(cancel);
        match dialog {
            Dialog::GroupName {
                group,
                input,
                error,
            } => {
                let title = if group.is_some() {
                    tr!(GROUP_RENAME)
                } else {
                    tr!(GROUP_NEW)
                };
                container =
                    container
                        .key_context("GroupNameDialog")
                        .aria_label(title)
                        .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                            view.confirm_group_name(window, cx)
                        }))
                        .child(dialog_heading(title))
                        .child(input.clone())
                        .children(error.map(|message| {
                            div().text_color(rgb(theme().error)).child(message.get())
                        }))
                        .child(
                            buttons.child(
                                text_button(
                                    "dialog-save",
                                    if group.is_some() {
                                        tr!(COMMON_SAVE)
                                    } else {
                                        tr!(DIALOG_CREATE)
                                    },
                                    true,
                                )
                                .on_click(cx.listener(
                                    |view, _, window, cx| view.confirm_group_name(window, cx),
                                )),
                            ),
                        );
            }
            Dialog::DeleteGroup { id, remove_repos } => {
                let id = *id;
                let remove_repos = *remove_repos;
                let group_row = self.workspace.groups.iter().find(|g| g.id == Some(id));
                let name = group_row.map_or(tr!(DIALOG_GROUP), |row| row.name.as_str());
                let member_count = group_row.map_or(0, |row| row.members.len());
                let (impact, _) = self.workspace.removal_impact_for_group(Some(id));

                if member_count == 0 || impact.top_level == 0 {
                    let message = if member_count == 0 {
                        tr!(DIALOG_GROUP_CURRENTLY_EMPTY_ONLY_GROUP_ITSELF_WILL).to_owned()
                    } else {
                        tr_format!(
                            DialogAllRepositoriesGroupAlsoBelongOtherGroups,
                            member_count
                        )
                    };
                    container = container
                        .aria_label(tr!(DIALOG_DELETE_GROUP))
                        .child(dialog_heading(tr_format!(DialogDelete, name)))
                        .child(div().text_color(rgb(theme().muted)).child(message))
                        .child(
                            buttons.child(
                                danger_button(
                                    "dialog-delete-group",
                                    tr!(DIALOG_DELETE_GROUP),
                                    true,
                                )
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.close_overlay(window, cx);
                                        view.dispatch(Action::DeleteGroup(id), cx);
                                    },
                                )),
                            ),
                        );
                } else {
                    let remove_desc = {
                        let mut text = if impact.nested > 0 {
                            tr_format!(
                                DialogRemoveExclusiveRepositoriesNestedRepositoriesList,
                                top_level = impact.top_level,
                                nested = impact.nested
                            )
                        } else {
                            tr_format!(
                                DialogRemoveExclusiveRepositoriesList,
                                top_level = impact.top_level
                            )
                        };
                        if impact.kept_in_other_groups > 0 {
                            text.push_str(&tr_format!(
                                DialogSharedRepositoriesStayTheirOtherGroups,
                                kept_in_other_groups = impact.kept_in_other_groups
                            ));
                        }
                        text.push_str(tr!(DIALOG_FILES_DISK_ARE_UNTOUCHED));
                        text
                    };
                    let keep_desc = tr_format!(
                        DialogUngroupExclusiveRepositories,
                        top_level = impact.top_level
                    );

                    let option_card = |elem_id: &'static str,
                                       selected: bool,
                                       title: &'static str,
                                       desc: String,
                                       value: bool| {
                        div()
                            .id(elem_id)
                            .role(Role::Button)
                            .aria_selected(selected)
                            .tab_index(0)
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .px(px(10.))
                            .py(px(9.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(if selected {
                                theme().brand_border
                            } else {
                                theme().border
                            }))
                            .bg(rgb(if selected {
                                theme().brand_bg
                            } else {
                                theme().card
                            }))
                            .hover(|s| {
                                s.border_color(rgb(if selected {
                                    theme().brand
                                } else {
                                    theme().muted
                                }))
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .child(
                                        div()
                                            .size(px(11.))
                                            .flex_shrink_0()
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(rgb(if selected {
                                                theme().brand
                                            } else {
                                                theme().subtle
                                            }))
                                            .bg(rgb(if selected {
                                                theme().brand
                                            } else {
                                                theme().panel
                                            })),
                                    )
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(12.5))
                                            .text_color(rgb(theme().text))
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .pl(px(18.))
                                    .text_size(px(11.5))
                                    .line_height(px(16.))
                                    .text_color(rgb(theme().muted))
                                    .child(desc),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::DeleteGroup {
                                    remove_repos,
                                    ..
                                })) = &mut view.overlay
                                {
                                    *remove_repos = value;
                                    cx.notify();
                                }
                            }))
                    };

                    let confirm_label = if remove_repos {
                        tr!(DIALOG_DELETE_GROUP_REMOVE)
                    } else {
                        tr!(DIALOG_DELETE_GROUP_ONLY)
                    };
                    container = container
                        .w(px(436.))
                        .aria_label(tr!(DIALOG_DELETE_GROUP))
                        .child(dialog_heading(tr_format!(DialogDelete, name)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(option_card(
                                    "delete-group-remove-repos",
                                    remove_repos,
                                    tr!(DIALOG_DELETE_GROUP_REMOVE_REPOSITORIES),
                                    remove_desc,
                                    true,
                                ))
                                .child(option_card(
                                    "delete-group-keep-repos",
                                    !remove_repos,
                                    tr!(DIALOG_DELETE_GROUP_ONLY_MOVE_UNGROUPED),
                                    keep_desc,
                                    false,
                                )),
                        )
                        .child(buttons.child(
                            danger_button("dialog-delete-group", confirm_label, true).on_click(
                                cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    if remove_repos {
                                        view.dispatch(Action::DeleteGroupWithRepos(id), cx);
                                    } else {
                                        view.dispatch(Action::DeleteGroup(id), cx);
                                    }
                                }),
                            ),
                        ));
                }
            }
            Dialog::ClearGroup(group) => {
                let group = *group;
                let (impact, _) = self.workspace.removal_impact_for_group(group);
                let (heading, summary, confirm_label) = if let Some(id) = group {
                    let name = self
                        .workspace
                        .groups
                        .iter()
                        .find(|row| row.id == Some(id))
                        .map_or(tr!(DIALOG_GROUP), |row| row.name.as_str());
                    let heading = tr_format!(DialogClearGroup, name);
                    let summary = {
                        let mut text = if impact.top_level == 0 {
                            tr_format!(
                                DialogUnlinkAllSharedRepositoriesGroupTheyRemain,
                                kept_in_other_groups = impact.kept_in_other_groups
                            )
                        } else if impact.nested > 0 {
                            tr_format!(
                                DialogRemoveExclusiveRepositoriesNestedRepositoriesListKeeping,
                                top_level = impact.top_level,
                                nested = impact.nested
                            )
                        } else {
                            tr_format!(
                                DialogRemoveExclusiveRepositoriesListKeepingGroupEmpty,
                                top_level = impact.top_level
                            )
                        };
                        if impact.top_level > 0 && impact.kept_in_other_groups > 0 {
                            text.push_str(&tr_format!(
                                DialogSharedRepositoriesStayTheirOtherGroupsKeptInOtherGroups,
                                kept_in_other_groups = impact.kept_in_other_groups
                            ));
                        }
                        text
                    };
                    (heading, summary, tr!(DIALOG_CLEAR_GROUP_DIALOG))
                } else {
                    let heading = tr!(DIALOG_CLEAR_UNGROUPED).to_owned();
                    let summary = if impact.nested > 0 {
                        tr_format!(
                            DialogRemoveUngroupedRepositoriesNestedRepositoriesList,
                            top_level = impact.top_level,
                            nested = impact.nested
                        )
                    } else {
                        tr_format!(
                            DialogRemoveUngroupedRepositoriesList,
                            top_level = impact.top_level
                        )
                    };
                    (heading, summary, tr!(DIALOG_CLEAR_UNGROUPED_DIALOG))
                };
                container = container
                    .w(px(410.))
                    .aria_label(heading.clone())
                    .child(dialog_heading(heading))
                    .child(div().text_color(rgb(theme().text)).child(summary))
                    .child(
                        div()
                            .text_color(rgb(theme().muted))
                            .child(tr!(DIALOG_FILES_DISK_ARE_UNTOUCHED_YOU_CAN_ADD)),
                    )
                    .child(buttons.child(
                        danger_button("dialog-clear-group", confirm_label, true).on_click(
                            cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch(Action::ClearGroup(group), cx);
                            }),
                        ),
                    ));
            }
            Dialog::RemoveRepository { id, remove_nested } => {
                let id = *id;
                let remove_nested = *remove_nested;
                let path = self
                    .workspace
                    .repo(id)
                    .map(|repo| repo.target.root.to_string_lossy().into_owned());
                let (nested_impact, _) = self.workspace.removal_impact_for_repo(id, true);
                let exclusive_nested = nested_impact.nested;
                if exclusive_nested > 0 {
                    container = container.w(px(416.));
                }
                container = container
                    .aria_label(tr!(DIALOG_REMOVE_REPOSITORY))
                    .child(dialog_heading(tr!(DIALOG_REMOVE_REPOSITORY)))
                    .children(path.map(|path| div().text_color(rgb(theme().muted)).child(path)))
                    .when(exclusive_nested > 0, |dlg| {
                        let title = tr_format!(
                            DialogAlsoRemoveExclusiveNestedRepositories,
                            exclusive_nested
                        );
                        let hint = if remove_nested {
                            tr_format!(
                                DialogParentItsExclusiveNestedRepositoriesWillBe,
                                exclusive_nested
                            )
                        } else {
                            tr_format!(
                                DialogOnlyParentWillBeRemovedNestedRepositories,
                                exclusive_nested
                            )
                        };
                        dlg.child(
                            div()
                                .id("remove-repo-include-nested")
                                .role(Role::Button)
                                .aria_selected(remove_nested)
                                .tab_index(0)
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .px(px(10.))
                                .py(px(8.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(if remove_nested {
                                    theme().brand_border
                                } else {
                                    theme().border
                                }))
                                .bg(rgb(if remove_nested {
                                    theme().brand_bg
                                } else {
                                    theme().card
                                }))
                                .hover(|s| {
                                    s.border_color(rgb(if remove_nested {
                                        theme().brand
                                    } else {
                                        theme().muted
                                    }))
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(
                                            div()
                                                .size(px(13.))
                                                .flex_shrink_0()
                                                .rounded(px(3.))
                                                .border_1()
                                                .border_color(rgb(if remove_nested {
                                                    theme().brand
                                                } else {
                                                    theme().border_strong
                                                }))
                                                .bg(rgb(if remove_nested {
                                                    theme().brand
                                                } else {
                                                    theme().panel
                                                }))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(10.))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(rgb(theme().primary_text))
                                                .when(remove_nested, |box_el| box_el.child("✓")),
                                        )
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_size(px(12.))
                                                .text_color(rgb(theme().text))
                                                .child(title),
                                        ),
                                )
                                .child(
                                    div()
                                        .pl(px(20.))
                                        .text_size(px(11.))
                                        .line_height(px(15.))
                                        .text_color(rgb(theme().muted))
                                        .child(hint),
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    if let Some(Overlay::Dialog(Dialog::RemoveRepository {
                                        remove_nested,
                                        ..
                                    })) = &mut view.overlay
                                    {
                                        *remove_nested = !*remove_nested;
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        div()
                            .text_color(rgb(theme().muted))
                            .child(tr!(DIALOG_FILES_DISK_ARE_UNTOUCHED_YOU_CAN_ADD_DIALOG)),
                    )
                    .child(
                        buttons.child(
                            text_button("dialog-remove-repo", tr!(COMMON_REMOVE), false)
                                .text_color(rgb(theme().error))
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    if exclusive_nested > 0 {
                                        view.dispatch(
                                            Action::RemoveRepoWithNested { id, remove_nested },
                                            cx,
                                        );
                                    } else {
                                        view.dispatch(Action::RemoveRepo(id), cx);
                                    }
                                })),
                        ),
                    );
            }
            Dialog::BatchBranch(input) => {
                container = container
                    .aria_label(tr!(BATCH_CREATE))
                    .w(px(488.))
                    .child(self.batch_branch_form(input, cx));
            }
            Dialog::BatchReview => {
                container = container
                    .aria_label(tr!(BATCH_REVIEW))
                    .w((viewport_width - px(48.)).min(px(704.)))
                    .child(self.batch_dialog(viewport_height, cx));
            }
            Dialog::NewBranch(form) => {
                container = container
                    .aria_label(tr!(COMMON_NEW_BRANCH))
                    .w(px(460.))
                    .child(self.new_branch_dialog(form, cx));
            }
            Dialog::SetUpstream(form) => {
                container = container
                    .aria_label(tr!(COMMON_SET_UPSTREAM_BRANCH))
                    .w(px(480.))
                    .child(self.set_upstream_dialog(form, viewport_height, cx));
            }
            Dialog::AddressPush { target, serial } => {
                container = container
                    .aria_label(tr!(PUSH_URL_REPORT))
                    .w((viewport_width - px(44.)).min(px(605.)))
                    .child(self.address_report_dialog(target, *serial, viewport_height, cx));
            }
            Dialog::GitReview {
                kind,
                target,
                picker: Some(picker),
                ..
            } => {
                container = container
                    .aria_label(tr!(DIALOG_CONFIRM_GIT_OPERATION))
                    .w((viewport_width - px(40.)).min(px(620.)))
                    .child(self.branch_sync_dialog(kind, target, picker, viewport_height, cx));
            }
            Dialog::GitReview {
                kind,
                target,
                picker: None,
                remote,
            } => {
                let width = (viewport_width - px(48.)).min(px(
                    if matches!(kind, ReviewDialog::Commit { .. }) {
                        960.
                    } else {
                        640.
                    },
                ));
                container = container
                    .aria_label(tr!(DIALOG_CONFIRM_GIT_OPERATION))
                    .w(width)
                    .child(self.git_review_dialog(
                        kind,
                        target,
                        remote.as_deref(),
                        gpui::size(width - px(34.), viewport_height),
                        cx,
                    ));
            }
            Dialog::SaveStash(form) => {
                container = container
                    .aria_label(tr!(COMMON_SAVE_STASH))
                    .w(px(500.))
                    .max_h(viewport_height - px(24.))
                    .overflow_y_scroll()
                    .child(self.save_stash_dialog(form, cx));
            }
            Dialog::ReviewStash(review) => {
                container = container
                    .aria_label(review.title())
                    .w(px(550.))
                    .max_h(viewport_height - px(24.))
                    .overflow_y_scroll()
                    .child(self.stash_review_dialog(review, cx));
            }
            Dialog::CherryPick(form) => {
                container = container
                    .aria_label(tr!(CHERRY_PICK_CONFIRM))
                    .w(px(580.))
                    .child(self.cherry_pick_dialog(form, viewport_height, cx));
            }
            Dialog::BatchCherryPick(form) => {
                container = container
                    .aria_label(tr!(DIALOG_BATCH_CHERRY_PICK))
                    .w(px(580.))
                    .child(self.batch_cherry_pick_dialog(form, viewport_height, cx));
            }
            Dialog::BatchRevert(form) => {
                container = container
                    .aria_label(tr!(DIALOG_BATCH_REVERT))
                    .w(px(580.))
                    .child(self.batch_revert_dialog(form, viewport_height, cx));
            }
            Dialog::AbortCherryPick(dialog) => {
                container = container
                    .aria_label(tr!(COMMON_ABORT_CHERRY_PICK))
                    .w(px(460.))
                    .child(self.abort_cherry_pick_dialog(dialog, cx));
            }
            Dialog::UndoCommit(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_UNDO_LAST_COMMIT))
                    .w(px(460.))
                    .child(self.undo_commit_dialog(dialog, cx));
            }
            Dialog::Reset(form) => {
                container = container
                    .aria_label(tr!(DIALOG_RESET_BRANCH))
                    .w(px(540.))
                    .child(self.reset_dialog(form, viewport_height, cx));
            }
            Dialog::Revert(form) => {
                container = container
                    .aria_label(tr!(REVERT_CONFIRM))
                    .w(px(540.))
                    .child(self.revert_dialog(form, viewport_height, cx));
            }
            Dialog::Merge(form) => {
                container = container
                    .aria_label(tr!(DIALOG_CONFIRM_MERGE))
                    .w((viewport_width - px(32.)).min(px(554.)))
                    .child(self.merge_dialog(form, viewport_height, cx));
            }
            Dialog::ConfirmMergeCommit {
                status,
                snapshot,
                message,
            } => {
                container = container
                    .aria_label(tr!(MERGE_REVIEW_CONFIRM_TITLE))
                    .w((viewport_width - px(32.)).min(px(446.)))
                    .child(self.confirm_staged_merge_dialog(status, snapshot, message, cx));
            }
            Dialog::AbortMerge(status) => {
                container = container
                    .aria_label(tr!(COMMON_ABORT_MERGE))
                    .w(px(460.))
                    .child(self.abort_merge_dialog(status, cx));
            }
            Dialog::AbortRevert(status) => {
                container = container
                    .aria_label(tr!(COMMON_ABORT_REVERT))
                    .w(px(460.))
                    .child(self.abort_revert_dialog(status, cx));
            }
            Dialog::CreateTag(form) => {
                container = container
                    .aria_label(tr!(COMMON_CREATE_TAG))
                    .w(px(440.))
                    .child(self.create_tag_dialog(form, cx));
            }
            Dialog::DeleteTag(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_DELETE_LOCAL_TAG))
                    .w(px(440.))
                    .child(self.delete_tag_dialog(dialog, cx));
            }
            Dialog::CreateBranchAt(form) => {
                container = container
                    .aria_label(tr!(COMMON_CREATE_BRANCH_COMMIT))
                    .w(px(460.))
                    .child(self.create_branch_at_dialog(form, cx));
            }
            Dialog::RenameBranch(form) => {
                container = container
                    .aria_label(tr!(DIALOG_RENAME_BRANCH))
                    .w(px(440.))
                    .child(self.rename_branch_dialog(form, cx));
            }
            Dialog::DeleteBranch(form) => {
                container = container
                    .aria_label(tr!(COMMON_DELETE_BRANCH))
                    .w(px(440.))
                    .child(self.delete_branch_dialog(form, cx));
            }
            Dialog::CheckoutRemote(form) => {
                container = container
                    .aria_label(tr!(DIALOG_CHECKOUT_REMOTE_BRANCH))
                    .w(px(460.))
                    .child(self.checkout_remote_dialog(form, cx));
            }
            Dialog::DeleteRemoteBranch(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_DELETE_REMOTE_BRANCH))
                    .w(px(460.))
                    .child(self.delete_remote_branch_dialog(dialog, cx));
            }
            Dialog::CheckoutAndRebase(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_CHECKOUT_REBASE))
                    .w(px(480.))
                    .child(self.checkout_and_rebase_dialog(dialog, cx));
            }
            Dialog::ProjectEntryName(form) => {
                container = container
                    .aria_label(tr!(DIALOG_FILE_OR_FOLDER_NAME))
                    .w(px(460.))
                    .child(self.project_entry_form_dialog(form, cx));
            }
            Dialog::DeleteProjectEntry(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_DELETE_FILE_OR_FOLDER))
                    .w(px(460.))
                    .child(self.delete_project_entry_dialog(dialog, cx));
            }
            Dialog::GutterHunkPreview(dialog) => {
                let width = (viewport_width - px(48.)).min(px(960.));
                container = container
                    .aria_label(tr!(COMMON_LINE_CHANGE_DIFF))
                    .w(width)
                    .child(self.gutter_hunk_preview_dialog(
                        dialog,
                        gpui::size(width - px(36.), viewport_height),
                        cx,
                    ));
            }
            Dialog::ResolveConflict(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_3_WAY_CONFLICT_RESOLUTION))
                    .w((viewport_width - px(48.)).min(px(880.)))
                    .child(self.resolve_conflict_dialog(dialog, viewport_height, cx));
            }
            Dialog::RollbackFile(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_ROLLBACK_LOCAL_CHANGES))
                    .w(px(480.))
                    .child(self.rollback_dialog(dialog, cx));
            }
            Dialog::AmendCommit(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_CONFIRM_AMEND_COMMIT))
                    .w(px(500.))
                    .child(self.amend_dialog(dialog, cx));
            }
            Dialog::Rebase(form) => {
                container = container
                    .aria_label(tr!(DIALOG_CONFIRM_REBASE))
                    .w(px(540.))
                    .child(self.rebase_dialog(form, viewport_height, cx));
            }
            Dialog::InteractiveRebase(form) => {
                container = container
                    .aria_label(tr!(COMMON_INTERACTIVE_REBASE))
                    .w((viewport_width - px(48.)).min(px(780.)))
                    .child(self.interactive_rebase_dialog(form, viewport_height, cx));
            }
            Dialog::AbortRebase(status) => {
                container = container
                    .aria_label(tr!(COMMON_ABORT_REBASE))
                    .w(px(460.))
                    .child(self.abort_rebase_dialog(status, cx));
            }
            Dialog::Shelve(form) => {
                container = container
                    .aria_label(tr!(COMMON_SHELVE_CHANGES))
                    .w(px(480.))
                    .child(self.shelve_dialog(form, cx));
            }
            Dialog::Unshelve(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_UNSHELVE_CHANGES))
                    .w(px(480.))
                    .child(self.unshelve_dialog(dialog, cx));
            }
            Dialog::DeleteShelf(dialog) => {
                container = container
                    .aria_label(tr!(COMMON_DELETE_SHELF_ENTRY))
                    .w(px(440.))
                    .child(self.delete_shelf_dialog(dialog, cx));
            }
            Dialog::RepositoryNote(form) => {
                container = container
                    .aria_label(tr!(REPOSITORY_NOTE_TITLE))
                    .w(px(440.))
                    .overflow_y_scroll()
                    .child(self.repository_note_dialog(form, cx));
            }
            Dialog::CloneRepo(form) => {
                container = container
                    .aria_label(tr!(DIALOG_CLONE_REPOSITORY))
                    .w(px(500.))
                    .child(self.clone_repo_dialog(form, viewport_height, cx));
            }
            Dialog::InitRepo(form) => {
                container = container
                    .aria_label(tr!(DIALOG_INITIALIZE_REPOSITORY))
                    .w(px(480.))
                    .child(self.init_repo_dialog(form, cx));
            }
            Dialog::Remotes(form) => {
                container = container
                    .aria_label(tr!(DIALOG_MANAGE_REMOTES))
                    .w((viewport_width - px(40.)).min(px(560.)))
                    .child(self.remotes_dialog(form, viewport_height, cx));
            }
            Dialog::GitPathConfig(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_CONFIGURE_GIT_VERSION))
                    .w(px(520.))
                    .child(self.git_path_config_dialog(dialog, cx));
            }
            Dialog::ProxyConfig(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_CONFIGURE_NETWORK_PROXY))
                    .w(px(540.))
                    .child(self.proxy_config_dialog(dialog, cx));
            }
            Dialog::CreateWorktree(form) => {
                container = container
                    .aria_label(tr!(DIALOG_CREATE_LINKED_WORKTREE))
                    .w(px(520.))
                    .child(self.create_worktree_dialog(form, cx));
            }
            Dialog::RemoveWorktree(form) => {
                container = container
                    .aria_label(tr!(DIALOG_REMOVE_LINKED_WORKTREE))
                    .w(px(460.))
                    .child(self.remove_worktree_dialog(form, cx));
            }
            Dialog::SyncWorktree(form) => {
                container = container
                    .aria_label(tr!(COMMON_SYNC_MAIN_WORKTREE))
                    .w(px(520.))
                    .child(self.sync_worktree_dialog(form, viewport_height, cx));
            }
            Dialog::FileInspect(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_FILE_HISTORY_BLAME))
                    .w((viewport_width - px(48.)).min(px(1080.)))
                    .max_w(px(1280.))
                    .child(self.file_inspect_dialog(dialog, viewport_height, cx));
            }
            Dialog::BranchCompare(comparison) => {
                let width = (viewport_width - px(36.)).min(px(1440.));
                container = container
                    .aria_label(tr!(COMPARE_TITLE))
                    .w(width)
                    .p(px(12.))
                    .child(self.branch_comparison(
                        comparison,
                        width - px(26.),
                        viewport_height,
                        cx,
                    ));
            }
            Dialog::CompareRevisions(dialog) => {
                let width = Self::revision_width(viewport_width);
                container = container
                    .aria_label(tr!(DIALOG_COMPARE_REVISIONS))
                    .w(width)
                    .child(self.compare_revisions_dialog(
                        dialog,
                        width - px(34.),
                        viewport_height,
                        cx,
                    ));
            }
            Dialog::Tags(dialog) => {
                container = container
                    .aria_label(tr!(DIALOG_MANAGE_PUSH_TAGS))
                    .w(px(560.))
                    .child(self.tags_dialog(dialog, viewport_height, cx));
            }
            Dialog::AdoptNested(form) => {
                container = container
                    .key_context("GroupNameDialog")
                    .aria_label(if form.reviewing() {
                        tr!(NESTED_REVIEW_TITLE)
                    } else if form.scan().is_some() {
                        tr!(NESTED_TITLE)
                    } else {
                        tr!(DIALOG_ADOPT_NESTED_REPOSITORIES)
                    })
                    .when(form.reviewing(), |d| {
                        d.on_action(cx.listener(|v, _: &super::Dismiss, w, cx| {
                            cx.stop_propagation();
                            v.return_to_nested_matches(w, cx);
                        }))
                    })
                    .w((viewport_width - px(36.)).min(px(if form.scan().is_some() {
                        640.
                    } else {
                        580.
                    })))
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &view.overlay
                            && form
                                .scan()
                                .is_some_and(|s| s.filter.focus_handle(cx).is_focused(window))
                        {
                            return;
                        }
                        view.submit_adopt_nested(window, cx);
                    }))
                    .child(self.adopt_nested_dialog(form, viewport_height, cx));
            }
            Dialog::ExtractSelectedChanges(form) => {
                container = container
                    .aria_label(tr!(DIALOG_EXTRACT_SELECTED_CHANGES))
                    .w(px(520.))
                    .child(self.extract_changes_dialog(form, cx));
            }
            Dialog::DropSelectedChanges(form) => {
                container = container
                    .aria_label(tr!(DIALOG_DROP_SELECTED_CHANGES))
                    .w(px(480.))
                    .child(self.drop_changes_dialog(form, cx));
            }
            Dialog::GetFromRevision(form) => {
                container = container
                    .aria_label(tr!(COMMON_GET_REVISION))
                    .w(px(480.))
                    .child(self.get_from_revision_dialog(form, cx));
            }
            Dialog::RestoreFile(form) => {
                container = container
                    .aria_label(tr!(SNAPSHOT_RESTORE))
                    .w((viewport_width - px(32.)).min(px(476.)))
                    .child(self.restore_file_dialog(form, cx));
            }
            Dialog::ExportPatch(form) => {
                container = container
                    .aria_label(tr!(PATCH_EXPORT_TITLE))
                    .w((viewport_width - px(32.)).min(px(574.)))
                    .child(self.export_patch_dialog(form, viewport_height, cx));
            }
            Dialog::ImportPatch(form) => {
                let width = (viewport_width - px(36.)).min(px(1192.));
                container = container
                    .aria_label(tr!(PATCH_IMPORT_TITLE))
                    .w(width)
                    .on_key_down(cx.listener(Self::patch_keys))
                    .child(self.import_patch_dialog(form, width - px(34.), viewport_height, cx));
            }
            Dialog::Archive(form) => {
                container = container
                    .aria_label(tr!(ARCHIVE_TITLE))
                    .w((viewport_width - px(32.)).min(px(584.)))
                    .p(px(0.))
                    .child(form.picker.clone());
            }
            Dialog::CreatePatch(form) => {
                container = container
                    .aria_label(tr!(DIALOG_CREATE_PATCH))
                    .w((viewport_width - px(96.)).clamp(px(560.), px(780.)))
                    .child(self.create_patch_dialog(form, viewport_height, cx));
            }
            Dialog::TerminalOptions(editor) => {
                container = container
                    .aria_label(editor.read(cx).title())
                    .w((viewport_width - px(32.)).min(px(536.)))
                    .p(px(0.))
                    .child(editor.clone());
            }
            Dialog::Terminal(form) => {
                container = container
                    .aria_label(form.title())
                    .on_key_down(cx.listener(Self::terminal_key))
                    .w((viewport_width - px(32.)).min(px(456.)))
                    .child(self.terminal_picker(form, viewport_height, cx));
            }
            Dialog::Settings | Dialog::Typography(_) => {
                let dialog_w = (viewport_width - px(32.)).clamp(px(580.), px(856.));
                let dialog_h = (viewport_height - px(40.)).clamp(px(360.), px(604.));
                container = container
                    .aria_label(tr!(DIALOG_SETTINGS))
                    .w(dialog_w)
                    .h(dialog_h)
                    .p(px(0.))
                    .gap(px(0.))
                    .rounded(px(12.))
                    .border_color(rgb(theme().border_strong))
                    .overflow_hidden()
                    .child(self.settings_dialog(dialog_w, cx));
            }
            Dialog::About => {
                container = container
                    .aria_label(tr!(COMMON_ABOUT_GITHALO))
                    .w(px(460.))
                    .child(self.about_dialog(cx));
            }
            Dialog::Shortcuts => {
                container = container
                    .aria_label(tr!(COMMON_KEYBOARD_SHORTCUTS))
                    .w(px(560.))
                    .child(self.shortcuts_dialog(cx));
            }
            Dialog::AppUpdate => {
                container = container
                    .aria_label(tr!(COMMON_SOFTWARE_UPDATE))
                    .w(px(500.))
                    .child(self.app_update_dialog(cx));
            }
            Dialog::CrossHistory => {
                let scale = self.ui_scale as f32 / 100.;
                container = container
                    .aria_label(tr!(CROSS_TITLE))
                    .overflow_hidden()
                    .bg(rgb(theme().sidebar_bg))
                    .p(px(0.))
                    .gap(px(0.))
                    .w((viewport_width - px(28.)).min(px(1170. * scale)))
                    .h((viewport_height - px(38.)).min(px(715. * scale)))
                    .child(self.cross_dialog(viewport_size, cx));
            }
            Dialog::CloseRepoTab(target) => {
                let target = target.clone();
                let name = self
                    .workspace
                    .repo(target.id)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                let label = tr_format!(NavDraftClose, name);
                container = container
                    .aria_label(label.clone())
                    .w(px(410.))
                    .child(dialog_heading(label))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                text_button("close-tab-cancel", tr!(COMMON_CANCEL), false)
                                    .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                            )
                            .child(
                                text_button("close-tab-ok", tr!(NAV_CONFIRM_CLOSE), true).on_click(
                                    cx.listener(move |v, _, w, cx| {
                                        v.close_overlay(w, cx);
                                        if v.workspace
                                            .repo(target.id)
                                            .is_some_and(|r| r.target == target)
                                        {
                                            v.close_repo_tab(target.id, true, w, cx);
                                        }
                                    }),
                                ),
                            ),
                    );
            }
            Dialog::UnsavedChanges(action) => {
                container = container
                    .aria_label(tr!(COMMON_UNSAVED_CHANGES))
                    .w(px(480.))
                    .child(self.unsaved_changes_dialog(action, cx));
            }
            Dialog::ErrorDetail { title, content } => {
                container = container
                    .aria_label(title.clone())
                    .w((viewport_width - px(48.)).min(px(580.)))
                    .child(self.error_detail_dialog(title, content, viewport_height, cx));
            }
        }
        container
    }
}

pub(super) fn menu_item(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    subtitle: Option<String>,
    cx: &mut Context<DesktopView>,
    run: impl Fn(&mut DesktopView, &ClickEvent, &mut Window, &mut Context<DesktopView>) + 'static,
) -> AnyElement {
    let label = label.into();
    menu_action_row(id, label.clone(), subtitle.is_some(), cx, run)
        .child(elide(label))
        .when_some(subtitle, |item, subtitle| {
            item.aria_description(subtitle.clone()).child(
                elide(subtitle)
                    .text_color(rgb(theme().subtle))
                    .text_size(rems(0.6875)),
            )
        })
        .into_any_element()
}

pub(super) fn branch_pair_menu_item(
    id: &'static str,
    label: String,
    cx: &mut Context<DesktopView>,
    run: impl Fn(&mut DesktopView, &ClickEvent, &mut Window, &mut Context<DesktopView>) + 'static,
) -> AnyElement {
    let full = SharedString::from(label.replace('\n', " "));
    if let Some((first, second)) = branch_pair_lines(&label) {
        menu_action_row(id, full, true, cx, run)
            .child(elide(first.to_owned()).text_ellipsis_middle())
            .child(elide(second.to_owned()).text_ellipsis_middle())
            .tooltip(tooltip(label))
            .into_any_element()
    } else {
        menu_item(id, full, None, cx, run)
    }
}

fn menu_action_row(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    two_lines: bool,
    cx: &mut Context<DesktopView>,
    run: impl Fn(&mut DesktopView, &ClickEvent, &mut Window, &mut Context<DesktopView>) + 'static,
) -> Control {
    let run = Rc::new(run);
    menu_entry(two_lines)
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label)
        .tab_index(0)
        .rounded(px(4.))
        .map(Control::menu)
        .on_click(cx.listener(move |view, event, window, cx| {
            cx.stop_propagation();
            view.run_menu_action(event, window, cx, Rc::clone(&run));
        }))
}

fn add_worktree(group: Option<GroupId>, cx: &mut Context<DesktopView>) -> AnyElement {
    menu_item(
        "add-worktree",
        tr!(COMMON_ADD_LOCAL_REPOSITORY_ACTION),
        None,
        cx,
        move |view, _, window, cx| {
            view.select_path(PathOperation::Add(group), window, cx);
        },
    )
}

pub(super) fn menu_rule() -> AnyElement {
    menu_row(MENU_DIVIDER)
        .flex()
        .flex_col()
        .justify_center()
        .px(px(4.))
        .child(div().h(px(1.)).bg(rgb(theme().border)))
        .into_any_element()
}

impl DesktopView {
    fn diff_text_menu_items(
        &self,
        patch: &Rc<ParsedPatch>,
        side: DiffSelectionSide,
        clicked_row: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if let Some((source, line)) =
            clicked_row.and_then(|row| self.working_edit_line(patch, side, row))
        {
            items.push(menu_item(
                "edit-worktree-line",
                tr!(WORKING_EDIT_AT_LINE),
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    v.start_working_edit(source.clone(), Some(line), w, cx);
                },
            ));
        }
        let has_sel = patch.selection.has_selection();
        let copy_key = format!("{}C", primary_key!());
        let select_all_key = format!("{}A", primary_key!());

        if has_sel {
            let p = patch.clone();
            items.push(menu_item(
                "diff-copy-selection",
                format!("{} ({copy_key})", tr!(COMMON_COPY)),
                None,
                cx,
                move |view, _, window, cx| {
                    if let Some(text) = p.selected_text() {
                        view.copy_diff_text_to_clipboard(text, cx);
                    }
                    view.close_overlay(window, cx);
                },
            ));
        }

        if let Some(line_code) = clicked_row.and_then(|r| patch.code_line_at(side, r)) {
            items.push(menu_item(
                "diff-copy-line",
                tr!(DIALOG_COPY_LINE),
                None,
                cx,
                move |view, _, window, cx| {
                    view.copy_diff_text_to_clipboard(line_code.clone(), cx);
                    view.close_overlay(window, cx);
                },
            ));
        }

        if !items.is_empty() {
            items.push(menu_rule());
        }

        match side {
            DiffSelectionSide::SplitLeft | DiffSelectionSide::SplitRight => {
                let p_left = patch.clone();
                let left_label = if side == DiffSelectionSide::SplitLeft {
                    format!("{} ({select_all_key})", tr!(DIALOG_SELECT_ALL_LEFT))
                } else {
                    tr!(DIALOG_SELECT_ALL_LEFT).to_owned()
                };
                items.push(menu_item(
                    "diff-select-all-left",
                    left_label,
                    None,
                    cx,
                    move |view, _, window, cx| {
                        p_left.select_all_for_side(DiffSelectionSide::SplitLeft);
                        view.close_overlay(window, cx);
                        cx.notify();
                    },
                ));

                let p_right = patch.clone();
                let right_label = if side == DiffSelectionSide::SplitRight {
                    format!("{} ({select_all_key})", tr!(DIALOG_SELECT_ALL_RIGHT))
                } else {
                    tr!(DIALOG_SELECT_ALL_RIGHT).to_owned()
                };
                items.push(menu_item(
                    "diff-select-all-right",
                    right_label,
                    None,
                    cx,
                    move |view, _, window, cx| {
                        p_right.select_all_for_side(DiffSelectionSide::SplitRight);
                        view.close_overlay(window, cx);
                        cx.notify();
                    },
                ));
            }
            DiffSelectionSide::Unified => {
                let p_all = patch.clone();
                items.push(menu_item(
                    "diff-select-all-unified",
                    format!("{} ({select_all_key})", tr!(DIALOG_SELECT_ALL_CODE)),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        p_all.select_all_for_side(DiffSelectionSide::Unified);
                        view.close_overlay(window, cx);
                        cx.notify();
                    },
                ));
            }
        }

        if has_sel {
            let p_clear = patch.clone();
            items.push(menu_rule());
            items.push(menu_item(
                "diff-clear-selection",
                tr!(DIALOG_CLEAR_SELECTION),
                None,
                cx,
                move |view, _, window, cx| {
                    p_clear.selection.clear();
                    view.close_overlay(window, cx);
                    cx.notify();
                },
            ));
        }

        items
    }
}

pub(super) fn popup_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(theme().shadow_rgba).into(),
        offset: point(px(0.), px(7.)),
        blur_radius: px(20.),
        spread_radius: px(1.),
        inset: false,
    }]
}

pub(super) fn dialog_heading(title: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_popup_includes_the_last_row_at_every_ui_scale() {
        // Ordinary commit: five commands with descriptions, six single lines
        // including the two copy commands, and three group separators.
        for (scale, expected) in [
            (90, 377.),
            (100, 418.),
            (110, 464.),
            (120, 496.),
            (130, 542.),
        ] {
            let (_, height) = with_menu_layout(scale, || {
                for _ in 0..5 {
                    let _ = menu_entry(true);
                }
                for _ in 0..6 {
                    let _ = menu_entry(false);
                }
                for _ in 0..3 {
                    let _ = menu_row(MENU_DIVIDER);
                }
            });
            assert_eq!(height, px(expected), "scale {scale}");
        }
    }

    #[test]
    fn popup_rounds_each_row_and_does_not_leak_measurements() {
        let (_, first) = with_menu_layout(110, || {
            for _ in 0..13 {
                let _ = menu_entry(false);
            }
            let (_, other) = with_menu_layout(100, || {
                let _ = menu_entry(true);
            });
            assert_eq!(other, px(55.));
        });
        assert_eq!(first, px(400.));
        assert_eq!(
            with_menu_layout(100, || {
                let _ = menu_entry(false);
            })
            .1,
            px(37.)
        );
    }

    #[test]
    fn oversized_popup_reserves_visible_margins() {
        let screen = Bounds::new(point(px(100.), px(35.)), size(px(950.), px(400.)));
        let bounds = compute_popup_menu_bounds(
            screen.origin,
            point(px(245.), px(352.)),
            size(px(280.), px(542.)),
            screen,
        );
        assert_eq!(bounds.origin.y, px(43.));
        assert_eq!(bounds.size.height, px(384.));
    }

    /// Run alone on an interactive Windows desktop, with --ignored --test-threads=1.
    /// Real native windows are required: the test platform cannot model dialog ownership.
    #[cfg(windows)]
    #[test]
    #[ignore = "requires an interactive Windows desktop and native folder dialogs"]
    fn native_repo_picker_survives_popup_dismissal() {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GW_OWNER, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowThreadProcessId,
            PostMessageW, WM_CLOSE,
        };

        let profile = tempfile::tempdir().unwrap();
        let previous_db = std::env::var_os("GITHALO_DB");
        // This ignored native test must run alone; no other test may read the environment.
        unsafe { std::env::set_var("GITHALO_DB", profile.path().join("workspace.sqlite3")) };
        let results = Arc::new(Mutex::new(Vec::new()));
        let recorded = results.clone();
        gpui_platform::application()
            .with_quit_mode(gpui::QuitMode::Explicit)
            .run(move |cx| {
                let background = cx.background_executor().clone();
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(100.), px(100.)),
                        size(px(740.), px(500.)),
                    ))),
                    ..Default::default()
                };
                let handle = cx
                    .open_window(options, |window, cx| {
                        cx.new(|cx| {
                            DesktopView::new(
                                window,
                                githalo::i18n::AppPreferences::default(),
                                None,
                                cx,
                            )
                        })
                    })
                    .unwrap();
                cx.spawn(async move |cx| {
                    for (label, kind, floating) in [
                        ("sidebar inline menu", MenuKind::Add, false),
                        ("group inline menu", MenuKind::Group(None), false),
                        ("sidebar floating menu", MenuKind::Add, true),
                        ("group floating menu", MenuKind::Group(None), true),
                    ] {
                        handle
                            .update(cx, |_, window, _| window.activate_window())
                            .unwrap();
                        background.timer(Duration::from_millis(300)).await;
                        let main_hwnd = unsafe { GetForegroundWindow() } as usize;
                        handle
                            .update(cx, |view, window, cx| {
                                let x = if floating {
                                    window.viewport_size().width - px(10.)
                                } else {
                                    px(40.)
                                };
                                view.open_menu(kind, point(x, px(40.)), window, cx);
                            })
                            .unwrap();
                        background.timer(Duration::from_millis(300)).await;
                        let popup = handle.update(cx, |view, _, _| view.popup_menu).unwrap();
                        let menu_was_ready = if floating {
                            popup.is_some_and(|popup| {
                                popup
                                    .update(cx, |_, window, _| window.is_window_active())
                                    .unwrap_or(false)
                            })
                        } else {
                            handle
                                .update(cx, |view, window, _| {
                                    matches!(view.overlay, Some(Overlay::Menu { .. }))
                                        && window.is_window_active()
                                })
                                .unwrap()
                        };
                        // Exactly the callback used by both popup menu items. The native
                        // popup must still be active when the main-window callback runs.
                        handle
                            .update(cx, |view, window, cx| {
                                view.select_path(PathOperation::Add(None), window, cx);
                            })
                            .unwrap();
                        background.timer(Duration::from_millis(700)).await;
                        let prompt_pending = handle
                            .update(cx, |view, _, _| view.path_prompt_open)
                            .unwrap();
                        let foreground = unsafe { GetForegroundWindow() };
                        let owner = unsafe { GetWindow(foreground, GW_OWNER) } as usize;
                        let mut class = [0u16; 32];
                        let class_len = unsafe {
                            GetClassNameW(foreground, class.as_mut_ptr(), class.len() as i32)
                        } as usize;
                        let is_native_dialog =
                            String::from_utf16_lossy(&class[..class_len]) == "#32770";
                        eprintln!(
                            "{label}: menu_ready={menu_was_ready}, pending={prompt_pending}, class={}, main={main_hwnd:#x}, foreground={:#x}, owner={owner:#x}",
                            String::from_utf16_lossy(&class[..class_len]),
                            foreground as usize,
                        );
                        // Cancel only a picker owned by this test. Wait for its native
                        // loop to finish before opening the next menu on the same window.
                        let mut pid = 0;
                        unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
                        let owned = main_hwnd != 0
                            && pid == std::process::id()
                            && prompt_pending
                            && is_native_dialog
                            && owner == main_hwnd;
                        let mut cancelled = false;
                        if owned && unsafe { PostMessageW(foreground, WM_CLOSE, 0, 0) } != 0 {
                            let deadline = Instant::now() + Duration::from_secs(5);
                            while Instant::now() < deadline {
                                background.timer(Duration::from_millis(25)).await;
                                let outcome = handle
                                    .update(cx, |view, _, _| {
                                        (!view.path_prompt_open).then_some(
                                            view.notice.is_none()
                                                && view.workspace.repos.is_empty(),
                                        )
                                    })
                                    .unwrap();
                                if let Some(ok) = outcome {
                                    cancelled = ok;
                                    break;
                                }
                            }
                        }
                        recorded
                            .lock()
                            .unwrap()
                            .push((label, menu_was_ready, owned, cancelled));
                        if !cancelled {
                            break;
                        }
                    }
                    handle
                        .update(cx, |view, window, cx| {
                            view.destroy_popup_menu(cx);
                            window.remove_window();
                        })
                        .unwrap();
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        unsafe {
            match previous_db {
                Some(previous) => std::env::set_var("GITHALO_DB", previous),
                None => std::env::remove_var("GITHALO_DB"),
            }
        }
        let results = results.lock().unwrap();
        for (label, menu_was_ready, dialog_survived, cancelled) in results.iter() {
            assert!(
                menu_was_ready,
                "{label}: menu was not ready before selecting"
            );
            assert!(
                dialog_survived,
                "{label}: native picker lost its main-window owner"
            );
            assert!(cancelled, "{label}: native picker did not cancel cleanly");
        }
        assert_eq!(results.len(), 4);
    }

    #[test]
    fn popup_menu_extends_beyond_main_window_and_clamps_to_screen_visible_bounds() {
        let display = Bounds::new(point(px(0.), px(25.)), size(px(1920.), px(1055.)));
        let main_window_origin = point(px(100.), px(60.));
        // Right-clicking near the right edge of a 1200px-wide main window:
        // menu should extend freely past x = 1300 onto the desktop instead of covering the window!
        let bounds = compute_popup_menu_bounds(
            main_window_origin,
            point(px(1120.), px(400.)),
            size(px(308.), px(480.)),
            display,
        );
        assert_eq!(bounds.origin.x, px(1222.));
        assert_eq!(bounds.origin.y, px(464.));
        assert!(bounds.origin.x + bounds.size.width > px(1300.));

        // Near the physical right edge of the display: flip left so menu stays inside display.
        let right_edge = compute_popup_menu_bounds(
            point(px(700.), px(60.)),
            point(px(1100.), px(200.)),
            size(px(308.), px(300.)),
            display,
        );
        assert!(right_edge.origin.x + right_edge.size.width <= px(1912.));
        assert_eq!(right_edge.origin.x, px(1800. - 308. - 2.));

        // Near the bottom edge of the display: stays above Dock / bottom margin.
        let bottom_edge = compute_popup_menu_bounds(
            point(px(100.), px(60.)),
            point(px(400.), px(900.)),
            size(px(308.), px(420.)),
            display,
        );
        assert!(bottom_edge.origin.y >= px(33.));
        assert!(bottom_edge.origin.y + bottom_edge.size.height <= px(1072.));
    }

    #[test]
    fn branch_tree_menu_width_grows_for_long_names_and_has_a_hard_limit() {
        assert_eq!(branch_tree_menu_width_for_names("main", None), 320.);

        let long_name =
            "feature/windows/this-is-a-deliberately-long-branch-name-for-menu-regression";
        let width = branch_tree_menu_width_for_names(long_name, None);
        assert!(width > 320.);
        assert!(width <= 720.);

        let very_long_name = "分支/".repeat(500);
        assert_eq!(
            branch_tree_menu_width_for_names(&very_long_name, None),
            720.
        );
    }

    #[test]
    fn branch_tree_menu_width_keeps_cjk_names_from_using_the_ascii_estimate() {
        let ascii = branch_tree_menu_width_for_names("feature/long-name", None);
        let cjk = branch_tree_menu_width_for_names("功能/这是一个很长的中文分支名称", None);
        assert!(cjk > ascii);
        assert!(cjk <= 720.);
    }

    #[test]
    fn branch_tree_menu_width_accounts_for_long_current_and_target_names() {
        let target = "feature/windows/target-with-a-long-name";
        let current = "release/windows/current-with-a-long-name";
        let target_only = branch_tree_menu_width_for_names(target, None);
        let both = branch_tree_menu_width_for_names(target, Some(current));
        assert!(both > target_only);
        assert!(both <= 720.);
    }

    #[test]
    fn branch_pair_actions_keep_short_names_inline_and_split_long_names_in_both_locales() {
        use githalo::i18n::Locale;
        for locale in [Locale::EnUs, Locale::ZhCn] {
            for (current_name, name, two_lines) in [
                ("main", "topic", false),
                (
                    "feature/WWWWWWWWWWWWWWWWWWWW",
                    "fix/MMMMMMMMMMMMMMMMMMMM",
                    true,
                ),
                (
                    "feature-windows-user-interface-check-current-branch-name-issue-56",
                    "第二个超长名称用于验证比较和合并菜单能否看清楚-issue56-目标分支",
                    true,
                ),
            ] {
                let full_name = format!("origin/{name}");
                for (label, source, target) in [
                    (
                        tr_format!(in locale, BranchMenuRebaseOnto, current_name, name),
                        current_name,
                        name,
                    ),
                    (
                        tr_format!(in locale, BranchMenuMergeInto, name, current_name),
                        name,
                        current_name,
                    ),
                    (
                        tr_format!(in locale, BranchMenuRebaseOntoCurrentNameFullName, current_name, full_name),
                        current_name,
                        full_name.as_str(),
                    ),
                    (
                        tr_format!(in locale, BranchMenuMergeIntoFullNameCurrentName, full_name, current_name),
                        full_name.as_str(),
                        current_name,
                    ),
                ] {
                    let lines = branch_pair_lines(&label);
                    assert_eq!(lines.is_some(), two_lines, "{label}");
                    if let Some((first, second)) = lines {
                        assert!(first.contains(source) && second.contains(target), "{label}");
                    }
                    let (_, height) = with_menu_layout(125, || menu_entry(lines.is_some()));
                    let row = if two_lines { MENU_TWO_LINES } else { MENU_ROW };
                    assert_eq!(height, px((row * 1.25).round() + 2. * (MENU_PADDING + 1.)));
                }
            }
        }
    }

    #[test]
    fn menu_fits_in_parent_window_prefers_in_window_for_interior_and_maximized_menus() {
        let display = Bounds::new(point(px(0.), px(25.)), size(px(1920.), px(1055.)));
        let parent_origin = point(px(100.), px(60.));
        let parent_viewport = size(px(1200.), px(800.));

        // `+` button in the sidebar toolbar: completely inside main window -> in-window overlay.
        let add_menu = compute_popup_menu_bounds(
            parent_origin,
            point(px(64.), px(96.)),
            size(px(242.), px(140.)),
            display,
        );
        assert!(menu_fits_in_parent_window(
            parent_origin,
            parent_viewport,
            add_menu
        ));

        // Middle of the main window: also fits inside -> in-window overlay.
        let center_menu = compute_popup_menu_bounds(
            parent_origin,
            point(px(520.), px(320.)),
            size(px(280.), px(260.)),
            display,
        );
        assert!(menu_fits_in_parent_window(
            parent_origin,
            parent_viewport,
            center_menu
        ));

        // Maximized window near the screen right edge: `compute_popup_menu_bounds` flips left,
        // keeping the menu inside the maximized window -> in-window overlay.
        let max_origin = point(px(0.), px(25.));
        let max_viewport = size(px(1920.), px(1055.));
        let flipped_inside = compute_popup_menu_bounds(
            max_origin,
            point(px(1840.), px(200.)),
            size(px(308.), px(300.)),
            display,
        );
        assert!(menu_fits_in_parent_window(
            max_origin,
            max_viewport,
            flipped_inside
        ));

        // Small window near the right edge: menu extends beyond the main window onto the desktop
        // -> native floating PopUp window.
        let overflowing = compute_popup_menu_bounds(
            parent_origin,
            point(px(1120.), px(400.)),
            size(px(308.), px(320.)),
            display,
        );
        assert!(!menu_fits_in_parent_window(
            parent_origin,
            parent_viewport,
            overflowing
        ));
    }

    #[test]
    fn path_prompt_launch_mode_waits_for_main_window_after_popup_or_inactive() {
        assert_eq!(
            path_prompt_launch_mode(false, false, true),
            PathPromptLaunchMode::Immediate
        );
        assert_eq!(
            path_prompt_launch_mode(true, false, true),
            PathPromptLaunchMode::NextFrame
        );
        assert_eq!(
            path_prompt_launch_mode(false, true, true),
            PathPromptLaunchMode::WaitMainWindowActive
        );
        assert_eq!(
            path_prompt_launch_mode(true, true, false),
            PathPromptLaunchMode::WaitMainWindowActive
        );
        assert_eq!(
            path_prompt_launch_mode(false, false, false),
            PathPromptLaunchMode::WaitMainWindowActive
        );
    }
}
