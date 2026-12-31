//! Live editing is an explicit view of the same pinned document as Files.
//! Drafts are never used as an index patch or a commit preview.
use super::*;
use crate::ui::MainPane;
use crate::ui::code_editor::{Alignment, CodeEditor, ComparePane};
use crate::ui::history::DiffSelectionSide;
use githalo::staging::WorkingEditSource;
use std::time::Duration;

pub(super) struct WorkingEdit {
    source: Arc<ChangeDiff>,
    left: Entity<CodeEditor>,
    right: Entity<CodeEditor>,
    baseline: Arc<String>,
    mapping: Arc<Alignment>,
    requested: u64,
    pending: Option<gpui::Task<()>>,
    saving: bool,
    split: bool,
}

impl WorkingEdit {
    fn apply_alignment(&mut self, cx: &mut Context<DesktopView>) {
        let (a, b) = ComparePane::pair(self.mapping.clone());
        self.left
            .update(cx, |ed, cx| ed.set_comparison(Some(a), cx));
        let pane = if self.split {
            b
        } else {
            b.unified(self.left.clone())
        };
        self.right
            .update(cx, |ed, cx| ed.set_comparison(Some(pane), cx));
    }
}

impl DesktopView {
    pub(in crate::ui) fn rehighlight_edit_baseline(&self, cx: &mut Context<Self>) {
        if let Some(edit) = &self.daily_ui.edit {
            edit.left.update(cx, |editor, cx| editor.rehighlight(cx));
        }
    }

    fn working_view_visible(&self) -> bool {
        matches!(
            self.main_pane(),
            MainPane::Working | MainPane::Fullscreen(FullscreenDiffSource::Working)
        )
    }

    fn current_edit_source(&self, diff: &Arc<ChangeDiff>) -> bool {
        self.working_view_visible()
            && !self.preview_only()
            && self.active_worktree() == Some(&diff.worktree)
            && self.daily_can_write()
            && !self.daily_ui.applying_block
            && !self.workspace.daily.awaiting_validation()
            && !self.workspace.daily.diff_loading
            && !self.workspace.daily.changes_loading
            && diff.can_edit_worktree()
            && self
                .daily_ui
                .patch
                .as_ref()
                .is_some_and(|p| p.patch.encoding_editable())
            && same_arc(self.workspace.daily.diff.as_ref(), Some(diff))
            && self
                .workspace
                .daily
                .selection
                .as_ref()
                .is_some_and(|(side, p)| *side == DiffSide::Unstaged && *p == diff.file.path)
    }

    pub(in crate::ui) fn working_edit_line(
        &self,
        patch: &Rc<ParsedPatch>,
        side: DiffSelectionSide,
        row: usize,
    ) -> Option<(Arc<ChangeDiff>, usize)> {
        let current = self.daily_ui.patch.as_ref()?;
        if !Rc::ptr_eq(patch, &current.patch) || !self.current_edit_source(&current.diff) {
            return None;
        }
        Some((current.diff.clone(), patch.worktree_line(side, row)?))
    }

