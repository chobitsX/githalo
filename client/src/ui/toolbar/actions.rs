//! Repository and application commands available from More Actions.

use super::{PickerKind, PickerRow};
use crate::ui::components::Icon;
use crate::ui::file_viewer::{ProjectEntryFormKind, reveal_in_file_manager};
use crate::ui::overlay::{Dialog, PathOperation};
use crate::ui::{DesktopView, StashSubTab};
use githalo::branch_ops::RemoteOperation;
use githalo::code_style::DEFAULT_CODE_FONT_SIZE;
use githalo::i18n::LocalizedText;
use githalo::i18n::msg;
use githalo::i18n::{CommitDetailsPosition, MarkdownViewMode};
use githalo::theme::{self as app_theme, ThemePreference};
use githalo::workspace::{Action, DailyAction, Panel, WorktreeId};
use gpui::{Context, Window};
use std::path::PathBuf;

#[derive(Clone, Copy)]
pub(super) enum ToolbarAction {
    SwitchRepo(WorktreeId),
    ChooseRepository,
    ShowPanel(Panel),
    Fetch,
    Pull,
    Push,
    NewBranch,
    CreateTag,
    ManageTags,
    ManageRemotes,
    ConfigureRepoProxy,
    ConfigureGlobalProxy,
    ManageWorktrees,
    OpenTerminal,
    ApplyPatch,
    StashSave,
    ShelveChanges,
    ScanNested,
    AddLocalRepo,
    CloneRepo,
    InitRepo,
    NewGroup,
    NewFile,
    RevealInFinder,
    ReloadAll,
    ToggleBranchesColumn,
    ToggleBranchesDrawer,
    ToggleCommitDetails,
    ToggleCommitDetailsPosition,
    ToggleDiffMode,
    ToggleDiffIgnoreWhitespace,
    ToggleDiffShowWhitespace,
    CodeFontIncrease,
    CodeFontDecrease,
    CodeFontReset,
    OpenCodeDiffSettings,
    SetMarkdownViewMode(MarkdownViewMode),
    ToggleMarkdownToc,
    ToggleTheme,
    SetTheme(ThemePreference),
    OpenSettings,
    OpenShortcuts,
    CheckForUpdates,
    OpenAbout,
}

