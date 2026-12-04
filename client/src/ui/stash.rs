use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use githalo::history::ChangedFile;
use githalo::i18n::tr;
use githalo::stash::{
    StashEntry, StashFile, StashPart, StashRestoreMode, StashSaveOptions, StashSnapshot,
};
use githalo::workspace::{Action, Panel, ShelfAction, StashAction};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, Stateful, Toggled,
    UniformListScrollHandle, Window, div, prelude::*, px, rgb, uniform_list,
};

use super::components::*;
use super::daily::check_indicator;
use super::history::{DiffSyntaxJob, ParsedPatch, render_patch_view};
use super::operations::{branch_label, review_detail};
use super::overlay::{Dialog, MenuKind, Overlay, dialog_heading, menu_item, menu_rule};
use super::{Confirm, DesktopView, StashSubTab, TextField, text_field};

#[derive(Default)]
pub(super) struct StashUi {
    worktree: Option<WorktreeTarget>,
    selected: Option<StashEntry>,
    entries_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    diff_scroll: UniformListScrollHandle,
    patch: Option<(Arc<str>, Rc<ParsedPatch>)>,
}

impl StashUi {
    pub(super) fn rehighlight_patch(&self) -> Option<(Rc<ParsedPatch>, DiffSyntaxJob)> {
        let (_, patch) = self.patch.as_ref()?;
        let job = patch.prepare_rehighlight()?;
        Some((patch.clone(), job))
    }
}

pub(super) struct StashSaveForm {
    snapshot: Arc<StashSnapshot>,
    input: Entity<TextField>,
    include_untracked: bool,
    keep_index: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StashOperation {
    Apply,
    Pop,
    Drop,
    Branch,
}

pub(super) struct StashReview {
    snapshot: Arc<StashSnapshot>,
    entry: StashEntry,
    operation: StashOperation,
    restore_index: bool,
    branch_input: Option<Entity<TextField>>,
}

impl StashReview {
    pub(super) fn title(&self) -> &'static str {
        match self.operation {
            StashOperation::Apply => tr("应用 Stash", "Apply Stash"),
            StashOperation::Pop => tr("弹出 Stash", "Pop Stash"),
            StashOperation::Drop => tr("删除 Stash", "Drop Stash"),
            StashOperation::Branch => tr("恢复到新分支", "Create Branch from Stash"),
        }
    }
}

impl DesktopView {
    pub(super) fn sync_stash_view(&mut self, cx: &mut Context<Self>) {
        let worktree = self.active_worktree();
        if self.stash_ui.worktree.as_ref() != worktree {
            self.stash_ui.worktree = worktree.cloned();
            self.stash_ui.entries_scroll = UniformListScrollHandle::new();
        }
        let selected = self.workspace.stashes.selected.as_ref();
        if self.stash_ui.selected.as_ref() != selected {
            self.stash_ui.selected = selected.cloned();
            self.stash_ui.files_scroll = UniformListScrollHandle::new();
        }

        let diff = self.workspace.stashes.diff.as_ref();
        match (diff, self.stash_ui.patch.as_ref()) {
            (Some(diff), Some((previous, _))) if Arc::ptr_eq(diff, previous) => {}
            (None, None) => {}
            (diff, _) => {
                self.stash_ui.diff_scroll = UniformListScrollHandle::new();
                if let Some(diff) = diff {
                    let (patch, job) = ParsedPatch::new_async(diff);
                    let patch = Rc::new(patch);
                    self.schedule_patch_highlight(&patch, job, cx);
                    self.stash_ui.patch = Some((diff.clone(), patch));
                } else {
                    self.stash_ui.patch = None;
                }
            }
        }
    }

    fn dispatch_stash(&mut self, action: StashAction, cx: &mut Context<Self>) {
        self.dispatch(Action::Stash(Box::new(action)), cx);
    }

    pub(super) fn stash_patch_available(&self) -> bool {
        self.workspace.panel == Panel::Stash && self.stash_sub_tab == StashSubTab::Stash
    }

    pub(super) fn stash_patch_open(&self) -> bool {
        self.stash_patch_available() && self.task_workspace_active
    }

    pub(super) fn show_stash_patch(&mut self, active: bool, cx: &mut Context<Self>) {
        self.task_workspace_active = active && self.stash_patch_available();
        cx.notify();
    }