    pub(in crate::ui) fn start_working_edit(
        &mut self,
        diff: Arc<ChangeDiff>,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.current_edit_source(&diff) || self.daily_ui.edit.is_some() {
            return;
        }
        let top = crate::ui::history::first_visible_diff_row(&self.daily_ui.patch_scroll);
        let explicit_line = line.is_some();
        let line = line
            .or_else(|| {
                self.daily_ui
                    .patch
                    .as_ref()?
                    .patch
                    .change_line_at(top, self.diff_side_by_side)
            })
            .unwrap_or(1);
        let source = diff.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let request = source.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let source = WorkingEditSource::prepare(request)?;
                    let (before, after) = source.texts();
                    let map = Arc::new(Alignment::compare(before, after));
                    Ok::<_, String>((source, map))
                })
                .await;
            let _ = weak.update_in(cx, |view, w, cx| {
                if !view
                    .daily_ui
                    .opening
                    .as_ref()
                    .is_some_and(|(d, _)| Arc::ptr_eq(d, &source))
                {
                    return;
                }
                view.daily_ui.opening = None;
                cx.notify();
                if !view.current_edit_source(&source) || view.overlay.is_some() {
                    return;
                }
                let opened = result.and_then(|(loaded, map)| {
                    let index = view.workspace.install_working_edit(loaded)?;
                    view.sync_file_viewer(None, cx);
                    view.ensure_project_file_editors(w, cx);
                    let right = view
                        .active_code_editor()
                        .filter(|ed| {
                            !ed.read(cx).is_read_only() && ed.read(cx).path() == source.file.path
                        })
                        .ok_or(tr!(WORKING_EDIT_UNSUPPORTED))?;
                    let baseline = Arc::new(index.text.clone());
                    let left = cx.new(|cx| {
                        CodeEditor::from_prepared(
                            source.file.path.clone(),
                            index,
                            1,
                            None,
                            true,
                            cx,
                        )
                    });
                    let dirty = right.read(cx).is_dirty();
                    let map = if dirty {
                        Arc::new(Alignment::default())
                    } else {
                        map
                    };
                    view.retain_active_tab();
                    view.daily_ui.selected_hunks.clear();
                    view.daily_ui.local_undo_stack.clear();
                    view.daily_ui.local_undo_target = None;
                    view.file_viewer_ui.find_bar_open = false;
                    view.file_viewer_ui.goto_bar_open = false;
                    let mut edit = WorkingEdit {
                        source,
                        left,
                        requested: if dirty {
                            0
                        } else {
                            right.read(cx).text_version()
                        },
                        right,
                        baseline,
                        mapping: map,
                        pending: None,
                        saving: false,
                        split: view.diff_side_by_side,
                    };
                    edit.apply_alignment(cx);
                    if !dirty || explicit_line {
                        edit.right.update(cx, |ed, cx| ed.compare_goto(line, w, cx));
                    }
                    edit.right.focus_handle(cx).focus(w, cx);
                    view.daily_ui.edit = Some(edit);
                    Ok(())
                });
                if let Err(content) = opened {
                    view.open_confirmation(
                        Dialog::ErrorDetail {
                            title: tr!(WORKING_EDIT_START).into(),
                            content,
                        },
                        w,
                        cx,
                    );
                }
            });
        });
        self.daily_ui.opening = Some((diff, task));
        cx.notify();
    }

    /// The render hook checks only identity and a scalar text version. Clone
    /// the bounded buffer once after typing settles, never per keystroke.
    pub(in crate::ui) fn sync_working_edit(&mut self, cx: &mut Context<Self>) {
        if let Some((diff, _)) = &self.daily_ui.opening
            && !self.current_edit_source(diff)
        {
            self.daily_ui.opening = None;
        }
        let Some(edit) = &self.daily_ui.edit else {
            return;
        };
        if !self.working_view_visible()
            || self.active_worktree() != Some(&edit.source.worktree)
            || self.active_code_editor().as_ref() != Some(&edit.right)
            || edit.right.read(cx).path() != edit.source.file.path
            || !self
                .workspace
                .daily
                .selection
                .as_ref()
                .is_some_and(|(side, p)| *side == DiffSide::Unstaged && *p == edit.source.file.path)
        {
            self.detach_working_edit(cx);
            return;
        }
        let edit = self.daily_ui.edit.as_mut().unwrap();
        if edit.split != self.diff_side_by_side {
            edit.split = self.diff_side_by_side;
            edit.apply_alignment(cx);
        }
        let version = edit.right.read(cx).text_version();
        if version == edit.requested {
            return;
        }
        edit.requested = version;
        let baseline = edit.baseline.clone();
        let right = edit.right.downgrade();
        let executor = cx.background_executor().clone();
        edit.pending = Some(cx.spawn(async move |view, cx| {
            executor.timer(Duration::from_millis(90)).await;
            let Some(text) = right
                .read_with(cx, |ed, _| {
                    (ed.text_version() == version).then(|| {
                        (ed.text().len() <= githalo::project_files::MAX_PREVIEW_BYTES
                            && ed.line_count() <= 50_000)
                            .then(|| ed.text().to_owned())
                    })
                })
                .ok()
                .flatten()
            else {
                return;
            };
            let base = baseline.clone();
            let mapping = executor
                .spawn(async move {
                    Arc::new(text.map_or_else(Alignment::paused, |s| Alignment::compare(&base, &s)))
                })
                .await;
            let _ = view.update(cx, |v, cx| {
                let Some(state) = v.daily_ui.edit.as_mut() else {
                    return;
                };
                if !Arc::ptr_eq(&state.baseline, &baseline)
                    || state.right.read(cx).text_version() != version
                {
                    return;
                }
                state.mapping = mapping;
                state.apply_alignment(cx);
                state.pending = None;
                cx.notify();
            });
        }));
    }

    fn detach_working_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.daily_ui.edit.take() {
            edit.right.update(cx, |ed, cx| ed.set_comparison(None, cx));
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.goto_bar_open = false;
        }
    }

    pub(in crate::ui) fn dismiss_working_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.daily_ui.opening.take().is_some() {
            cx.notify();
            return true;
        }
        let Some(edit) = &self.daily_ui.edit else {
            return false;
        };
        let line = edit.right.read(cx).cursor_line_col().0;
        if self.dismiss_editor_bars(window, cx) {
            return true;
        }
        self.detach_working_edit(cx);
        self.scroll_fullscreen_working_diff_to_line(line);
        self.focus.focus(window, cx);
        cx.notify();
        true
    }

    pub(in crate::ui) fn save_diff_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.working_view_visible() {
            return false;
        }
        let Some(edit) = self.daily_ui.edit.as_ref() else {
            // The file tab backing a draft may be hidden behind another
            // working diff. Save must never write that unrelated editor.
            return true;
        };
        if edit.saving
            || self.active_worktree() != Some(&edit.source.worktree)
            || !self.daily_can_write()
        {
            return true;
        }
        let Some(save) = edit.right.read(cx).pending_save() else {
            return true;
        };
        let source = edit.source.clone();
        let reply = self.workspace.save_working_edit(source.clone(), save);
        self.daily_ui.edit.as_mut().unwrap().saving = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let Ok(result) = reply.recv().await else {
                return;
            };
            let _ = view.update_in(cx, |v, window, cx| {
                if let Some(e) = &mut v.daily_ui.edit
                    && Arc::ptr_eq(&e.source, &source)
                {
                    e.saving = false;
                }
                if let Err(content) = result
                    && v.active_worktree() == Some(&source.worktree)
                    && v.overlay.is_none()
                {
                    v.show_editor_save_error(content, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        true
    }

    fn step_edit_change(&self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.daily_ui.edit else {
            return;
        };
        let changes = &edit.mapping.changes;
        if changes.is_empty() || edit.pending.is_some() {
            return;
        }
        let line = edit.right.read(cx).cursor_line_col().0;
        let idx = if next {
            changes.partition_point(|&x| x <= line) % changes.len()
        } else {
            changes
                .partition_point(|&x| x < line)
                .checked_sub(1)
                .unwrap_or(changes.len() - 1)
        };
        edit.right
            .update(cx, |ed, cx| ed.compare_goto(changes[idx], window, cx));
        edit.right.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn working_edit_button(
        &self,
        patch: &WorkingPatch,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !patch.diff.can_edit_worktree()
            || !patch.patch.encoding_editable()
            || (patch.patch.diff_blocks.is_empty()
                && !patch.diff.text.is_empty()
                && !patch.diff.ignore_whitespace)
        {
            return div().into_any_element();
        }
        let diff = patch.diff.clone();
        let dirty = self.file_viewer_ui.is_dirty(&diff.file.path, cx);
        let opening = self.daily_ui.opening.is_some();
        let label = if opening {
            tr!(WORKING_EDIT_LOADING)
        } else if dirty {
            tr!(WORKING_EDIT_RESUME)
        } else {
            tr!(COMMON_EDIT)
        };
        let ready = self.current_edit_source(&diff) && !opening;
        let button = if compact && !dirty && !opening {
            command_button("working-edit", "", false, ready)
                .h(px(25.))
                .px(px(6.))
                .child(icon(Icon::Pencil, theme().brand_text))
                .aria_label(label)
        } else {
            icon_text_button("working-edit", Icon::Pencil, label, false, ready)
                .h(px(25.))
                .px(px(8.))
        };
        button
            .tooltip(tooltip(
                if dirty {
                    tr!(WORKING_EDIT_PREVIEW)
                } else {
                    tr!(WORKING_EDIT_TIP)
                }
                .into(),
            ))
            .when(ready, |b| {
                b.on_click(
                    cx.listener(move |v, _, w, cx| v.start_working_edit(diff.clone(), None, w, cx)),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_working_edit(
        &self,
        width: Pixels,
        full: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let edit = self.daily_ui.edit.as_ref().expect("editing");
        let editor = edit.right.read(cx);
        let dirty = editor.is_dirty();
        let (line, column) = editor.cursor_line_col();
        let path = edit.source.file.path.to_string_lossy().into_owned();
        let can_save = dirty && !edit.saving && self.daily_can_write();
        let t = theme();
        let scale = self.ui_scale as f32 / 100.;
        let wide = width >= px(640. * scale);
        let has_base = !matches!(
            edit.source.file.kind,
            ChangeKind::Untracked | ChangeKind::Added
        );
        let split = edit.split && has_base;
        let compact_draft = split && !wide && dirty;
        let label = if edit.saving {
            tr!(WORKING_EDIT_SAVING)
        } else {
            tr!(COMMON_SAVE)
        };
        let name = elide(path.clone())
            .id("working-edit-name")
            .flex_1()
            .text_size(rems(0.81))
            .text_ellipsis_middle()
            .font_weight(FontWeight::MEDIUM)
            .tooltip(tooltip(path));
        let bar = if full {
            self.titlebar_shell(cx)
                .gap(px(7.))
                .border_b_1()
                .border_color(rgb(t.border))
        } else {
            div()
                .flex()
                .h(rems(2.55))
                .flex_shrink_0()
                .px(px(10.))
                .items_center()
                .gap(px(7.))
                .bg(rgb(t.card))
                .border_b_1()
                .border_color(rgb(t.border))
        };
        let back = text_button("working-edit-back", tr!(WORKING_EDIT_BACK), false)
            .h(px(25.))
            .tooltip(tooltip(format!("{}  Esc", tr!(WORKING_EDIT_BACK))))
            .on_click(cx.listener(|v, _, w, cx| {
                v.dismiss_editor_bars(w, cx);
                v.dismiss_working_edit(w, cx);
            }));
        let bar = bar
            .child(back)
            .child(if full {
                self.fullscreen_drag_region().child(name).into_any_element()
            } else {
                name.into_any_element()
            })
            .when(wide, |b| {
                b.child(
                    elide(tr_format!(WorkingEditPosition, line, column))
                        .text_size(px(11.))
                        .text_color(rgb(t.subtle)),
                )
            })
            .when(has_base, |b| {
                let tip = if split {
                    tr!(COMMON_SWITCH_UNIFIED_DIFF)
                } else {
                    tr!(COMMON_SWITCH_SPLIT_DIFF)
                };
                b.child(
                    text_button(
                        "working-edit-layout",
                        if split {
                            tr!(COMMON_SPLIT)
                        } else {
                            tr!(COMMON_UNIFIED_CHANGE)
                        },
                        false,
                    )
                    .tooltip(tooltip(tip.to_owned()))
                    .aria_description(tip)
                    .h(px(24.))
                    .px(px(7.))
                    .text_size(px(11.))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.set_diff_side_by_side(!split, cx);
                        if let Some(edit) = &v.daily_ui.edit {
                            edit.right.focus_handle(cx).focus(w, cx);
                        }
                    })),
                )
            })
            .child(
                command_button("working-edit-save", label, true, can_save)
                    .h(px(26.))
                    .px(px(11.))
                    .tooltip(tooltip(format!(
                        "{}  {}S",
                        tr!(COMMON_SAVE),
                        primary_key!()
                    )))
                    .when(can_save, |b| {
                        b.on_click(cx.listener(|v, _, w, cx| {
                            v.save_diff_editor(w, cx);
                        }))
                    }),
            )
            .when(full, |b| {
                b.child(
                    icon_button(
                        "working-edit-restore",
                        Icon::Minimize,
                        tr!(WORKING_EDIT_EXIT_FULL),
                    )
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.exit_fullscreen_diff(w, cx);
                        if let Some(edit) = &v.daily_ui.edit {
                            edit.right.focus_handle(cx).focus(w, cx);
                        }
                    })),
                )
            })
            .when(!full, |b| {
                b.child(
                    icon_button(
                        "working-edit-expand",
                        Icon::Maximize,
                        tr!(COMMON_FULLSCREEN_FULL_FILE_DIFF),
                    )
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.enter_fullscreen_diff(
                            FullscreenDiffSource::Working,
                            v.workspace.daily.diff_full_context,
                            None,
                            w,
                            cx,
                        );
                        if let Some(edit) = &v.daily_ui.edit {
                            edit.right.focus_handle(cx).focus(w, cx);
                        }
                    })),
                )
            });
        let nav = |next: bool, cx: &mut Context<Self>| {
            let (id, glyph, tip) = if next {
                (
                    "working-edit-next",
                    Icon::ChevronDown,
                    tr!(COMMON_NEXT_DIFFERENCE),
                )
            } else {
                (
                    "working-edit-prev",
                    Icon::ChevronUp,
                    tr!(COMMON_PREVIOUS_DIFFERENCE),
                )
            };
            let can_jump = edit.pending.is_none() && !edit.mapping.changes.is_empty();
            available_icon_button(id, glyph, tip, can_jump)
                .size(px(22.))
                .when(can_jump, |b| {
                    b.cursor_pointer()
                        .on_click(cx.listener(move |v, _, w, cx| v.step_edit_change(next, w, cx)))
                })
        };
        let title = |label: &'static str| {
            elide(label)
                .text_size(rems(0.74))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(t.muted))
        };
        let subtitle = if matches!(
            edit.source.file.kind,
            ChangeKind::Untracked | ChangeKind::Added
        ) {
            tr!(WORKING_EDIT_NEW)
        } else {
            tr!(WORKING_EDIT_LOCAL)
        };
        let headings = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(rems(2.))
            .border_b_1()
            .border_color(rgb(t.border))
            .when(split, |b| {
                b.child(
                    div()
                        .id("working-edit-baseline")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .tooltip(tooltip(tr!(WORKING_EDIT_SNAPSHOT).into()))
                        .child(icon(Icon::HistoryClock, t.muted))
                        .child(title(tr!(WORKING_EDIT_INDEX)))
                        .child(div().flex_1())
                        .child(
                            elide(format!("−{}", edit.mapping.removed))
                                .text_color(rgb(t.diff_removed_fg))
                                .text_size(px(12.)),
                        ),
                )
                .child(div().h_full().w(px(1.)).bg(rgb(t.border)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(9.))
                    .gap(px(6.))
                    .when(!compact_draft, |b| {
                        b.child(icon(Icon::Pencil, t.brand_text))
                    })
                    .when(compact_draft, |b| {
                        b.child(
                            div()
                                .id("working-edit-dirty-dot")
                                .role(Role::Status)
                                .aria_label(tr!(WORKING_EDIT_DRAFT))
                                .tooltip(tooltip(tr!(WORKING_EDIT_DRAFT).into()))
                                .flex_shrink_0()
                                .size(px(8.))
                                .rounded(px(4.))
                                .bg(rgb(t.warning)),
                        )
                    })
                    .child(title(subtitle))
                    .when(has_base && !split, |b| {
                        b.child(
                            elide(tr!(WORKING_EDIT_RED_READ_ONLY))
                                .text_size(px(11.))
                                .text_color(rgb(t.subtle)),
                        )
                    })
                    .when(dirty && !compact_draft, |b| {
                        b.child(
                            elide(tr!(WORKING_EDIT_DRAFT))
                                .text_color(rgb(t.warning))
                                .text_size(px(11.)),
                        )
                    })
                    .child(div().flex_1())
                    .when(!split, |b| {
                        b.child(
                            elide(format!("−{}", edit.mapping.removed))
                                .text_color(rgb(t.diff_removed_fg))
                                .text_size(px(12.)),
                        )
                    })
                    .child(
                        elide(format!("+{}", edit.mapping.added))
                            .flex_shrink_0()
                            .text_color(rgb(t.diff_added_fg))
                            .text_size(px(12.)),
                    )
                    .child(nav(false, cx))
                    .child(nav(true, cx)),
            );
        let (find, goto) = self.editor_search_bars(Some(edit.right.clone()), true, false, cx);
        let content = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when(split, |b| {
                b.child(
                    div()
                        .id("working-edit-left")
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .child(edit.left.clone()),
                )
                .child(div().h_full().w(px(1.)).bg(rgb(t.border)))
            })
            .child(
                div()
                    .id("working-edit-right")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .child(edit.right.clone()),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(rgb(t.panel))
            .child(bar)
            .children(find)
            .children(goto)
            .child(headings)
            .when(edit.mapping.paused, |b| {
                b.child(
                    div()
                        .px(px(10.))
                        .py(px(5.))
                        .bg(rgb(t.card))
                        .text_color(rgb(t.warning))
                        .text_size(px(12.))
                        .child(tr!(WORKING_EDIT_PAUSED)),
                )
            })
            .child(content)
    }
}
