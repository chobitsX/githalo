//! Searchable titlebar popovers for switching worktrees and finding actions.

mod actions;
mod sync_hover;
pub(super) use sync_hover::{SyncAction, SyncHover};

use super::components::*;
use super::overlay::Overlay;
use super::{Confirm, DesktopView, PaletteDown, PaletteUp, TextField, text_field};
use actions::ToolbarAction;
use githalo::i18n;
use githalo::i18n::msg;
use githalo::tr;
use githalo::workspace::{Workspace, WorktreeId};
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, ScrollStrategy,
    UniformListScrollHandle, Window, div, prelude::*, px, rems, rgb,
};
use std::{cell::RefCell, rc::Rc};

pub(super) const TITLEBAR_HEIGHT: f32 = 2.625;
pub(super) const TITLEBAR_LEFT: f32 = if cfg!(target_os = "macos") { 80. } else { 12. };
pub(super) const TITLEBAR_RIGHT: f32 = 10.;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PickerKind {
    Repositories,
    OpenTabs,
    Actions,
}

pub(super) struct ToolbarPicker {
    kind: PickerKind,
    target: Option<githalo::worktree::WorktreeTarget>,
    input: Entity<TextField>,
    selected: usize,
    scroll: UniformListScrollHandle,
    repo_results: RefCell<Option<RepoResults>>,
}

struct RepoResults {
    query: String,
    version: u64,
    current: Option<WorktreeId>,
    rows: Rc<Vec<PickerRow>>,
}

enum PickerRow {
    Repository(WorktreeId),
    Action {
        command: ToolbarAction,
        label: String,
        icon: Icon,
        shortcut: &'static str,
    },
}

impl PickerRow {
    fn command(&self) -> ToolbarAction {
        match self {
            Self::Repository(id) => ToolbarAction::SwitchRepo(*id),
            Self::Action { command, .. } => *command,
        }
    }
}

pub(super) fn more_actions_tooltip() -> &'static str {
    if cfg!(target_os = "macos") {
        tr!(TOOLBAR_MORE_ACTIONS_P)
    } else {
        tr!(TOOLBAR_MORE_ACTIONS_CTRL_SHIFT_P)
    }
}

impl DesktopView {
    pub(super) fn remember_repo_switch(
        &mut self,
        previous: Option<WorktreeId>,
        current: WorktreeId,
    ) {
        for id in previous.into_iter().chain(std::iter::once(current)) {
            self.recent_repos.retain(|&recent| recent != id.get());
            self.recent_repos.insert(0, id.get());
        }
        self.recent_repos.truncate(i18n::RECENT_REPO_LIMIT);
        self.save_preferences();
    }

    pub(super) fn toolbar_picker_open(&self, kind: PickerKind) -> bool {
        matches!(&self.overlay, Some(Overlay::Toolbar(picker)) if picker.kind == kind)
    }

    pub(super) fn toggle_toolbar_picker(
        &mut self,
        kind: PickerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.toolbar_picker_open(kind) {
            self.close_overlay(window, cx);
        } else {
            self.open_toolbar_picker(kind, window, cx);
        }
    }