    pub(super) fn close_stash_patch(&mut self, cx: &mut Context<Self>) {
        self.task_workspace_active = false;
        self.dispatch_stash(StashAction::CloseDiff, cx);
    }

    pub(super) fn stash_snapshot(&self) -> Option<&Arc<StashSnapshot>> {
        self.workspace
            .stashes
            .snapshot
            .as_ref()
            .filter(|snapshot| Some(snapshot.worktree()) == self.active_worktree())
    }

    pub(super) fn stash_can_write(&self) -> bool {
        self.daily_can_write() && !self.workspace.stashes.loading && self.stash_snapshot().is_some()
    }

    pub(super) fn combined_stash_panel(&self, cx: &mut Context<Self>) -> Div {
        if self.active_worktree().is_none() {
            return empty(tr(
                "选择仓库后查看 Stash / Shelf",
                "Select a repository to view Stashes & Shelves",
            ));
        }
        let sub = self.stash_sub_tab;
        let stash_count = self.stash_snapshot().map_or(0, |snap| snap.entries().len());
        let shelf_count = self.shelf_snapshot().map_or(0, |snap| snap.entries().len());
        let stash_writable = self.stash_can_write();
        let shelf_writable = self.daily_can_write() && !self.workspace.shelves.loading;

        let sub_tab_btn = |id: &'static str,
                           target: StashSubTab,
                           name: &'static str,
                           count: usize,
                           tip: &'static str| {
            let active = sub == target;
            let label = if count > 0 {
                format!("{name} ({count})")
            } else {
                name.to_owned()
            };
            div()
                .id(id)
                .role(Role::Tab)
                .aria_label(name)
                .aria_selected(active)
                .tab_index(0)
                .h(gpui::rems(1.42))
                .px(px(7.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(gpui::rems(0.75))
                .bg(rgb(if active {
                    theme().select_soft
                } else {
                    theme().chrome
                }))
                .text_color(rgb(if active { theme().text } else { theme().muted }))
                .when(active, |b| b.font_weight(FontWeight::SEMIBOLD))
                .hover(move |s| {
                    s.bg(rgb(if active {
                        theme().select_soft
                    } else {
                        theme().hover
                    }))
                    .text_color(rgb(theme().text))
                })
                .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                    view.set_hovered_hint(hovered.then(|| tip.to_owned()), cx);
                }))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if view.stash_sub_tab != target {
                        view.stash_sub_tab = target;
                        view.task_workspace_active = true;
                        view.preview_first_task_file();
                        cx.notify();
                    }
                }))
                .child(label)
        };

        let header = div()
            .h(gpui::rems(2.5))
            .px(px(7.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(5.))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                div()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(6.))
                    .bg(rgb(theme().chrome))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .flex()
                    .items_center()
                    .child(sub_tab_btn(
                        "stash-subtab-stash",
                        StashSubTab::Stash,
                        "Stash",
                        stash_count,
                        tr(
                            "Git 原生暂存（refs/stash），与命令行 git stash 互通",
                            "Git native stash (refs/stash), compatible with CLI git stash",
                        ),
                    ))
                    .child(sub_tab_btn(
                        "stash-subtab-shelf",
                        StashSubTab::Shelf,
                        "Shelf",
                        shelf_count,
                        tr(
                            "本地 .patch 补丁集（不污染 git stash），支持按文件勾选恢复",
                            "Local patch bundles (separate from git stash) with per-file restore",
                        ),
                    )),
            )
            .child(div().flex_1())
            .child(match sub {
                StashSubTab::Stash => icon_button(
                    "reload-stash",
                    Icon::Reload,
                    tr("重读 Stash", "Reload stashes"),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.dispatch_stash(StashAction::Reload, cx);
                })),
                StashSubTab::Shelf => icon_button(
                    "reload-shelf",
                    Icon::Reload,
                    tr("刷新 Shelf 列表", "Reload shelves"),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.dispatch_shelf(ShelfAction::Reload, cx);
                })),
            })
            .child(match sub {
                StashSubTab::Stash => {
                    command_button("save-stash", tr("保存…", "Save…"), true, stash_writable)
                        .h(px(23.))
                        .px(px(8.))
                        .text_size(gpui::rems(0.74))
                        .when(stash_writable, |button| {
                            button.on_click(cx.listener(|view, _, window, cx| {
                                view.open_stash_save(window, cx);
                            }))
                        })
                }
                StashSubTab::Shelf => {
                    command_button("shelve-all", tr("搁置…", "Shelve…"), true, shelf_writable)
                        .h(px(23.))
                        .px(px(8.))
                        .text_size(gpui::rems(0.74))
                        .when(shelf_writable, |button| {
                            button.on_click(cx.listener(|view, _, window, cx| {
                                view.open_shelve_dialog(Vec::new(), window, cx);
                            }))
                        })
                }
            });

        let body = match sub {
            StashSubTab::Stash => self.stash_entries_body(cx),
            StashSubTab::Shelf => self.shelf_entries_body(cx),
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(body)
    }

    fn stash_entries_body(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.stashes;
        let entries = match self.stash_snapshot() {
            Some(snapshot) if !snapshot.entries().is_empty() => self.stash_entries(snapshot, cx),
            _ if state.loading => {
                empty(tr("正在读取 Stash…", "Loading stashes…")).into_any_element()
            }
            Some(_) => empty(tr("暂无 Stash 条目", "No stash entries")).into_any_element(),
            None => empty(tr("暂未读取到 Stash 列表", "Stash list unavailable")).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(entries)
            .children(state.error.as_ref().map(|error| {
                div()
                    .id("stash-error")
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .tooltip(tooltip(error.clone()))
                    .flex_shrink_0()
                    .px(px(8.))
                    .py(px(6.))
                    .text_color(rgb(theme().error))
                    .child(elide(error.lines().next().unwrap_or_default().to_owned()))
            }))
    }

    fn stash_entries(&self, snapshot: &Arc<StashSnapshot>, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = snapshot.clone();
        div()
            .id("stash-entry-list")
            .role(Role::List)
            .aria_label("Stash 条目")
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "stash-entries",
                    snapshot.entries().len(),
                    cx.processor(move |view, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|index| snapshot.entries().get(index))
                            .map(|entry| view.stash_entry_row(&snapshot, entry, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .min_h_0()
                .px(px(6.))
                .py(px(4.))
                .track_scroll(&self.stash_ui.entries_scroll),
            )
            .into_any_element()
    }

    fn stash_entry_row(
        &self,
        snapshot: &Arc<StashSnapshot>,
        entry: &StashEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.workspace.stashes.selected.as_ref() == Some(entry);
        let selector = stash_selector(entry);
        let message = entry.message.clone();
        let time = entry
            .saved_at_secs()
            .map(saved_at_label)
            .unwrap_or_default();
        let (clean_title, _) = stash_title(&message);
        let clean_title = clean_title.to_owned();
        let snapshot = snapshot.clone();
        let entry = entry.clone();
        div()
            .id(("stash-entry", entry.index))
            .role(Role::ListItem)
            .aria_label(format!("{selector} {message}"))
            .aria_selected(selected)
            .tab_index(0)
            .w_full()
            .min_w_0()
            .h(px(43.))
            .flex()
            .flex_col()
            .justify_center()
            .px(px(7.))
            .rounded(px(4.))
            .when(selected, |row| row.bg(rgb(theme().active)))
            .hover(move |row| {
                row.bg(rgb(if selected {
                    theme().active
                } else {
                    theme().hover
                }))
            })
            .focus_visible(|row| row.bg(rgb(theme().active)))
            .child(elide(clean_title).font_weight(FontWeight::MEDIUM))
            .child(
                elide(format!("{selector}  ·  {time}"))
                    .text_color(rgb(if selected {
                        theme().text
                    } else {
                        theme().subtle
                    }))
                    .text_size(px(11.)),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.workspace.stashes.selected.as_ref() != Some(&entry) {
                    view.dispatch_stash(
                        StashAction::SelectEntry {
                            snapshot: snapshot.clone(),
                            entry: entry.clone(),
                        },
                        cx,
                    );
                }
                if view.workspace.stashes.selected.as_ref() == Some(&entry) {
                    view.task_workspace_active = true;
                    view.preview_first_task_file();
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    pub(super) fn stash_patch(&self, available: Pixels, cx: &mut Context<Self>) -> Div {
        let state = &self.workspace.stashes;
        let Some(entry) = state.selected.as_ref() else {
            return if state.loading {
                workspace_empty(Icon::Refresh, tr("正在读取 Stash", "Loading stashes"), "")
            } else if let Some(err) = &state.error {
                workspace_empty(
                    Icon::Shelve,
                    tr("无法读取 Stash", "Could not load stashes"),
                    err.clone(),
                )
                .child(
                    text_button("stash-retry", tr("重新读取", "Retry"), false).on_click(
                        cx.listener(|v, _, _, cx| v.dispatch_stash(StashAction::Reload, cx)),
                    ),
                )
            } else {
                workspace_empty(
                    Icon::Shelve,
                    tr("还没有 Stash", "No stashes yet"),
                    tr(
                        "保存工作区的改动，稍后可以在这里查看、应用或恢复到新分支。",
                        "Save working changes here to inspect or reapply them later.",
                    ),
                )
                .child(
                    command_button(
                        "first-stash",
                        tr("保存 Stash…", "Save stash…"),
                        true,
                        self.stash_can_write(),
                    )
                    .when(self.stash_can_write(), |b| {
                        b.on_click(cx.listener(|v, _, w, cx| v.open_stash_save(w, cx)))
                    }),
                )
            };
        };
        let (title, origin) = stash_title(&entry.message);
        let time = entry
            .saved_at_secs()
            .map(saved_at_label)
            .unwrap_or_default();
        let context = [stash_selector(entry), origin.to_owned(), time]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("  ·  ");
        let writable = self.stash_can_write();
        let part_and_path = state.selected_file.as_ref().map(|file| {
            let part = part_label(&file.part);
            let path = stash_path(&file.change);
            (part, path)
        });
        let files = if state.files_loading {
            empty(tr("正在读取变更文件…", "Loading changed files…")).into_any_element()
        } else if state.files.is_empty() {
            empty(tr("暂无变更文件", "No changed files")).into_any_element()
        } else {
            self.stash_files(entry, cx)
        };
        let diff = if state.diff_loading {
            empty(tr("正在读取 Stash Diff…", "Loading stash diff…")).into_any_element()
        } else if let Some((_, patch)) = &self.stash_ui.patch
            && !patch.lines.is_empty()
        {
            self.stash_diff_list(patch.clone())
        } else if state.selected_file.is_some() {
            empty(tr("暂无可显示的文本差异", "No displayable text diff")).into_any_element()
        } else {
            empty(tr("选择文件后查看 Diff", "Select a file to view its diff")).into_any_element()
        };
        let compact = available < px(520. * self.ui_scale as f32 / 100.);
        let height = (state.files.len().clamp(1, 4) as f32 * 29.) + 8.;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                workspace_header(title.to_owned(), context)
                    .child(
                        command_button(
                            "stash-apply",
                            tr("应用并保留…", "Apply & keep…"),
                            true,
                            writable,
                        )
                        .when(writable, |b| {
                            b.on_click(cx.listener(|v, _, w, cx| {
                                v.open_stash_review(StashOperation::Apply, w, cx)
                            }))
                        }),
                    )
                    .child(
                        icon_button(
                            "stash-more",
                            Icon::More,
                            tr("更多 Stash 操作", "More stash actions"),
                        )
                        .on_click(cx.listener(
                            |v, e: &gpui::ClickEvent, w, cx| {
                                v.open_menu(MenuKind::StashActions, e.position(), w, cx)
                            },
                        )),
                    ),
            )
            .child(stash_pane_heading().child(format!(
                "{}  ·  {}",
                tr("变更文件", "Changed files"),
                state.files.len()
            )))
            .child(
                div()
                    .h(px(height))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(files),
            )
            .child(
                stash_pane_heading()
                    .gap(px(7.))
                    .when_some(part_and_path, |row, (part, path)| {
                        row.child(elide(path).flex_1()).when(!compact, |r| {
                            r.child(div().text_color(rgb(theme().muted)).child(part))
                        })
                    })
                    .child(self.diff_mode_toggle("stash-diff-mode", cx)),
            )
            .child(if let Some(error) = &state.error {
                workspace_empty(
                    Icon::File,
                    tr("无法读取补丁", "Could not load patch"),
                    error.clone(),
                )
                .child(
                    text_button("retry-stash-diff", tr("重试", "Retry"), false).on_click(
                        cx.listener(|v, _, _, cx| v.dispatch_stash(StashAction::Reload, cx)),
                    ),
                )
                .into_any_element()
            } else {
                diff
            })
    }

    pub(super) fn stash_operation_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(entry) = self.workspace.stashes.selected.clone() else {
            return vec![];
        };
        let mut items = Vec::new();
        for (key, label, op) in [
            (
                "stash-pop",
                tr("应用并移除…", "Apply & remove…"),
                StashOperation::Pop,
            ),
            (
                "stash-branch",
                tr("恢复到新分支…", "Restore to new branch…"),
                StashOperation::Branch,
            ),
            (
                "stash-drop",
                tr("删除此 Stash…", "Delete this stash…"),
                StashOperation::Drop,
            ),
        ] {
            if op == StashOperation::Drop {
                items.push(menu_rule());
            }
            let expected = entry.clone();
            items.push(menu_item(key, label, None, cx, move |v, _, w, cx| {
                v.close_overlay(w, cx);
                if v.stash_can_write() && v.workspace.stashes.selected.as_ref() == Some(&expected) {
                    v.open_stash_review(op, w, cx);
                }
            }));
        }
        items
    }

    fn stash_files(&self, entry: &StashEntry, cx: &mut Context<Self>) -> AnyElement {
        let entry = entry.clone();
        div()
            .id("stash-file-list")
            .role(Role::List)
            .aria_label("Stash 变更文件")
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "stash-files",
                    self.workspace.stashes.files.len(),
                    cx.processor(move |view, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|index| {
                                let file = view.workspace.stashes.files.get(index)?;
                                Some(view.stash_file_row(&entry, file, index, cx))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .min_h_0()
                .px(px(6.))
                .py(px(4.))
                .track_scroll(&self.stash_ui.files_scroll),
            )
            .into_any_element()
    }

    fn stash_file_row(
        &self,
        entry: &StashEntry,
        file: &StashFile,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = stash_path(&file.change);
        let part = part_label(&file.part);
        let selected = self.workspace.stashes.selected_file.as_ref() == Some(file);
        let entry = entry.clone();
        let file = file.clone();
        div()
            .id(("stash-file", index))
            .role(Role::ListItem)
            .aria_label(format!("{part} {path}"))
            .aria_description(file.change.status.clone())
            .aria_selected(selected)
            .tab_index(0)
            .w_full()
            .min_w_0()
            .h(px(25.))
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(6.))
            .rounded(px(4.))
            .when(selected, |row| row.bg(rgb(theme().active)))
            .hover(move |row| {
                row.bg(rgb(if selected {
                    theme().active
                } else {
                    theme().hover
                }))
            })
            .focus_visible(|row| row.bg(rgb(theme().active)))
            .child(icon(Icon::File, theme().muted))
            .child(elide(path).flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(if selected {
                        theme().text
                    } else {
                        theme().subtle
                    }))
                    .child(part),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.dispatch_stash(
                    StashAction::SelectFile {
                        entry: entry.clone(),
                        file: file.clone(),
                    },
                    cx,
                );
            }))
            .into_any_element()
    }

    fn stash_diff_list(&self, patch: Rc<ParsedPatch>) -> AnyElement {
        render_patch_view(
            "stash-patch-lines",
            patch,
            self.diff_side_by_side,
            &self.stash_ui.diff_scroll,
            tr("基线（Base）", "Base"),
            tr("Stash 改动", "Stashed"),
        )
    }

    pub(super) fn open_stash_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stash_can_write() {
            return;
        }
        let Some(snapshot) = self.stash_snapshot().cloned() else {
            return;
        };
        let input = cx.new(|cx| {
            TextField::new(
                tr("Stash 说明（可选）", "Stash message (optional)"),
                String::new(),
                false,
                cx,
            )
        });
        self.open_confirmation(
            Dialog::SaveStash(StashSaveForm {
                snapshot,
                input: input.clone(),
                include_untracked: false,
                keep_index: false,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    fn confirm_stash_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::SaveStash(form))) = &self.overlay else {
            return;
        };
        if !self.stash_dialog_can_write(&form.snapshot) || form.input.read(cx).is_composing() {
            return;
        }
        let action = StashAction::Save {
            snapshot: form.snapshot.clone(),
            options: StashSaveOptions {
                message: form.input.read(cx).text().trim().to_owned(),
                include_untracked: form.include_untracked,
                keep_index: form.keep_index,
            },
        };
        self.close_overlay(window, cx);
        self.dispatch_stash(action, cx);
    }

    pub(super) fn save_stash_dialog(&self, form: &StashSaveForm, cx: &mut Context<Self>) -> Div {
        let enabled = self.stash_dialog_can_write(&form.snapshot);
        stash_dialog_body()
            .key_context("StashForm")
            .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                view.confirm_stash_save(window, cx);
            }))
            .child(dialog_heading(tr("保存 Stash", "Save Stash")))
            .child(review_detail(
                tr("仓库", "Repository"),
                githalo::platform::display_path(&form.snapshot.worktree().root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(
                tr("当前分支", "Current Branch"),
                branch_label(form.snapshot.branch_ref(), form.snapshot.head_oid()),
            ))
            .child(form.input.clone())
            .child(
                stash_option(
                    "stash-untracked",
                    tr("包含未跟踪文件", "Include untracked files"),
                    form.include_untracked,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(Overlay::Dialog(Dialog::SaveStash(form))) = &mut view.overlay {
                        form.include_untracked = !form.include_untracked;
                        cx.notify();
                    }
                })),
            )
            .child(
                stash_option(
                    "stash-keep-index",
                    tr("保留暂存区", "Keep index"),
                    form.keep_index,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Some(Overlay::Dialog(Dialog::SaveStash(form))) = &mut view.overlay {
                        form.keep_index = !form.keep_index;
                        cx.notify();
                    }
                })),
            )
            .child(self.review_buttons(
                "confirm-stash-save",
                tr("保存 Stash", "Save Stash"),
                enabled,
                Self::confirm_stash_save,
                cx,
            ))
    }

    fn open_stash_review(
        &mut self,
        operation: StashOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.stash_can_write() {
            return;
        }
        let (Some(snapshot), Some(entry)) = (
            self.stash_snapshot().cloned(),
            self.workspace.stashes.selected.clone(),
        ) else {
            return;
        };
        let branch_input = (operation == StashOperation::Branch).then(|| {
            let input = cx.new(|cx| {
                TextField::new(
                    tr("新分支名称", "New branch name"),
                    String::new(),
                    false,
                    cx,
                )
            });
            cx.subscribe(&input, |_, _, _: &text_field::Changed, cx| cx.notify())
                .detach();
            input
        });
        self.open_confirmation(
            Dialog::ReviewStash(StashReview {
                snapshot,
                entry,
                operation,
                restore_index: false,
                branch_input: branch_input.clone(),
            }),
            window,
            cx,
        );
        if let Some(input) = branch_input {
            input.focus_handle(cx).focus(window, cx);
        }
    }

    fn confirm_stash_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ReviewStash(review))) = &self.overlay else {
            return;
        };
        if !self.stash_review_can_write(review, cx) {
            return;
        }
        let snapshot = review.snapshot.clone();
        let entry = review.entry.clone();
        let restore_index = review.restore_index;
        let action = match review.operation {
            StashOperation::Apply => StashAction::Restore {
                snapshot,
                entry,
                mode: StashRestoreMode::Apply { restore_index },
            },
            StashOperation::Pop => StashAction::Restore {
                snapshot,
                entry,
                mode: StashRestoreMode::Pop { restore_index },
            },
            StashOperation::Drop => StashAction::Drop { snapshot, entry },
            StashOperation::Branch => {
                let Some(input) = &review.branch_input else {
                    return;
                };
                StashAction::Restore {
                    snapshot,
                    entry,
                    mode: StashRestoreMode::Branch {
                        name: input.read(cx).text().trim().to_owned(),
                    },
                }
            }
        };
        self.close_overlay(window, cx);
        self.dispatch_stash(action, cx);
    }

    pub(super) fn stash_review_dialog(&self, review: &StashReview, cx: &mut Context<Self>) -> Div {
        let description = match review.operation {
            StashOperation::Apply => tr(
                "将改动应用到当前仓库，保留此 Stash 条目。",
                "Apply changes to the working tree and keep this stash entry.",
            ),
            StashOperation::Pop => tr(
                "将改动应用到当前仓库，成功后移除条目。发生冲突时保留条目。",
                "Apply changes and drop this stash if clean; kept if conflicts occur.",
            ),
            StashOperation::Drop => tr(
                "从仓库的 Stash 列表中移除此条目。关联工作树也会看到这项变化。",
                "Remove this entry from the repository stash list (shared across linked worktrees).",
            ),
            StashOperation::Branch => tr(
                "从 Stash 的基点创建并切换分支，恢复改动及暂存状态。成功后移除条目。",
                "Create and switch to a new branch at the stash base, restore changes, and drop the stash.",
            ),
        };
        let enabled = self.stash_review_can_write(review, cx);
        stash_dialog_body()
            .child(dialog_heading(review.title()))
            .child(review_detail(
                tr("仓库", "Repository"),
                githalo::platform::display_path(&review.snapshot.worktree().root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(
                tr("当前分支", "Current Branch"),
                branch_label(review.snapshot.branch_ref(), review.snapshot.head_oid()),
            ))
            .child(review_detail(
                tr("条目", "Entry"),
                stash_selector(&review.entry),
            ))
            .child(review_detail(
                tr("说明", "Message"),
                review.entry.message.clone(),
            ))
            .child(review_detail(
                tr("对象 ID", "Commit"),
                review.entry.oid.clone(),
            ))
            .child(div().text_color(rgb(theme().muted)).child(description))
            .when(
                matches!(
                    review.operation,
                    StashOperation::Apply | StashOperation::Pop
                ),
                |body| {
                    body.child(
                        stash_option(
                            "stash-restore-index",
                            tr("恢复暂存状态", "Restore index state"),
                            review.restore_index,
                        )
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(Overlay::Dialog(Dialog::ReviewStash(review))) =
                                &mut view.overlay
                            {
                                review.restore_index = !review.restore_index;
                                cx.notify();
                            }
                        })),
                    )
                },
            )
            .when_some(review.branch_input.clone(), |body, input| {
                body.key_context("StashForm")
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        view.confirm_stash_review(window, cx);
                    }))
                    .child(review_detail(
                        tr("起点", "Base"),
                        review.entry.base_oid.clone(),
                    ))
                    .child(input)
            })
            .child(self.review_buttons(
                "confirm-stash-review",
                review.title(),
                enabled,
                Self::confirm_stash_review,
                cx,
            ))
    }

    fn stash_dialog_can_write(&self, snapshot: &StashSnapshot) -> bool {
        self.workspace.panel == Panel::Stash
            && Some(snapshot.worktree()) == self.active_worktree()
            && self.stash_can_write()
    }

    fn stash_review_can_write(&self, review: &StashReview, cx: &Context<Self>) -> bool {
        self.stash_dialog_can_write(&review.snapshot)
            && review.branch_input.as_ref().is_none_or(|input| {
                let input = input.read(cx);
                !input.is_composing() && !input.text().trim().is_empty()
            })
    }
}