impl DesktopView {
    pub(super) fn run_toolbar_action(
        &mut self,
        cmd: ToolbarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(cmd, ToolbarAction::OpenTerminal | ToolbarAction::ApplyPatch)
            && let Some(crate::ui::Overlay::Toolbar(picker)) = &self.overlay
            && picker.target.as_ref() != self.workspace.active_target()
        {
            self.close_overlay(window, cx);
            self.notice =
                Some(githalo::tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).into());
            cx.notify();
            return;
        }
        let keep = self.toolbar_picker_open(PickerKind::Repositories);
        self.close_overlay(window, cx);
        match cmd {
            ToolbarAction::SwitchRepo(id) => {
                if self.workspace.repo(id).is_some() {
                    self.request_tab(id, None, keep, None, window, cx);
                }
            }
            ToolbarAction::ChooseRepository => {
                self.open_toolbar_picker(PickerKind::Repositories, window, cx)
            }
            ToolbarAction::ShowPanel(panel) => {
                self.show_repo_view(panel, cx);
                self.refresh_app_menus(cx);
            }
            ToolbarAction::Fetch => {
                if let Some(id) = self.workspace.selected {
                    self.dispatch(Action::FetchRepo(id), cx);
                }
            }
            ToolbarAction::Pull => self.prepare_remote(RemoteOperation::Pull, window, cx),
            ToolbarAction::Push => self.prepare_remote(RemoteOperation::Push, window, cx),
            ToolbarAction::NewBranch => {
                if let Some(snapshot) = self.active_branch_snapshot() {
                    self.open_branch_form(snapshot, window, cx);
                } else if self.active_worktree().is_some() {
                    self.pending_open_new_branch = true;
                    self.dispatch_daily(DailyAction::LoadBranches, cx);
                }
            }
            ToolbarAction::CreateTag => {
                if let Some(oid) = self
                    .workspace
                    .selected_commit
                    .clone()
                    .or_else(|| self.workspace.commits.first().map(|c| c.oid.clone()))
                {
                    self.open_create_tag_dialog(oid, window, cx);
                }
            }
            ToolbarAction::ManageTags => {
                if let Some(target) = self.active_worktree().cloned() {
                    self.open_tags_dialog(target, None, window, cx);
                }
            }
            ToolbarAction::ManageRemotes => {
                if let Some(target) = self.active_worktree().cloned() {
                    self.open_remotes_dialog(target, window, cx);
                }
            }
            ToolbarAction::ConfigureRepoProxy => {
                if let Some(id) = self.workspace.selected
                    && let Some(repo) = self.workspace.repo(id)
                {
                    let name = repo.name.clone();
                    let root = repo.target.root.clone();
                    self.open_proxy_dialog(Some((Some(id), name, root)), false, window, cx);
                }
            }
            ToolbarAction::ConfigureGlobalProxy => {
                self.open_proxy_dialog(None, false, window, cx);
            }
            ToolbarAction::OpenTerminal => self.open_active_terminal(window, cx),
            ToolbarAction::ApplyPatch => self.choose_patch(window, cx),
            ToolbarAction::ManageWorktrees => {
                if self.active_worktree().is_some() {
                    self.sidebar_visible = true;
                    self.dispatch(Action::ShowPanel(Panel::Worktrees), cx);
                    self.refresh_app_menus(cx);
                }
            }
            ToolbarAction::StashSave => {
                self.open_stash_panel(Some(StashSubTab::Stash), cx);
                self.pending_open_stash_save = self.active_worktree().is_some();
            }
            ToolbarAction::ShelveChanges => {
                self.open_stash_panel(Some(StashSubTab::Shelf), cx);
                self.open_shelve_dialog(Vec::new(), window, cx);
            }
            ToolbarAction::ScanNested => {
                if let Some(id) = self.workspace.selected {
                    self.open_nested_scan(id, None, window, cx);
                }
            }
            ToolbarAction::AddLocalRepo => {
                self.select_path(PathOperation::Add(None), window, cx);
            }
            ToolbarAction::CloneRepo => self.open_clone_dialog(None, window, cx),
            ToolbarAction::InitRepo => self.open_init_dialog(None, window, cx),
            ToolbarAction::NewGroup => self.open_group_name(None, window, cx),
            ToolbarAction::NewFile => {
                if self.active_worktree().is_some() {
                    self.open_project_entry_form(
                        ProjectEntryFormKind::NewFile,
                        PathBuf::new(),
                        None,
                        window,
                        cx,
                    );
                }
            }
            ToolbarAction::RevealInFinder => {
                if let Some(target) = self.active_worktree()
                    && let Err(err) = reveal_in_file_manager(&target.root, cx)
                {
                    self.notice = Some(err);
                    cx.notify();
                }
            }
            ToolbarAction::ReloadAll => {
                self.dispatch(Action::Reload, cx);
            }
            ToolbarAction::ToggleBranchesColumn => {
                self.toggle_branches_panel(cx);
                self.refresh_app_menus(cx);
            }
            ToolbarAction::ToggleBranchesDrawer => {
                self.show_branches_drawer = !self.show_branches_drawer;
                self.ensure_branches_loaded_if_visible(cx);
                self.save_preferences();
                cx.notify();
            }
            ToolbarAction::ToggleCommitDetails => {
                self.show_commit_details = !self.show_commit_details;
                self.save_preferences();
                self.refresh_app_menus(cx);
                cx.notify();
            }
            ToolbarAction::ToggleCommitDetailsPosition => {
                let next = match self.commit_details_position {
                    CommitDetailsPosition::Right => CommitDetailsPosition::Bottom,
                    CommitDetailsPosition::Bottom => CommitDetailsPosition::Right,
                };
                if !self.show_commit_details {
                    self.show_commit_details = true;
                }
                self.set_commit_details_position(next, cx);
            }
            ToolbarAction::ToggleDiffMode => {
                let split = if self.history_details.diff_visible() {
                    self.history_details.rendered_split.get()
                } else {
                    self.diff_side_by_side
                };
                self.set_diff_side_by_side(!split, cx);
            }
            ToolbarAction::ToggleDiffIgnoreWhitespace => {
                self.set_diff_ignore_whitespace(!self.diff_ignore_whitespace, cx);
            }
            ToolbarAction::ToggleDiffShowWhitespace => {
                self.set_diff_show_whitespace(!self.diff_show_whitespace, cx);
            }
            ToolbarAction::CodeFontIncrease => {
                self.step_code_font_size(1, cx);
            }
            ToolbarAction::CodeFontDecrease => {
                self.step_code_font_size(-1, cx);
            }
            ToolbarAction::CodeFontReset => {
                self.set_code_font_size(DEFAULT_CODE_FONT_SIZE, cx);
            }
            ToolbarAction::OpenCodeDiffSettings => {
                self.open_code_diff_settings_dialog(window, cx);
            }
            ToolbarAction::SetMarkdownViewMode(mode) => {
                self.set_markdown_view_mode(mode, window, cx);
            }
            ToolbarAction::ToggleMarkdownToc => {
                self.toggle_markdown_toc(cx);
            }
            ToolbarAction::ToggleTheme => self.toggle_theme(window, cx),
            ToolbarAction::SetTheme(pref) => self.set_theme(pref, window, cx),
            ToolbarAction::OpenSettings => self.open_settings_dialog(window, cx),
            ToolbarAction::OpenShortcuts => self.open_confirmation(Dialog::Shortcuts, window, cx),
            ToolbarAction::CheckForUpdates => self.open_update_dialog(window, cx),
            ToolbarAction::OpenAbout => self.open_confirmation(Dialog::About, window, cx),
        }
    }
}
fn key_label(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

pub(super) fn action_rows(
    query: &str,
    has_repo: bool,
    update_label: Option<String>,
) -> Vec<PickerRow> {
    use ToolbarAction::*;
    let normalized = query.to_lowercase();
    let tokens: Vec<_> = normalized.split_whitespace().collect();
    let searching = !tokens.is_empty();
    let show_update = update_label.is_some();
    let update_search = if searching {
        update_label.as_deref().map(str::to_lowercase)
    } else {
        None
    };
    let mut rows = Vec::new();
    let mut add = |command, icon, text: LocalizedText, shortcut| {
        let is_update = matches!(command, CheckForUpdates);
        if !tokens.iter().all(|token| {
            (is_update && update_search.as_ref().is_some_and(|s| s.contains(token)))
                || text.translations().iter().any(|label| {
                    label.contains(token)
                        || label
                            .as_bytes()
                            .windows(token.len())
                            .any(|w| w.eq_ignore_ascii_case(token.as_bytes()))
                })
        }) {
            return;
        }
        let label = if is_update {
            update_label.as_deref().unwrap_or_else(|| text.get())
        } else {
            text.get()
        }
        .to_owned();
        rows.push(PickerRow::Action {
            command,
            label,
            icon,
            shortcut,
        });
    };
    if has_repo {
        add(NewBranch, Icon::Branch, msg::COMMON_NEW_BRANCH_ACTION, "");
        add(ManageRemotes, Icon::Globe, msg::ACTION_MANAGE_REMOTES, "");
        add(ManageTags, Icon::Tag, msg::COMMON_MANAGE_TAGS_ACTION, "");
        add(
            ManageWorktrees,
            Icon::Branch,
            msg::ACTION_OPEN_WORKTREE_PANEL,
            key_label("⌘4", "Ctrl+4"),
        );
        add(ApplyPatch, Icon::DownloadTray, msg::PATCH_IMPORT_MENU, "");
        add(
            OpenTerminal,
            Icon::Terminal,
            msg::WORKTREE_OPEN_TERMINAL,
            key_label("⌃`", "Ctrl+`"),
        );
    }
    if !has_repo || searching {
        add(
            AddLocalRepo,
            Icon::Add,
            msg::COMMON_ADD_LOCAL_REPOSITORY_ACTION,
            key_label("⌘O", "Ctrl+O"),
        );
        add(CloneRepo, Icon::Download, msg::ACTION_CLONE_REPOSITORY, "");
        add(InitRepo, Icon::RepoBook, msg::ACTION_INIT_REPOSITORY, "");
    }
    add(
        OpenSettings,
        Icon::Settings,
        msg::ACTION_PREFERENCES_SETTINGS,
        key_label("⌘,", "Ctrl+,"),
    );
    if show_update || searching {
        add(
            CheckForUpdates,
            Icon::Refresh,
            msg::ACTION_CHECK_UPDATES,
            "",
        );
    }
    if !searching {
        return rows;
    }

    if has_repo {
        add(
            ChooseRepository,
            Icon::Repositories,
            msg::ACTION_SWITCH_REPOSITORY,
            "",
        );
        add(
            Fetch,
            Icon::Fetch,
            msg::ACTION_FETCH_REMOTE_UPDATES,
            key_label("⇧⌘T", "Ctrl+Shift+T"),
        );
        add(
            Pull,
            Icon::Download,
            msg::ACTION_PULL_CURRENT_BRANCH,
            key_label("⌘T", "Ctrl+T"),
        );
        add(
            Push,
            Icon::Upload,
            msg::ACTION_PUSH_CURRENT_BRANCH,
            key_label("⇧⌘K", "Ctrl+Shift+K"),
        );
        add(
            ShowPanel(Panel::Commit),
            Icon::File,
            msg::ACTION_OPEN_COMMIT_PANEL,
            key_label("⌘K", "Ctrl+K"),
        );
        add(CreateTag, Icon::Tag, msg::ACTION_CREATE_TAG, "");
        add(
            StashSave,
            Icon::Shelve,
            msg::ACTION_STASH_WORKING_CHANGES,
            "",
        );
        add(
            ShelveChanges,
            Icon::Shelve,
            msg::ACTION_SHELVE_CHANGES_SHELF,
            "",
        );
        add(
            ScanNested,
            Icon::Stack,
            msg::COMMON_SCAN_NESTED_REPOSITORIES_ACTION,
            "",
        );
        add(
            ConfigureRepoProxy,
            Icon::Globe,
            msg::COMMON_CONFIGURE_REPOSITORY_PROXY_ACTION,
            "",
        );
        add(NewFile, Icon::File, msg::ACTION_NEW_PROJECT_FILE, "");
        if cfg!(target_os = "macos") {
            add(
                RevealInFinder,
                Icon::Folder,
                msg::COMMON_REVEAL_REPOSITORY_FINDER,
                "",
            );
        } else {
            add(
                RevealInFinder,
                Icon::Folder,
                msg::COMMON_REVEAL_REPOSITORY_FILE_MANAGER,
                "",
            );
        }
    }
    add(
        NewGroup,
        Icon::Add,
        msg::COMMON_NEW_REPOSITORY_GROUP_ACTION,
        "",
    );
    add(
        ConfigureGlobalProxy,
        Icon::Globe,
        msg::ACTION_CONFIGURE_GLOBAL_NETWORK_PROXY,
        "",
    );
    add(
        ShowPanel(Panel::Repositories),
        Icon::Repositories,
        msg::ACTION_SHOW_REPOSITORIES_PANEL,
        key_label("⌘1", "Ctrl+1"),
    );
    add(
        ShowPanel(Panel::ProjectFiles),
        Icon::Folder,
        msg::ACTION_SHOW_PROJECT_FILES_PANEL,
        key_label("⌘2", "Ctrl+2"),
    );
    add(
        ShowPanel(Panel::Worktrees),
        Icon::Branch,
        msg::ACTION_SHOW_WORKTREE_PANEL,
        key_label("⌘4", "Ctrl+4"),
    );
    add(
        ShowPanel(Panel::Stash),
        Icon::Shelve,
        msg::ACTION_SHOW_STASH_SHELF_PANEL,
        key_label("⌘5", "Ctrl+5"),
    );
    add(
        ToggleBranchesColumn,
        Icon::PanelLeft,
        msg::ACTION_TOGGLE_STANDALONE_BRANCHES_COLUMN,
        key_label("⌘B", "Ctrl+B"),
    );
    add(
        ToggleBranchesDrawer,
        Icon::Branch,
        msg::ACTION_TOGGLE_SIDEBAR_BRANCHES_DRAWER,
        "",
    );
    add(
        ToggleCommitDetails,
        Icon::PanelRight,
        msg::ACTION_TOGGLE_COMMIT_DETAILS_PANE,
        "",
    );
    add(
        ToggleCommitDetailsPosition,
        Icon::PanelBottom,
        msg::ACTION_TOGGLE_COMMIT_DETAILS_POSITION_RIGHT_BOTTOM,
        "",
    );
    add(
        ToggleDiffMode,
        Icon::Compare,
        msg::ACTION_TOGGLE_SPLIT_UNIFIED_DIFF,
        "",
    );
    add(
        ToggleDiffIgnoreWhitespace,
        Icon::Compare,
        msg::ACTION_TOGGLE_IGNORE_WHITESPACE_CHANGES_DIFF,
        "",
    );
    add(
        ToggleDiffShowWhitespace,
        Icon::Eye,
        msg::ACTION_TOGGLE_SHOW_WHITESPACE_CHARACTERS,
        "",
    );
    add(
        CodeFontIncrease,
        Icon::Add,
        msg::ACTION_INCREASE_CODE_FONT_SIZE,
        key_label("⌥⌘=", "Ctrl+Alt+="),
    );
    add(
        CodeFontDecrease,
        Icon::Minus,
        msg::ACTION_DECREASE_CODE_FONT_SIZE,
        key_label("⌥⌘-", "Ctrl+Alt+-"),
    );
    add(
        CodeFontReset,
        Icon::Refresh,
        msg::ACTION_RESET_CODE_FONT_SIZE_13PX,
        key_label("⌥⌘0", "Ctrl+Alt+0"),
    );
    add(
        OpenCodeDiffSettings,
        Icon::Settings,
        msg::ACTION_CODE_DIFF_SETTINGS,
        "",
    );
    add(
        SetMarkdownViewMode(MarkdownViewMode::Source),
        Icon::File,
        msg::ACTION_MARKDOWN_SOURCE_VIEW,
        "",
    );
    add(
        SetMarkdownViewMode(MarkdownViewMode::Split),
        Icon::Compare,
        msg::ACTION_MARKDOWN_SPLIT_PREVIEW,
        "",
    );
    add(
        SetMarkdownViewMode(MarkdownViewMode::Preview),
        Icon::Eye,
        msg::ACTION_MARKDOWN_PREVIEW_ONLY,
        "",
    );
    add(
        ToggleMarkdownToc,
        Icon::ListTree,
        msg::ACTION_TOGGLE_MARKDOWN_OUTLINE_TOC,
        "",
    );
    if app_theme::is_light() {
        add(ToggleTheme, Icon::Eye, msg::ACTION_SWITCH_DARK_THEME, "");
    } else {
        add(ToggleTheme, Icon::Eye, msg::ACTION_SWITCH_LIGHT_THEME, "");
    }
    add(
        SetTheme(ThemePreference::System),
        Icon::Settings,
        msg::ACTION_APPEARANCE_FOLLOW_SYSTEM,
        "",
    );
    add(
        ReloadAll,
        Icon::Reload,
        msg::ACTION_RELOAD_ALL_DISK,
        key_label("⌥⌘Y", "Ctrl+Alt+Y"),
    );
    add(OpenShortcuts, Icon::Eye, msg::ACTION_KEYBOARD_SHORTCUTS, "");
    add(OpenAbout, Icon::RepoBook, msg::COMMON_ABOUT_GITHALO, "");
    rows
}
