use githalo::tr;
use githalo::tr_format;
use std::path::PathBuf;

use githalo::code_style::DEFAULT_CODE_FONT_SIZE;
use githalo::i18n::{CommitDetailsPosition, DiffLayout, LanguagePreference};
use githalo::theme::ThemePreference;
use githalo::workspace::{Action, DailyAction, Panel};
use gpui::{
    App, ClipboardItem, Context, Div, Focusable, FontWeight, KeyBinding, Menu, MenuItem, OsAction,
    Stateful, SystemMenuType, Window, actions, div, prelude::*, px, rgb,
};

use super::components::*;
use super::file_viewer::{ProjectEntryFormKind, reveal_in_file_manager};
use super::overlay::{Dialog, PathOperation, dialog_heading};
use super::{
    DesktopView, FocusSearch, OpenCommandPalette, OpenCommit, Quit, SaveFile, StashSubTab,
    ToggleBranches, TriggerPull, TriggerPush, code_editor, text_field,
};

const GITHUB_URL: &str = "https://github.com/chobitsX/githalo";
const RELEASES_URL: &str = "https://github.com/chobitsX/githalo/releases";
const ISSUES_URL: &str = "https://github.com/chobitsX/githalo/issues";

actions!(
    app_menu,
    [
        // Application menu
        OpenAbout,
        CheckForUpdates,
        OpenSettings,
        HideApp,
        HideOtherApps,
        ShowAllApps,
        // File menu
        NewFile,
        NewFolder,
        NewGroup,
        InitRepo,
        CloneRepo,
        AddLocalRepo,
        ReloadFromDisk,
        CloseActiveTab,
        RevealActiveRepo,
        // Edit menu
        MenuUndo,
        MenuRedo,
        MenuCut,
        MenuCopy,
        MenuPaste,
        MenuSelectAll,
        MenuFind,
        MenuReplace,
        MenuGotoLine,
        // View menu
        ToggleSidebar,
        ToggleCommitDetails,
        SetCommitDetailsRight,
        SetCommitDetailsBottom,
        ShowPanelRepos,
        ShowPanelFiles,
        ShowPanelCommit,
        ShowPanelWorktrees,
        ShowPanelStash,
        SetDiffAuto,
        SetDiffSideBySide,
        SetDiffUnified,
        SetThemeSystem,
        SetThemeLight,
        SetThemeDark,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        SetZoom90,
        SetZoom100,
        SetZoom110,
        SetZoom120,
        SetZoom130,
        CodeFontIncrease,
        CodeFontDecrease,
        CodeFontReset,
        SetCodeFont12,
        SetCodeFont14,
        SetCodeFont16,
        SetCodeFont18,
        ToggleDiffIgnoreWhitespace,
        ToggleDiffShowWhitespace,
        OpenCodeDiffSettings,
        // Git menu
        TriggerFetch,
        FetchAllRepositories,
        MenuNewBranch,
        MenuManageRemotes,
        MenuConfigureProxy,
        MenuManageWorktrees,
        MenuManageTags,
        MenuCreateTag,
        MenuOpenStash,
        MenuOpenShelf,
        MenuScanNested,
        // Window menu
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        // Help menu
        OpenShortcuts,
        OpenGitHub,
        OpenReleases,
        ReportIssue,
    ]
);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(no_json)]
struct SetLanguage(LanguagePreference);

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct AppMenuState {
    pub(super) sidebar_visible: bool,
    pub(super) show_branches_panel: bool,
    pub(super) show_commit_details: bool,
    pub(super) commit_details_position: CommitDetailsPosition,
    pub(super) diff_layout: DiffLayout,
    pub(super) theme_pref: ThemePreference,
    pub(super) language_pref: LanguagePreference,
    pub(super) ui_scale: u16,
    pub(super) code_font_size: u16,
    pub(super) diff_ignore_whitespace: bool,
    pub(super) diff_show_whitespace: bool,
    pub(super) panel: Panel,
}

impl AppMenuState {
    fn only_panel_changed(self, next: Self) -> bool {
        self.panel != next.panel
            && Self {
                panel: next.panel,
                ..self
            } == next
    }
}

impl Default for AppMenuState {
    fn default() -> Self {
        Self {
            sidebar_visible: true,
            show_branches_panel: false,
            show_commit_details: true,
            commit_details_position: CommitDetailsPosition::Right,
            diff_layout: DiffLayout::Auto,
            theme_pref: ThemePreference::System,
            language_pref: LanguagePreference::System,
            ui_scale: 100,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            diff_ignore_whitespace: false,
            diff_show_whitespace: false,
            panel: Panel::Repositories,
        }
    }
}