    pub(super) fn open_toolbar_picker(
        &mut self,
        kind: PickerKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.overlay, Some(Overlay::Dialog(_))) {
            return;
        }
        if let Some(Overlay::Toolbar(picker)) = &self.overlay
            && picker.kind == kind
        {
            picker.input.focus_handle(cx).focus(window, cx);
            return;
        }
        self.remember_focus(window, cx);
        self.close_popup_menu(cx);
        let placeholder = match kind {
            PickerKind::OpenTabs => msg::NAV_TABS,
            PickerKind::Repositories => msg::TOOLBAR_SEARCH_NAME_PATH_OR_BRANCH_ACTION,
            PickerKind::Actions => msg::TOOLBAR_FIND_ACTION_ACTION,
        };
        let input = cx.new(|cx| TextField::search(placeholder, cx));
        cx.subscribe(&input, |view, field, _: &text_field::Changed, cx| {
            if let Some(Overlay::Toolbar(picker)) = &mut view.overlay
                && picker.input == field
            {
                picker.selected = 0;
                picker.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
        self.overlay = Some(Overlay::Toolbar(ToolbarPicker {
            kind,
            target: self.workspace.active_target().cloned(),
            input,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            repo_results: RefCell::new(None),
        }));
        cx.notify();
    }

    fn repo_picker_rows(&self, picker: &ToolbarPicker, query: &str) -> Rc<Vec<PickerRow>> {
        let mut cache = picker.repo_results.borrow_mut();
        if let Some(results) = cache.as_ref()
            && results.version == self.workspace.board_version
            && results.current == self.workspace.selected
            && results.query == query
        {
            return Rc::clone(&results.rows);
        }
        let ids = matching_repos(&self.workspace, &self.recent_repos, query);
        let rows = Rc::new(
            ids.into_iter()
                .filter(|id| picker.kind != PickerKind::OpenTabs || self.repo_tabs.contains(*id))
                .map(PickerRow::Repository)
                .collect(),
        );
        *cache = Some(RepoResults {
            version: self.workspace.board_version,
            current: self.workspace.selected,
            query: query.to_owned(),
            rows: Rc::clone(&rows),
        });
        rows
    }
}

// The sidebar tree can be filtered or collapsed. The switcher always uses the complete registry.
fn matching_repos(workspace: &Workspace, recent: &[i64], query: &str) -> Vec<WorktreeId> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| {
            if let Some(rest) = token.strip_prefix("~/")
                && let Some(home) = super::home_prefix()
            {
                format!("{home}/{rest}").to_lowercase()
            } else {
                token.to_lowercase()
            }
        })
        .collect();
    let mut ids = Vec::new();
    if tokens.is_empty() {
        if let Some(id) = workspace.selected {
            ids.push(id);
        }
        for &raw in recent {
            if let Some(id) = WorktreeId::new(raw)
                && workspace.repo(id).is_some()
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        let prefix = ids.len();
        for repo in &workspace.repos {
            if !ids[..prefix].contains(&repo.target.id) {
                ids.push(repo.target.id);
            }
        }
    } else {
        for repo in &workspace.repos {
            let branch = repo.branch.to_lowercase();
            if tokens.iter().all(|word| {
                repo.name_lower.contains(word)
                    || repo.path_lower.contains(word)
                    || branch.contains(word)
            }) {
                ids.push(repo.target.id);
            }
        }
    }
    ids
}

impl DesktopView {
    pub(super) fn toolbar_popover(
        &self,
        picker: &ToolbarPicker,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let repositories = picker.kind != PickerKind::Actions;
        let query = picker.input.read(cx).text().trim();
        let rows = if repositories {
            self.repo_picker_rows(picker, query)
        } else {
            Rc::new(actions::action_rows(
                query,
                self.active_worktree().is_some(),
                self.update_menu_label(),
            ))
        };
        let count = rows.len();
        let selected = picker.selected.min(count.saturating_sub(1));
        let command = rows.get(selected).map(PickerRow::command);
        let scope = self.workspace.selected;
        let rem = window.rem_size();
        let row_height = rem * if repositories { 2.875 } else { 1.875 };
        let viewport = window.viewport_size();
        let width = if repositories {
            (rem * 24.).min(viewport.width - px(TITLEBAR_LEFT + 8.))
        } else {
            (rem * 19.).min(viewport.width - px(TITLEBAR_RIGHT + 8.))
        };
        let max_list_height = (viewport.height - rem * (TITLEBAR_HEIGHT + 8.)).max(row_height);
        let list_height = (row_height * count.min(8) as f32).min(max_list_height);
        let repo_name = self
            .active_worktree()
            .and_then(|w| self.workspace.repo(w.id))
            .map(|r| r.name.as_str());
        let scope_label = repo_name.map_or_else(
            || tr!(TOOLBAR_REPOSITORIES).to_owned(),
            |name| format!("{} · {name}", tr!(TOOLBAR_CURRENT_REPOSITORY)),
        );
        let mut panel = div()
            .id("toolbar-popover")
            .role(Role::Dialog)
            .aria_label(if repositories {
                tr!(TOOLBAR_SWITCH_REPOSITORY)
            } else {
                tr!(TOOLBAR_MORE_ACTIONS)
            })
            .key_context("ToolbarPicker")
            .track_focus(&self.overlay_focus)
            .tab_group()
            .occlude()
            .absolute()
            .top(rems(TITLEBAR_HEIGHT))
            .when(repositories, |d| d.left(px(TITLEBAR_LEFT)))
            .when(!repositories, |d| d.right(px(TITLEBAR_RIGHT)))
            .w(width)
            .flex()
            .flex_col()
            .p(px(7.))
            .gap(px(4.))
            .bg(rgb(theme().popup))
            .border_1()
            .border_color(rgb(theme().border_strong))
            .rounded(px(8.))
            .shadow(super::overlay::popup_shadow())
            .on_action(cx.listener(move |view, _: &PaletteUp, _, cx| {
                view.step_toolbar_selection(false, count, cx)
            }))
            .on_action(cx.listener(move |view, _: &PaletteDown, _, cx| {
                view.step_toolbar_selection(true, count, cx)
            }))
            .on_action(cx.listener(move |view, _: &Confirm, window, cx| {
                if let Some(command) = command
                    && let Some(Overlay::Toolbar(picker)) = &view.overlay
                    && !picker.input.read(cx).is_composing()
                    && view.workspace.selected == scope
                {
                    view.run_toolbar_action(command, window, cx);
                }
            }));
        if repositories {
            panel = panel.child(
                div()
                    .px(px(5.))
                    .py(px(3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if picker.kind == PickerKind::OpenTabs {
                        tr!(NAV_TABS)
                    } else {
                        tr!(TOOLBAR_SWITCH_REPOSITORY)
                    }),
            );
        }
        panel = panel.child(picker.input.clone());

        if !repositories && query.is_empty() {
            let mut menu = div()
                .id("toolbar-action-groups")
                .role(Role::Menu)
                .max_h(viewport.height - rem * (TITLEBAR_HEIGHT + 3.5))
                .overflow_y_scroll()
                .aria_label(tr!(TOOLBAR_AVAILABLE_ACTIONS))
                .flex()
                .flex_col()
                .child(section_label(&scope_label));
            for (idx, row) in rows.iter().enumerate() {
                if matches!(row.command(), ToolbarAction::OpenSettings) {
                    menu = menu.child(
                        div()
                            .mt(px(3.))
                            .border_t_1()
                            .border_color(rgb(theme().border))
                            .child(section_label(tr!(TOOLBAR_APPLICATION))),
                    );
                }
                menu =
                    menu.child(self.picker_row(row, idx, idx == selected, false, row_height, cx));
            }
            panel = panel.child(menu);
        } else if count == 0 {
            let label = match (repositories, query.is_empty()) {
                (true, true) => tr!(TOOLBAR_NO_REPOSITORIES_ADDED_YET),
                (true, false) => tr!(TOOLBAR_NO_MATCHING_REPOSITORIES),
                _ => tr!(TOOLBAR_NO_MATCHING_ACTIONS),
            };
            panel = panel.child(
                div()
                    .px(px(10.))
                    .py(px(18.))
                    .text_color(rgb(theme().muted))
                    .child(label),
            );
        } else {
            if !repositories {
                panel = panel.child(section_label(&scope_label));
            }
            let show_recent = repositories && query.is_empty();
            let list = gpui::uniform_list(
                "toolbar-results",
                count,
                cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|idx| {
                            rows.get(idx).map(|row| {
                                view.picker_row(
                                    row,
                                    idx,
                                    idx == selected,
                                    show_recent,
                                    row_height,
                                    cx,
                                )
                            })
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&picker.scroll)
            .h(list_height)
            .w_full();
            panel = panel.child(
                div()
                    .id("toolbar-listbox")
                    .role(if repositories {
                        Role::ListBox
                    } else {
                        Role::Menu
                    })
                    .aria_label(if repositories {
                        tr!(COMMON_REPOSITORIES)
                    } else {
                        tr!(TOOLBAR_MATCHING_ACTIONS)
                    })
                    .child(list),
            );
        }
        if repositories {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .pt(px(4.))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .child(
                        div()
                            .px(px(4.))
                            .text_size(rems(0.69))
                            .text_color(rgb(theme().muted))
                            .child(if count == 0 {
                                tr!(TOOLBAR_ESC_CLOSE)
                            } else {
                                tr!(TOOLBAR_SELECT_SWITCH_ESC_CLOSE)
                            }),
                    )
                    .child(
                        text_button("picker-add-repo", tr!(TOOLBAR_ADD_REPOSITORY_ACTION), false)
                            .h(rems(1.5))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.run_toolbar_action(ToolbarAction::AddLocalRepo, window, cx)
                            })),
                    ),
            );
        }
        panel
    }

    fn step_toolbar_selection(&mut self, down: bool, count: usize, cx: &mut Context<Self>) {
        let Some(Overlay::Toolbar(picker)) = &mut self.overlay else {
            return;
        };
        if count == 0 || picker.input.read(cx).is_composing() {
            return;
        }
        let current = picker.selected.min(count - 1);
        picker.selected = if down {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        let strategy = if down {
            ScrollStrategy::Bottom
        } else {
            ScrollStrategy::Top
        };
        picker.scroll.scroll_to_item(picker.selected, strategy);
        cx.notify();
    }

    fn picker_row(
        &self,
        entry: &PickerRow,
        index: usize,
        selected: bool,
        show_recent: bool,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let command = entry.command();
        let scope = self.workspace.selected;
        let row = div()
            .id(("toolbar-row", index))
            .role(match entry {
                PickerRow::Repository(_) => Role::ListBoxOption,
                PickerRow::Action { .. } => Role::MenuItem,
            })
            .aria_selected(selected)
            .h(height)
            .w_full()
            .min_w_0()
            .px(px(8.))
            .gap(px(7.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .cursor_pointer()
            .when(selected, |r| {
                r.bg(rgb(theme().active)).aria_active_descendant()
            })
            .hover(move |r| {
                r.bg(rgb(if selected {
                    theme().active
                } else {
                    theme().hover
                }))
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                if scope == view.workspace.selected {
                    view.run_toolbar_action(command, window, cx);
                }
            }));
        match entry {
            PickerRow::Repository(id) => {
                let Some(repo) = self.workspace.repo(*id) else {
                    return div().h(height).into_any_element();
                };
                let path = super::abbreviate_home_path(&repo.target.root.to_string_lossy());
                let current = scope == Some(*id);
                let recent = show_recent && self.recent_repos.contains(&id.get());
                let marker = if current {
                    tr!(COMMON_CURRENT_REVIEW)
                } else if recent {
                    tr!(TOOLBAR_RECENT)
                } else {
                    ""
                };
                let branch = if repo.branch.is_empty() {
                    "—"
                } else {
                    repo.branch.as_str()
                };
                let branch_label = div()
                    .flex_shrink_0()
                    .max_w(rems(7.))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .text_size(rems(0.72))
                    .text_color(rgb(theme().muted))
                    .child(icon(Icon::Branch, theme().subtle))
                    .child(elide(branch.to_owned()).text_ellipsis_middle());
                let title = div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(elide(repo.name.clone()).font_weight(FontWeight::MEDIUM))
                    .when(!marker.is_empty(), |r| {
                        r.child(
                            div()
                                .flex_shrink_0()
                                .text_size(rems(0.66))
                                .text_color(rgb(if current {
                                    theme().brand_text
                                } else {
                                    theme().subtle
                                }))
                                .child(marker),
                        )
                    })
                    .child(div().flex_1())
                    .child(branch_label);
                row.aria_label(
                    format!("{}, {branch}, {path} {marker}", repo.name)
                        .trim_end()
                        .to_owned(),
                )
                .tooltip(tooltip(format!("{} · {branch}\n{path}", repo.name)))
                .child(icon(
                    Icon::RepoBook,
                    if current {
                        theme().brand
                    } else {
                        theme().muted
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(title)
                        .child(
                            elide(path)
                                .text_ellipsis_start()
                                .text_size(rems(0.71))
                                .text_color(rgb(theme().muted)),
                        ),
                )
                .into_any_element()
            }
            PickerRow::Action {
                icon: symbol,
                label,
                shortcut,
                ..
            } => row
                .aria_label(label.clone())
                .child(icon(*symbol, theme().muted))
                .child(elide(label.clone()).flex_1())
                .when(!shortcut.is_empty(), |r| {
                    r.child(
                        div()
                            .text_size(rems(0.71))
                            .text_color(rgb(theme().subtle))
                            .child(*shortcut),
                    )
                })
                .into_any_element(),
        }
    }
}

fn section_label(label: &str) -> Div {
    div()
        .px(px(8.))
        .pt(px(5.))
        .pb(px(1.))
        .text_size(rems(0.70))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme().muted))
        .child(elide(label.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::workspace::RepoRow;
    use githalo::worktree::WorktreeTarget;

    #[test]
    fn switcher_finds_collapsed_worktrees_beyond_first_sixty_and_keeps_valid_recents_first() {
        let dir = tempfile::tempdir().unwrap();
        let (mut workspace, _updates) = Workspace::new(dir.path().join("workspace.sqlite3"));
        let id = |n| WorktreeId::new(n).unwrap();
        for n in 1..=72 {
            let root = match n {
                71 => dir.path().join("ios/billing"),
                72 => dir.path().join("backend/billing"),
                _ => dir.path().join(format!("service-{n}")),
            };
            let mut row = RepoRow::test_stub(WorktreeTarget {
                id: id(n),
                root,
                path_revision: 1,
            });
            row.branch = if n == 72 { "release/Payments" } else { "main" }.into();
            workspace.repos.push(row);
        }
        workspace.selected = Some(id(3));
        let recent = [90, 72, 3, 71];
        let all = matching_repos(&workspace, &recent, "");
        assert_eq!(all.len(), 72);
        assert_eq!(&all[..4], &[id(3), id(72), id(71), id(1)]);
        assert_eq!(
            matching_repos(&workspace, &recent, "BILLING"),
            [id(71), id(72)]
        );
        assert_eq!(
            matching_repos(&workspace, &recent, "backend PAYMENTS"),
            [id(72)]
        );
        assert!(matching_repos(&workspace, &recent, "missing").is_empty());
    }

    #[test]
    fn action_menu_has_scoped_defaults_and_keeps_other_commands_searchable() {
        let defaults = actions::action_rows("", true, None);
        assert!(
            matches!(defaults.as_slice(), [first, _, _, _, terminal, last]
            if matches!(first.command(), ToolbarAction::NewBranch) && matches!(terminal.command(), ToolbarAction::OpenTerminal) && matches!(last.command(), ToolbarAction::OpenSettings))
        );
        for query in ["终端", "Terminal"] {
            assert!(
                actions::action_rows(query, true, None)
                    .iter()
                    .any(|e| matches!(e.command(), ToolbarAction::OpenTerminal))
            );
            assert!(actions::action_rows(query, false, None).is_empty());
        }
        let empty_workspace = actions::action_rows("", false, None);
        assert!(matches!(empty_workspace.as_slice(), [first, _, _, last]
            if matches!(first.command(), ToolbarAction::AddLocalRepo) && matches!(last.command(), ToolbarAction::OpenSettings)));
        assert!(actions::action_rows("push", false, None).is_empty());
        assert!(
            actions::action_rows("REMOTE", true, None)
                .iter()
                .any(|e| matches!(e.command(), ToolbarAction::ManageRemotes))
        );
        assert!(
            actions::action_rows("切换仓库", true, None)
                .iter()
                .any(|e| matches!(e.command(), ToolbarAction::ChooseRepository))
        );
        assert!(
            actions::action_rows("", true, Some("v1.0".into()))
                .iter()
                .any(|e| matches!(e.command(), ToolbarAction::CheckForUpdates))
        );
    }
}