fn stash_pane_heading() -> Div {
    div()
        .h(px(32.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .px(px(9.))
        .border_b_1()
        .border_color(rgb(theme().border))
}

fn stash_dialog_body() -> Div {
    div().flex().flex_col().gap(px(9.))
}

fn stash_option(id: &'static str, label: &'static str, checked: bool) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::CheckBox)
        .aria_label(label)
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(7.))
        .rounded(px(3.))
        .px(px(4.))
        .py(px(3.))
        .hover(|row| row.bg(rgb(theme().hover)))
        .focus_visible(|row| row.bg(rgb(theme().hover)))
        .child(check_indicator(checked))
        .child(label)
}

fn stash_title(message: &str) -> (&str, &str) {
    for prefix in ["On ", "WIP on "] {
        if let Some((origin, title)) = message
            .strip_prefix(prefix)
            .and_then(|s| s.split_once(": "))
            && !title.trim().is_empty()
        {
            return (title, origin);
        }
    }
    (message, "")
}
fn stash_selector(entry: &StashEntry) -> String {
    format!("stash@{{{}}}", entry.index)
}

fn part_label(part: &StashPart) -> &'static str {
    match part {
        StashPart::Staged => tr("已暂存", "Staged"),
        StashPart::Unstaged => tr("未暂存", "Unstaged"),
        StashPart::Untracked => tr("未跟踪", "Untracked"),
    }
}

fn stash_path(file: &ChangedFile) -> String {
    match &file.previous_path {
        Some(previous) => format!("{} → {}", previous.display(), file.path.display()),
        None => file.path.display().to_string(),
    }
}