pub(super) fn bind_keys(cx: &mut App) {
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let mut bindings = vec![
        KeyBinding::new(&format!("{mod_key}-,"), OpenSettings, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-o"), AddLocalRepo, Some("GitClient")),
        KeyBinding::new(
            &format!("alt-{mod_key}-y"),
            ReloadFromDisk,
            Some("GitClient"),
        ),
        KeyBinding::new(&format!("{mod_key}-w"), CloseActiveTab, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-\\"), ToggleSidebar, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-1"), ShowPanelRepos, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-2"), ShowPanelFiles, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-3"), ShowPanelCommit, Some("GitClient")),
        KeyBinding::new(
            &format!("{mod_key}-4"),
            ShowPanelWorktrees,
            Some("GitClient"),
        ),
        KeyBinding::new(&format!("{mod_key}-5"), ShowPanelStash, Some("GitClient")),
        KeyBinding::new(
            &format!("{mod_key}-shift-t"),
            TriggerFetch,
            Some("GitClient"),
        ),
        KeyBinding::new(&format!("{mod_key}-f"), MenuFind, Some("GitClient")),
        KeyBinding::new(&format!("alt-{mod_key}-f"), MenuReplace, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-g"), MenuGotoLine, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-="), ZoomIn, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-+"), ZoomIn, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}--"), ZoomOut, Some("GitClient")),
        KeyBinding::new(&format!("{mod_key}-0"), ZoomReset, Some("GitClient")),
        KeyBinding::new(
            &format!("alt-{mod_key}-="),
            CodeFontIncrease,
            Some("GitClient"),
        ),
        KeyBinding::new(
            &format!("alt-{mod_key}-+"),
            CodeFontIncrease,
            Some("GitClient"),
        ),
        KeyBinding::new(
            &format!("alt-{mod_key}--"),
            CodeFontDecrease,
            Some("GitClient"),
        ),
        KeyBinding::new(
            &format!("alt-{mod_key}-0"),
            CodeFontReset,
            Some("GitClient"),
        ),
        KeyBinding::new(&format!("{mod_key}-m"), MinimizeWindow, Some("GitClient")),
    ];
    if cfg!(target_os = "macos") {
        bindings.extend([
            KeyBinding::new("cmd-h", HideApp, None),
            KeyBinding::new("alt-cmd-h", HideOtherApps, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, Some("GitClient")),
        ]);
    } else {
        bindings.push(KeyBinding::new("f11", ToggleFullScreen, Some("GitClient")));
    }
    cx.bind_keys(bindings);

    // App-level actions that work even when no window element handles them
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOtherApps, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApps, cx| cx.unhide_other_apps());
    cx.on_action(|_: &OpenGitHub, cx| cx.open_url(GITHUB_URL));
    cx.on_action(|_: &OpenReleases, cx| cx.open_url(RELEASES_URL));
    cx.on_action(|_: &ReportIssue, cx| cx.open_url(ISSUES_URL));
}

pub(super) fn set_menus(cx: &mut App, state: AppMenuState) {
    let reveal_label = if cfg!(target_os = "macos") {
        tr!(COMMON_REVEAL_REPOSITORY_FINDER)
    } else {
        tr!(COMMON_REVEAL_REPOSITORY_FILE_MANAGER)
    };

    let mut app_items = vec![
        MenuItem::action(tr!(COMMON_ABOUT_GITHALO), OpenAbout),
        MenuItem::action(tr!(MENU_CHECK_UPDATES_ACTION), CheckForUpdates),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_SETTINGS_ACTION), OpenSettings),
    ];
    if cfg!(target_os = "macos") {
        app_items.extend([
            MenuItem::separator(),
            MenuItem::os_submenu(tr!(MENU_SERVICES), SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(tr!(MENU_HIDE_GITHALO), HideApp),
            MenuItem::action(tr!(MENU_HIDE_OTHERS), HideOtherApps),
            MenuItem::action(tr!(MENU_SHOW_ALL), ShowAllApps),
        ]);
    }
    app_items.extend([
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_QUIT_GITHALO), Quit),
    ]);

    let file_menu = Menu::new(tr!(MENU_FILE)).items([
        MenuItem::submenu(Menu::new(tr!(MENU_NEW)).items([
            MenuItem::action(tr!(COMMON_NEW_FILE_ACTION), NewFile),
            MenuItem::action(tr!(COMMON_NEW_FOLDER_ACTION), NewFolder),
            MenuItem::separator(),
            MenuItem::action(tr!(COMMON_NEW_REPOSITORY_GROUP_ACTION), NewGroup),
            MenuItem::action(tr!(MENU_INITIALIZE_REPOSITORY_ACTION), InitRepo),
            MenuItem::action(tr!(MENU_CLONE_REPOSITORY_ACTION), CloneRepo),
        ])),
        MenuItem::action(tr!(COMMON_ADD_LOCAL_REPOSITORY_ACTION), AddLocalRepo),
        MenuItem::separator(),
        MenuItem::action(tr!(COMMON_SAVE), SaveFile),
        MenuItem::action(tr!(MENU_RELOAD_ALL_DISK), ReloadFromDisk),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_CLOSE_ACTIVE_TAB), CloseActiveTab),
        MenuItem::action(reveal_label, RevealActiveRepo),
    ]);

    let edit_menu = Menu::new(tr!(COMMON_EDIT)).items([
        MenuItem::os_action(tr!(MENU_UNDO), MenuUndo, OsAction::Undo),
        MenuItem::os_action(tr!(MENU_REDO), MenuRedo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action(tr!(MENU_CUT), MenuCut, OsAction::Cut),
        MenuItem::os_action(tr!(COMMON_COPY), MenuCopy, OsAction::Copy),
        MenuItem::os_action(tr!(MENU_PASTE), MenuPaste, OsAction::Paste),
        MenuItem::os_action(tr!(COMMON_SELECT_ALL), MenuSelectAll, OsAction::SelectAll),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_FIND_FILE_ACTION), MenuFind),
        MenuItem::action(tr!(MENU_REPLACE_FILE_ACTION), MenuReplace),
        MenuItem::action(tr!(MENU_GO_LINE_ACTION), MenuGotoLine),
        MenuItem::action(tr!(MENU_SEARCH_COMMIT_LOG_ACTION), FocusSearch),
    ]);

    let view_menu = Menu::new(tr!(MENU_VIEW)).items([
        MenuItem::action(tr!(MENU_FIND_ACTION_ACTION), OpenCommandPalette),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_SIDEBAR), ToggleSidebar).checked(state.sidebar_visible),
        MenuItem::action(tr!(MENU_STANDALONE_BRANCHES_COLUMN), ToggleBranches)
            .checked(state.show_branches_panel),
        MenuItem::action(tr!(MENU_COMMIT_DETAILS), ToggleCommitDetails)
            .checked(state.show_commit_details),
        MenuItem::submenu(
            Menu::new(tr!(MENU_COMMIT_DETAILS_POSITION)).items([
                MenuItem::action(tr!(COMMON_RIGHT), SetCommitDetailsRight)
                    .checked(state.commit_details_position == CommitDetailsPosition::Right),
                MenuItem::action(tr!(COMMON_BOTTOM), SetCommitDetailsBottom)
                    .checked(state.commit_details_position == CommitDetailsPosition::Bottom),
            ]),
        ),
        MenuItem::separator(),
        MenuItem::submenu(
            Menu::new(tr!(MENU_SIDEBAR_PANELS)).items([
                MenuItem::action(tr!(COMMON_REPOSITORIES), ShowPanelRepos)
                    .checked(state.panel == Panel::Repositories),
                MenuItem::action(tr!(MENU_PROJECT_FILES), ShowPanelFiles)
                    .checked(state.panel == Panel::ProjectFiles),
                MenuItem::action(tr!(MENU_COMMIT), ShowPanelCommit)
                    .checked(state.panel == Panel::Commit),
                MenuItem::action(tr!(MENU_WORKTREE), ShowPanelWorktrees)
                    .checked(state.panel == Panel::Worktrees),
                MenuItem::action("Stash / Shelf", ShowPanelStash)
                    .checked(state.panel == Panel::Stash),
            ]),
        ),
        MenuItem::submenu(
            Menu::new(tr!(MENU_DIFF_LAYOUT)).items([
                MenuItem::action(tr!(DIFF_AUTO_WIDTH), SetDiffAuto)
                    .checked(state.diff_layout == DiffLayout::Auto),
                MenuItem::action(tr!(MENU_SIDE_SIDE), SetDiffSideBySide)
                    .checked(state.diff_layout == DiffLayout::Split),
                MenuItem::action(tr!(COMMON_UNIFIED), SetDiffUnified)
                    .checked(state.diff_layout == DiffLayout::Unified),
                MenuItem::separator(),
                MenuItem::action(
                    tr!(COMMON_IGNORE_WHITESPACE_CHANGES),
                    ToggleDiffIgnoreWhitespace,
                )
                .checked(state.diff_ignore_whitespace),
                MenuItem::action(
                    tr!(COMMON_SHOW_WHITESPACE_CHARACTERS),
                    ToggleDiffShowWhitespace,
                )
                .checked(state.diff_show_whitespace),
            ]),
        ),
        MenuItem::submenu(
            Menu::new(tr!(MENU_APPEARANCE)).items([
                MenuItem::action(tr!(MENU_FOLLOW_SYSTEM), SetThemeSystem)
                    .checked(state.theme_pref == ThemePreference::System),
                MenuItem::action(tr!(MENU_LIGHT), SetThemeLight)
                    .checked(state.theme_pref == ThemePreference::Light),
                MenuItem::action(tr!(MENU_DARK), SetThemeDark)
                    .checked(state.theme_pref == ThemePreference::Dark),
            ]),
        ),
        MenuItem::submenu(Menu::new(tr!(MENU_INTERFACE_SCALE)).items([
            MenuItem::action(tr!(MENU_ZOOM), ZoomIn),
            MenuItem::action(tr!(MENU_ZOOM_OUT), ZoomOut),
            MenuItem::action(tr!(MENU_ACTUAL_SIZE_100), ZoomReset),
            MenuItem::separator(),
            MenuItem::action("90%", SetZoom90).checked(state.ui_scale == 90),
            MenuItem::action("100%", SetZoom100).checked(state.ui_scale == 100),
            MenuItem::action("110%", SetZoom110).checked(state.ui_scale == 110),
            MenuItem::action("120%", SetZoom120).checked(state.ui_scale == 120),
            MenuItem::action("130%", SetZoom130).checked(state.ui_scale == 130),
        ])),
        MenuItem::submenu(Menu::new(tr!(COMMON_CODE_FONT_SIZE)).items([
            MenuItem::action(tr!(MENU_INCREASE_CODE_FONT), CodeFontIncrease),
            MenuItem::action(tr!(MENU_DECREASE_CODE_FONT), CodeFontDecrease),
            MenuItem::action(tr!(MENU_RESET_CODE_FONT_13PX), CodeFontReset),
            MenuItem::separator(),
            MenuItem::action("12px", SetCodeFont12).checked(state.code_font_size == 12),
            MenuItem::action("14px", SetCodeFont14).checked(state.code_font_size == 14),
            MenuItem::action("16px", SetCodeFont16).checked(state.code_font_size == 16),
            MenuItem::action("18px", SetCodeFont18).checked(state.code_font_size == 18),
            MenuItem::separator(),
            MenuItem::action(tr!(MENU_CODE_DIFF_SETTINGS_ACTION), OpenCodeDiffSettings),
        ])),
        MenuItem::submenu(
            Menu::new(tr!(MENU_LANGUAGE)).items(LanguagePreference::ALL.iter().map(|&pref| {
                let label = if pref == LanguagePreference::System {
                    tr!(MENU_FOLLOW_SYSTEM)
                } else {
                    pref.label()
                };
                MenuItem::action(label, SetLanguage(pref)).checked(state.language_pref == pref)
            })),
        ),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_TOGGLE_FULL_SCREEN), ToggleFullScreen),
    ]);

    let git_menu = Menu::new("Git").items([
        MenuItem::action(tr!(MENU_COMMIT_ACTION), OpenCommit),
        MenuItem::action(tr!(MENU_PULL_ACTION), TriggerPull),
        MenuItem::action(tr!(MENU_PUSH_ACTION), TriggerPush),
        MenuItem::action(tr!(MENU_FETCH), TriggerFetch),
        MenuItem::action(tr!(MENU_FETCH_ALL_REPOSITORIES), FetchAllRepositories),
        MenuItem::separator(),
        MenuItem::action(tr!(COMMON_NEW_BRANCH_ACTION), MenuNewBranch),
        MenuItem::action(tr!(MENU_NEW_TAG_ACTION), MenuCreateTag),
        MenuItem::action(tr!(COMMON_MANAGE_TAGS_ACTION), MenuManageTags),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_MANAGE_REMOTES_ACTION), MenuManageRemotes),
        MenuItem::action(
            tr!(COMMON_CONFIGURE_REPOSITORY_PROXY_ACTION),
            MenuConfigureProxy,
        ),
        MenuItem::action(tr!(MENU_MANAGE_WORKTREES_ACTION), MenuManageWorktrees),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_STASH_CHANGES_ACTION), MenuOpenStash),
        MenuItem::action(tr!(MENU_SHELVE_CHANGES_ACTION), MenuOpenShelf),
        MenuItem::action(tr!(COMMON_SCAN_NESTED_REPOSITORIES_ACTION), MenuScanNested),
    ]);

    let window_menu = Menu::new(tr!(MENU_WINDOW)).items([
        MenuItem::action(tr!(COMMON_MINIMIZE), MinimizeWindow),
        MenuItem::action(tr!(MENU_ZOOM_MENU), ZoomWindow),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_TOGGLE_FULL_SCREEN), ToggleFullScreen),
    ]);

    let help_menu = Menu::new(tr!(MENU_HELP)).items([
        MenuItem::action(tr!(MENU_KEYBOARD_SHORTCUTS_ACTION), OpenShortcuts),
        MenuItem::separator(),
        MenuItem::action(tr!(MENU_GITHALO_GITHUB), OpenGitHub),
        MenuItem::action(tr!(MENU_RELEASES_CHANGELOG), OpenReleases),
        MenuItem::action(tr!(MENU_REPORT_ISSUE_ACTION), ReportIssue),
    ]);

    cx.set_menus([
        Menu::new("GitHalo").items(app_items),
        file_menu,
        edit_menu,
        view_menu,
        git_menu,
        window_menu,
        help_menu,
    ]);
}

impl DesktopView {
    pub(super) fn menu_state(&self) -> AppMenuState {
        AppMenuState {
            sidebar_visible: self.board_visible(),
            show_branches_panel: self.show_branches_panel,
            show_commit_details: self.show_commit_details,
            commit_details_position: self.commit_details_position,
            diff_layout: self.diff_layout,
            theme_pref: self.theme_pref,
            language_pref: self.language_pref,
            ui_scale: self.ui_scale,
            code_font_size: self.code_font_size,
            diff_ignore_whitespace: self.diff_ignore_whitespace,
            diff_show_whitespace: self.diff_show_whitespace,
            panel: self.workspace.panel,
        }
    }

    pub(super) fn refresh_app_menus(&self, cx: &mut Context<Self>) {
        // Rebuilding the native application menu on every tab click is costly.
        // Its commands resolve the active target at invocation, not at construction.
        let state = self.menu_state();
        let installed = self.installed_menu.get();
        let defer = installed.is_some_and(|previous| previous.only_panel_changed(state));
        self.panel_menu_pending.set(defer);
        if !defer && installed != Some(state) {
            set_menus(cx, state);
            self.installed_menu.set(Some(state));
        }
    }

    /// The checkmark is cosmetic. Queue it from the first actual render and
    /// let GPUI return this frame to the platform before rebuilding the menu.
    /// A burst shares one checkmark update, resolved against the live view.
    pub(super) fn queue_panel_menu_after_paint(&self, cx: &Context<Self>) {
        if !self.panel_menu_pending.take() {
            return;
        }
        cx.spawn(async move |view, cx| {
            let _ = view.update(cx, |view, cx| {
                let latest = view.menu_state();
                if view.installed_menu.get() != Some(latest) {
                    set_menus(cx, latest);
                    view.installed_menu.set(Some(latest));
                }
            });
        })
        .detach();
    }

    /// Attach native menu actions to the root, routing editing commands to the focused view.
    pub(super) fn attach_menu_actions(
        &self,
        root: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        root.on_action(cx.listener(|view, _: &OpenAbout, window, cx| {
            if view.overlay.is_none() {
                view.open_confirmation(Dialog::About, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CheckForUpdates, window, cx| {
            if view.overlay.is_none() {
                view.open_update_dialog(window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &OpenSettings, window, cx| {
            if view.overlay.is_none() {
                view.open_settings_dialog(window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &OpenShortcuts, window, cx| {
            if view.overlay.is_none() {
                view.open_confirmation(Dialog::Shortcuts, window, cx);
            }
        }))
        // File menu actions
        .on_action(cx.listener(|view, _: &NewFile, window, cx| {
            if view.overlay.is_none() && view.active_worktree().is_some() {
                view.open_project_entry_form(
                    ProjectEntryFormKind::NewFile,
                    PathBuf::new(),
                    None,
                    window,
                    cx,
                );
            }
        }))
        .on_action(cx.listener(|view, _: &NewFolder, window, cx| {
            if view.overlay.is_none() && view.active_worktree().is_some() {
                view.open_project_entry_form(
                    ProjectEntryFormKind::NewDir,
                    PathBuf::new(),
                    None,
                    window,
                    cx,
                );
            }
        }))
        .on_action(cx.listener(|view, _: &NewGroup, window, cx| {
            if view.overlay.is_none() {
                view.open_group_name(None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &InitRepo, window, cx| {
            if view.overlay.is_none() {
                view.open_init_dialog(None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CloneRepo, window, cx| {
            if view.overlay.is_none() {
                view.open_clone_dialog(None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &AddLocalRepo, window, cx| {
            if view.overlay.is_none() {
                view.select_path(PathOperation::Add(None), window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ReloadFromDisk, window, cx| {
            if view.overlay.is_some() {
                return;
            }
            if let Some(path) = view.workspace.active_project_file.clone()
                && view.file_viewer_ui.is_dirty(&path, cx)
            {
                view.request_reload_project_file(path, window, cx);
                return;
            }
            view.dispatch(Action::Reload, cx);
            if let Some(path) = view.workspace.active_project_file.clone() {
                view.force_reload_project_file(path, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &CloseActiveTab, window, cx| {
            if view.popup_menu_kind.is_some() {
                view.close_popup_menu(cx);
            } else if view.overlay.is_some() {
                view.close_overlay(window, cx);
            } else if view.fullscreen_diff.is_some() {
                view.exit_fullscreen_diff(window, cx);
            } else if let Some(active_id) = view.custom_tabs.active_id {
                view.close_custom_tab(active_id, window, cx);
            } else if view.working_patch_open() {
                view.dispatch_daily(DailyAction::CloseChange, cx);
            } else if view.stash_patch_open() {
                view.close_stash_patch(cx);
            } else if view.shelf_patch_open() {
                view.close_shelf_patch(cx);
            } else if view.history_details.review_visible()
                && view.workspace.selected_file.is_some()
            {
                view.close_diff(cx);
                view.log_focus.focus(window, cx);
            } else if view.commit_diff_expanded && view.workspace.selected_file.is_some() {
                view.commit_diff_expanded = false;
                cx.notify();
            } else if let Some(path) = view.workspace.active_project_file.clone() {
                view.request_close_project_file(path, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &RevealActiveRepo, _, cx| {
            if view.overlay.is_none()
                && let Some(target) = view.active_worktree()
                && let Err(err) = reveal_in_file_manager(&target.root, cx)
            {
                view.notice = Some(err);
                cx.notify();
            }
        }))
        // Route edit commands to the focused control.
        .on_action(cx.listener(|view, _: &MenuUndo, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Undo), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Undo), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuRedo, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Redo), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Redo), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuCut, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Cut), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Cut), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuCopy, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Copy), cx);
            } else if view.overlay.is_none() && view.log_focus.contains_focused(window, cx) {
                window.dispatch_action(Box::new(super::LogCopyHashes), cx);
            } else if view.focus.is_focused(window) && view.try_copy_diff_selection(cx) {
            } else {
                window.dispatch_action(Box::new(text_field::Copy), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuPaste, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::Paste), cx);
            } else {
                window.dispatch_action(Box::new(text_field::Paste), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuSelectAll, window, cx| {
            if view.code_editor_is_focused(window, cx) {
                window.dispatch_action(Box::new(code_editor::SelectAll), cx);
            } else if view.log_focus.is_focused(window) {
                window.dispatch_action(Box::new(super::LogSelectAll), cx);
            } else if view.commit_files_focus.is_focused(window) {
                window.dispatch_action(Box::new(super::SelectAllChanges), cx);
            } else if view.focus.is_focused(window) && view.try_select_all_diff(cx) {
            } else {
                window.dispatch_action(Box::new(text_field::SelectAll), cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuFind, window, cx| {
            if view.overlay.is_some() {
                return;
            }
            if view.active_open_project_file().is_some() {
                view.open_editor_find_bar(false, None, window, cx);
            } else {
                view.search.focus_handle(cx).focus(window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuReplace, window, cx| {
            if view.overlay.is_none() && view.active_open_project_file().is_some() {
                view.open_editor_find_bar(true, None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuGotoLine, window, cx| {
            if view.overlay.is_none() && view.active_open_project_file().is_some() {
                view.open_editor_goto_bar(window, cx);
            }
        }))
        // View menu actions
        .on_action(cx.listener(|view, _: &ToggleSidebar, _, cx| {
            if view.overlay.is_none() {
                view.toggle_library(cx);
                view.refresh_app_menus(cx);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|view, _: &ToggleCommitDetails, _, cx| {
            if view.overlay.is_none() {
                view.show_commit_details = !view.show_commit_details;
                view.save_preferences();
                view.refresh_app_menus(cx);
                cx.notify();
            }
        }))
        .on_action(cx.listener(|view, _: &SetCommitDetailsRight, _, cx| {
            if view.overlay.is_none() {
                view.set_commit_details_position(CommitDetailsPosition::Right, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &SetCommitDetailsBottom, _, cx| {
            if view.overlay.is_none() {
                view.set_commit_details_position(CommitDetailsPosition::Bottom, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelRepos, _, cx| {
            if view.overlay.is_none() {
                view.sidebar_visible = true;
                view.show_repo_view(Panel::Repositories, cx);
                view.repo_tabs.drawer = view.repo_tabs.narrow;
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelFiles, _, cx| {
            if view.overlay.is_none() {
                view.show_repo_view(Panel::ProjectFiles, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelCommit, _, cx| {
            if view.overlay.is_none() {
                view.show_repo_view(Panel::Commit, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelWorktrees, _, cx| {
            if view.overlay.is_none() {
                view.show_repo_view(Panel::Worktrees, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &ShowPanelStash, _, cx| {
            if view.overlay.is_none() {
                view.open_stash_panel(None, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &SetDiffAuto, _, cx| {
            view.set_diff_layout(DiffLayout::Auto, cx);
            view.refresh_app_menus(cx);
        }))
        .on_action(cx.listener(|view, _: &SetDiffSideBySide, _, cx| {
            view.set_diff_side_by_side(true, cx);
            view.refresh_app_menus(cx);
        }))
        .on_action(cx.listener(|view, _: &SetDiffUnified, _, cx| {
            view.set_diff_side_by_side(false, cx);
            view.refresh_app_menus(cx);
        }))
        .on_action(cx.listener(|view, _: &SetThemeSystem, window, cx| {
            view.set_theme(ThemePreference::System, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetThemeLight, window, cx| {
            view.set_theme(ThemePreference::Light, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetThemeDark, window, cx| {
            view.set_theme(ThemePreference::Dark, window, cx);
        }))
        .on_action(cx.listener(|view, action: &SetLanguage, _, cx| {
            view.set_language(action.0, cx);
        }))
        .on_action(cx.listener(|view, _: &ZoomIn, window, cx| {
            view.step_ui_scale(10, window, cx);
        }))
        .on_action(cx.listener(|view, _: &ZoomOut, window, cx| {
            view.step_ui_scale(-10, window, cx);
        }))
        .on_action(cx.listener(|view, _: &ZoomReset, window, cx| {
            view.set_ui_scale(100, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom90, window, cx| {
            view.set_ui_scale(90, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom100, window, cx| {
            view.set_ui_scale(100, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom110, window, cx| {
            view.set_ui_scale(110, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom120, window, cx| {
            view.set_ui_scale(120, window, cx);
        }))
        .on_action(cx.listener(|view, _: &SetZoom130, window, cx| {
            view.set_ui_scale(130, window, cx);
        }))
        .on_action(cx.listener(|view, _: &CodeFontIncrease, _, cx| {
            view.step_code_font_size(1, cx);
        }))
        .on_action(cx.listener(|view, _: &CodeFontDecrease, _, cx| {
            view.step_code_font_size(-1, cx);
        }))
        .on_action(cx.listener(|view, _: &CodeFontReset, _, cx| {
            view.set_code_font_size(DEFAULT_CODE_FONT_SIZE, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont12, _, cx| {
            view.set_code_font_size(12, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont14, _, cx| {
            view.set_code_font_size(14, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont16, _, cx| {
            view.set_code_font_size(16, cx);
        }))
        .on_action(cx.listener(|view, _: &SetCodeFont18, _, cx| {
            view.set_code_font_size(18, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleDiffIgnoreWhitespace, _, cx| {
            view.set_diff_ignore_whitespace(!view.diff_ignore_whitespace, cx);
        }))
        .on_action(cx.listener(|view, _: &ToggleDiffShowWhitespace, _, cx| {
            view.set_diff_show_whitespace(!view.diff_show_whitespace, cx);
        }))
        .on_action(cx.listener(|view, _: &OpenCodeDiffSettings, window, cx| {
            if view.overlay.is_none() {
                view.open_code_diff_settings_dialog(window, cx);
            }
        }))
        // Git menu actions
        .on_action(cx.listener(|view, _: &TriggerFetch, _, cx| {
            if view.overlay.is_none()
                && let Some(id) = view.workspace.selected
            {
                view.dispatch(Action::FetchRepo(id), cx);
            }
        }))
        // GPUI validates native menu commands against the current dispatch tree.
        // Keep menus installed while a batch runs or cancellation drains.
        .when(
            self.overlay.is_none() && self.workspace.can_fetch_all_repositories(),
            |root| {
                root.on_action(cx.listener(|view, _: &FetchAllRepositories, _, cx| {
                    if view.overlay.is_none() {
                        view.dispatch(Action::FetchAllRepositories, cx);
                    }
                }))
            },
        )
        .on_action(cx.listener(|view, _: &MenuNewBranch, window, cx| {
            if view.overlay.is_some() {
                return;
            }
            if let Some(snapshot) = view.active_branch_snapshot() {
                view.open_branch_form(snapshot, window, cx);
            } else if view.active_worktree().is_some() {
                view.pending_open_new_branch = true;
                view.dispatch_daily(DailyAction::LoadBranches, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuCreateTag, window, cx| {
            if view.overlay.is_none()
                && let Some(oid) = view
                    .workspace
                    .selected_commit
                    .clone()
                    .or_else(|| view.workspace.commits.first().map(|c| c.oid.clone()))
            {
                view.open_create_tag_dialog(oid, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuManageTags, window, cx| {
            if view.overlay.is_none()
                && let Some(target) = view.active_worktree().cloned()
            {
                view.open_tags_dialog(target, None, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuManageRemotes, window, cx| {
            if view.overlay.is_none()
                && let Some(target) = view.active_worktree().cloned()
            {
                view.open_remotes_dialog(target, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuConfigureProxy, window, cx| {
            if view.overlay.is_none()
                && let Some(id) = view.workspace.selected
                && let Some(repo) = view.workspace.repo(id)
            {
                let name = repo.name.clone();
                let root = repo.target.root.clone();
                view.open_proxy_dialog(Some((Some(id), name, root)), false, window, cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuManageWorktrees, _, cx| {
            if view.overlay.is_none() && view.active_worktree().is_some() {
                view.show_repo_view(Panel::Worktrees, cx);
                view.refresh_app_menus(cx);
            }
        }))
        .on_action(cx.listener(|view, _: &MenuOpenStash, _, cx| {
            if view.overlay.is_some() {
                return;
            }
            view.open_stash_panel(Some(StashSubTab::Stash), cx);
            view.pending_open_stash_save = view.active_worktree().is_some();
        }))
        .on_action(cx.listener(|view, _: &MenuOpenShelf, window, cx| {
            if view.overlay.is_some() {
                return;
            }
            view.open_stash_panel(Some(StashSubTab::Shelf), cx);
            view.open_shelve_dialog(Vec::new(), window, cx);
        }))
        .on_action(cx.listener(|view, _: &MenuScanNested, window, cx| {
            if view.overlay.is_none()
                && let Some(id) = view.workspace.selected
            {
                view.open_nested_scan(id, None, window, cx);
            }
        }))
        // Window menu actions
        .on_action(|_: &MinimizeWindow, window, _| {
            window.minimize_window();
        })
        .on_action(|_: &ZoomWindow, window, _| {
            window.zoom_window();
        })
        .on_action(|_: &ToggleFullScreen, window, _| {
            window.toggle_fullscreen();
        })
    }

    fn code_editor_is_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.active_code_editor()
            .is_some_and(|ed| ed.focus_handle(cx).is_focused(window))
    }

    pub(super) fn about_dialog(&self, cx: &mut Context<Self>) -> Div {
        let version = env!("CARGO_PKG_VERSION");
        let diag = tr_format!(
            MenuDiagnostics,
            version,
            value = std::env::consts::OS,
            value_other = std::env::consts::ARCH,
            github_url = GITHUB_URL
        );
        let diag_copy = diag.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(dialog_heading("GitHalo"))
                    .child(pill(
                        format!("v{version}"),
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    )),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme().muted))
                    .line_height(px(18.))
                    .child(tr!(MENU_FAST_OPEN_SOURCE_NATIVE_DESKTOP_GIT_CLIENT)),
            )
            .child(
                div()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .text_size(px(11.5))
                    .text_color(rgb(theme().subtle))
                    .child(format!("{}: Rust 2024 + GPUI + syntect", tr!(MENU_ENGINE)))
                    .child(format!(
                        "{}: {} ({})",
                        tr!(MENU_PLATFORM),
                        std::env::consts::OS,
                        std::env::consts::ARCH
                    ))
                    .child(format!("{}: Apache License 2.0", tr!(MENU_LICENSE))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("about-copy-info", tr!(MENU_COPY_VERSION_INFO), false)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(diag_copy.clone()));
                                view.notice =
                                    Some(tr!(MENU_COPIED_VERSION_INFO_CLIPBOARD).to_owned());
                                cx.notify();
                            })),
                    )
                    .child(
                        text_button("about-check-updates", tr!(MENU_CHECK_UPDATES_ACTION), false)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.open_update_dialog(window, cx);
                            })),
                    )
                    .child(
                        text_button("about-github", "GitHub", false).on_click(cx.listener(
                            |_, _, _, cx| {
                                cx.open_url(GITHUB_URL);
                            },
                        )),
                    )
                    .child(
                        text_button("about-close", tr!(COMMON_CLOSE), true).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    ),
            )
    }

    pub(super) fn shortcuts_dialog(&self, cx: &mut Context<Self>) -> Div {
        let m = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let shift_primary = primary_key!(shift);
        let shift = if cfg!(target_os = "macos") {
            "⇧"
        } else {
            "Shift"
        };
        let opt = if cfg!(target_os = "macos") {
            "⌥"
        } else {
            "Alt+"
        };
        let sections: Vec<(&'static str, Vec<(String, &'static str)>)> = vec![
            (
                tr!(MENU_GENERAL_LAYOUT),
                vec![
                    (format!("{shift_primary}P"), tr!(MENU_SEARCH_MORE_ACTIONS)),
                    (format!("{m},"), tr!(MENU_OPEN_SETTINGS)),
                    (format!("{m}O"), tr!(MENU_ADD_LOCAL_REPOSITORY)),
                    (format!("{m}\\"), tr!(MENU_TOGGLE_SIDEBAR)),
                    (format!("{m}1 – {m}5"), tr!(MENU_SWITCH_SIDEBAR_PANELS)),
                    (format!("{m}B"), tr!(MENU_TOGGLE_BRANCHES_PANEL)),
                    (format!("{m}W"), tr!(MENU_CLOSE_ACTIVE_TAB_DIALOG)),
                    (
                        format!("{m}= / {m}- / {m}0"),
                        tr!(MENU_ZOOM_OUT_RESET_SCALE),
                    ),
                    (
                        format!("{opt}{m}= / {opt}{m}- / {opt}{m}0"),
                        tr!(MENU_INCREASE_DECREASE_RESET_CODE_FONT_SIZE),
                    ),
                ],
            ),
            (
                tr!(MENU_GIT_WORKFLOWS),
                vec![
                    (format!("{m}K"), tr!(MENU_OPEN_COMMIT_PANEL)),
                    (format!("{m}Enter"), tr!(MENU_COMMIT_COMMIT_BOX)),
                    (format!("{shift_primary}Enter"), tr!(MENU_COMMIT_PUSH)),
                    (format!("{m}T / {shift_primary}T"), tr!(MENU_PULL_FETCH)),
                    (format!("{shift_primary}K"), tr!(MENU_PUSH)),
                    (format!("{m}L"), tr!(MENU_SEARCH_COMMIT_LOG)),
                    (
                        format!("{shift} / {m}Click · {shift} ↑/↓"),
                        tr!(MENU_MULTI_SELECT_COMMITS_COMBINED_DIFF),
                    ),
                ],
            ),
            (
                tr!(MENU_CODE_EDITOR),
                vec![
                    (format!("{m}S"), tr!(MENU_SAVE_ACTIVE_FILE)),
                    (format!("{m}F / {opt}{m}F"), tr!(MENU_FIND_REPLACE_FILE)),
                    (format!("{m}G"), tr!(MENU_GO_LINE)),
                    ("F3".to_owned(), tr!(MENU_TOGGLE_LINE_BOOKMARK)),
                    (format!("{m}Z / {shift_primary}Z"), tr!(MENU_UNDO_REDO)),
                    ("Tab / ⇧Tab".to_owned(), tr!(MENU_INDENT_OUTDENT)),
                    (
                        format!("{shift_primary}V"),
                        tr!(MENU_TOGGLE_MARKDOWN_SPLIT_PREVIEW),
                    ),
                ],
            ),
        ];

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(dialog_heading(tr!(COMMON_KEYBOARD_SHORTCUTS)))
            .child(
                div()
                    .id("shortcuts-list")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(sections.into_iter().map(|(title, items)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme().link))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(rgb(theme().border))
                                    .bg(rgb(theme().panel))
                                    .p(px(6.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .children(items.into_iter().map(|(keys, desc)| {
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .px(px(4.))
                                            .py(px(2.))
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(rgb(theme().text))
                                                    .child(desc),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded(px(4.))
                                                    .bg(rgb(theme().card))
                                                    .border_1()
                                                    .border_color(rgb(theme().border))
                                                    .font_family(crate::ui::history::mono_font())
                                                    .text_size(px(11.))
                                                    .text_color(rgb(theme().muted))
                                                    .child(keys),
                                            )
                                    })),
                            )
                    })),
            )
            .child(
                div().flex().justify_end().child(
                    text_button("shortcuts-close", tr!(COMMON_CLOSE), true).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_panel_checkmark_can_wait_for_paint() {
        let start = AppMenuState::default();
        let work = AppMenuState {
            panel: Panel::Commit,
            ..start
        };
        assert!(start.only_panel_changed(work));
        assert!(!start.only_panel_changed(start));
        assert!(!start.only_panel_changed(AppMenuState {
            sidebar_visible: false,
            ..work
        }));
        assert!(!start.only_panel_changed(AppMenuState {
            language_pref: LanguagePreference::EnUs,
            ..work
        }));
        assert!(!start.only_panel_changed(AppMenuState {
            ui_scale: 125,
            ..work
        }));
    }

    #[test]
    fn default_menu_state_tracks_expected_defaults() {
        let state = AppMenuState::default();
        assert!(state.sidebar_visible);
        assert!(!state.show_branches_panel);
        assert!(state.show_commit_details);
        assert_eq!(state.commit_details_position, CommitDetailsPosition::Right);
        assert_eq!(state.diff_layout, DiffLayout::Auto);
        assert_eq!(state.code_font_size, DEFAULT_CODE_FONT_SIZE);
        assert!(!state.diff_ignore_whitespace);
        assert!(!state.diff_show_whitespace);
        assert_eq!(state.panel, Panel::Repositories);
    }
}
