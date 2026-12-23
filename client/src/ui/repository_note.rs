use std::sync::Arc;

use githalo::i18n::msg;
use githalo::registry::{REPOSITORY_NOTE_LIMIT, RegistryError};
use githalo::tr;
use githalo::worktree::{WorktreeId, WorktreeTarget};
use gpui::{
    App, Bounds, ContentMask, Context, Div, Entity, Focusable, Font, FontWeight, Pixels, Render,
    Role, ShapedLine, SharedString, TextAlign, TruncateFrom, Window, canvas, div, fill, point,
    prelude::*, px, rems, rgb, size,
};

use super::components::*;
use super::overlay::{Dialog, Overlay, dialog_heading};
use super::{Confirm, DesktopView, TextField, text_field};

pub(super) struct NoteDialog {
    target: WorktreeTarget,
    input: Entity<TextField>,
    saving: bool,
    error: Option<SharedString>,
}

impl DesktopView {
    fn note_input(text: String, height: f32, cx: &mut Context<Self>) -> Entity<TextField> {
        let input = cx.new(|cx| {
            let mut field = TextField::multiline(msg::REPOSITORY_NOTE_PLACEHOLDER, cx)
                .with_char_limit(REPOSITORY_NOTE_LIMIT);
            field.restore_text(text, cx);
            field.set_height(Some(px(height)), cx);
            field
        });
        cx.subscribe(&input, |view, field, _: &text_field::LimitReached, cx| {
            view.set_note_error(
                &field,
                Some(RegistryError::NoteTooLong.to_string().into()),
                cx,
            );
        })
        .detach();
        cx.subscribe(&input, |view, field, _: &text_field::Changed, cx| {
            view.set_note_error(&field, None, cx);
        })
        .detach();
        input
    }

    fn set_note_error(
        &mut self,
        field: &Entity<TextField>,
        error: Option<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let current = match &mut self.overlay {
            Some(Overlay::Dialog(Dialog::RepositoryNote(form))) if &form.input == field => {
                &mut form.error
            }
            Some(Overlay::Dialog(Dialog::CloneRepo(form)))
                if form.note_input.as_ref() == Some(field) =>
            {
                &mut form.error
            }
            _ => return,
        };
        if *current != error {
            *current = error;
            cx.notify();
        }
    }

    pub(super) fn clone_note_section(
        input: Option<&Entity<TextField>>,
        cx: &mut Context<Self>,
    ) -> Div {
        if let Some(input) = input {
            return div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(tr!(REPOSITORY_NOTE_TITLE))
                        .child(local_hint()),
                )
                .child(input.clone());
        }
        div().flex().child(
            div()
                .id("clone-add-note")
                .role(Role::Button)
                .tab_index(0)
                .aria_label(tr!(REPOSITORY_NOTE_ADD))
                .flex()
                .items_center()
                .gap(px(3.))
                .text_size(px(12.))
                .text_color(rgb(theme().link))
                .hover(|s| s.underline())
                .child(icon(Icon::Add, theme().link))
                .child(tr!(REPOSITORY_NOTE_ADD))
                .on_click(cx.listener(|view, _, window, cx| {
                    if let Some(Overlay::Dialog(Dialog::CloneRepo(form))) = &mut view.overlay {
                        let input = Self::note_input(String::new(), 66., cx);
                        input.focus_handle(cx).focus(window, cx);
                        form.note_input = Some(input);
                        cx.notify();
                    }
                })),
        )
    }

    pub(super) fn open_repository_note(
        &mut self,
        id: WorktreeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.workspace.repo(id) else {
            self.close_overlay(window, cx);
            return;
        };
        let target = repo.target.clone();
        let text = self
            .workspace
            .repository_note(id)
            .map(|s| s.to_string())
            .unwrap_or_default();
        let input = Self::note_input(text, 116., cx);
        self.open_confirmation(
            Dialog::RepositoryNote(NoteDialog {
                target,
                input: input.clone(),
                saving: false,
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn repository_note_dialog(&self, form: &NoteDialog, cx: &mut Context<Self>) -> Div {
        let path = form.target.root.to_string_lossy().into_owned();
        let existing = self.workspace.repository_note(form.target.id).is_some();
        div()
            .key_context("RepositoryNote")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| view.save_repository_note(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(dialog_heading(tr!(REPOSITORY_NOTE_TITLE)))
                    .child(local_hint()),
            )
            .child(
                elide(super::abbreviate_home_path(&path))
                    .text_ellipsis_start()
                    .id("note-target")
                    .tooltip(tooltip(path))
                    .text_size(px(12.))
                    .text_color(rgb(theme().muted)),
            )
            .child(form.input.clone())
            .when(existing, |el| {
                el.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(tr!(REPOSITORY_NOTE_CLEAR_HINT)),
                )
            })
            .children(
                form.error
                    .clone()
                    .map(|message| div().text_color(rgb(theme().error)).child(message)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button(
                            "dismiss-repository-note",
                            if form.saving {
                                tr!(COMMON_CLOSE)
                            } else {
                                tr!(COMMON_CANCEL)
                            },
                            false,
                        )
                        .on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button(
                            "save-repository-note",
                            if form.saving {
                                tr!(REPOSITORY_NOTE_SAVING)
                            } else {
                                tr!(COMMON_SAVE)
                            },
                            true,
                            !form.saving,
                        )
                        .when(!form.saving, |btn| {
                            btn.on_click(cx.listener(|view, _, window, cx| {
                                view.save_repository_note(window, cx)
                            }))
                        }),
                    ),
            )
    }

    fn save_repository_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::RepositoryNote(form))) = &mut self.overlay else {
            return;
        };
        if form.saving || form.input.read(cx).is_composing() {
            return;
        }
        let field = form.input.clone();
        let draft = field.read(cx).text().to_owned();
        if self
            .workspace
            .repository_note(form.target.id)
            .map_or("", |n| n.as_ref())
            == draft.trim()
        {
            self.close_overlay(window, cx);
            return;
        }
        form.saving = true;
        form.error = None;
        let saved = self
            .workspace
            .save_repository_note(form.target.clone(), draft.clone());
        cx.notify();
        cx.spawn_in(window, async move |weak, cx| {
            let result = saved.recv().await.unwrap_or_else(|_| {
                Err(tr!(WORKSPACE_RUNTIME_REPOSITORY_REGISTRY_UNAVAILABLE).to_owned())
            });
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if let Some(Overlay::Dialog(Dialog::RepositoryNote(current))) =
                        &mut view.overlay
                        && current.input == field
                    {
                        current.saving = false;
                        match result {
                            Ok(())
                                if !field.read(cx).is_composing()
                                    && field.read(cx).text() == draft =>
                            {
                                view.close_overlay(window, cx);
                            }
                            Ok(()) => {}
                            Err(error) => current.error = Some(error.into()),
                        }
                        cx.notify();
                    } else if let Err(error) = result {
                        view.notice = Some(error);
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
}

fn local_hint() -> Div {
    div()
        .text_size(px(11.))
        .text_color(rgb(theme().subtle))
        .child(tr!(REPOSITORY_NOTE_LOCAL))
}

// Retain the original label's flex allocation. The canvas has zero basis,
// so a note can never shrink the branch name or displace a status badge.
pub(super) fn with_inline_note(label: Div, note: Option<&Arc<str>>, sidebar_width: Pixels) -> Div {
    let Some(note) = note.cloned() else {
        return label;
    };
    let slot = canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let rem = window.rem_size();
            let Some((x, width)) = note_column(bounds.left(), bounds.right(), sidebar_width, rem)
            else {
                return;
            };
            let font = window.text_style().font();
            let font_size = rem * 0.71;
            let color = theme().muted;
            // The repository row's ID scopes this cache by group and worktree.
            // Only visible rows retain a shaped line.
            window.with_global_id("repository-note-preview".into(), |id, window| {
                window.with_element_state(id, |cached: Option<NoteLine>, window| {
                    let line = cached
                        .filter(|line| {
                            Arc::ptr_eq(&line.source, &note)
                                && line.width == width
                                && line.font == font
                                && line.color == color
                                && line.text.font_size == font_size
                        })
                        .unwrap_or_else(|| NoteLine::new(note, width, font_size, window, cx));
                    line.paint(x, bounds, window, cx);
                    ((), line)
                })
            });
        },
    )
    .flex_1()
    .min_w_0()
    .h(rems(1.15));
    div()
        .flex()
        .items_center()
        .min_w_0()
        .flex_1()
        .child(label)
        .child(slot)
}

struct NoteLine {
    source: Arc<str>,
    width: Pixels,
    font: Font,
    color: u32,
    text: ShapedLine,
}

impl NoteLine {
    fn new(
        note: Arc<str>,
        width: Pixels,
        font_size: Pixels,
        window: &mut Window,
        cx: &App,
    ) -> Self {
        let text = first_line(&note);
        let mut run = window.text_style().to_run(text.len());
        let font = run.font.clone();
        let color = theme().muted;
        run.color = rgb(color).into();
        let runs = [run];
        let (text, runs) = cx
            .text_system()
            .line_wrapper(font.clone(), font_size)
            .truncate_line(text, width, "…", &runs, TruncateFrom::End);
        Self {
            source: note,
            width,
            font,
            color,
            text: window
                .text_system()
                .shape_line(text, font_size, &runs, None),
        }
    }

    fn paint(&self, x: Pixels, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let rem = window.rem_size();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let divider = Bounds::new(
                point(
                    (x - rem * 0.47).round(),
                    (bounds.center().y - rem * 0.32).round(),
                ),
                size(px(1.), (rem * 0.64).round()),
            );
            window.paint_quad(fill(divider, rgb(theme().border_strong)));
            let _ = self.text.paint(
                point(x, bounds.top()),
                bounds.size.height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }
}

fn first_line(note: &str) -> SharedString {
    let note = note.trim();
    let line = note
        .split(['\r', '\n', '\u{2028}', '\u{2029}'])
        .next()
        .unwrap_or_default();
    let mut text = line.trim_end().replace('\t', " ");
    if line.len() < note.len() && !text.ends_with('…') {
        text.push('…');
    }
    text.into()
}

// Aim for a shared column just past the middle of the sidebar. Move it
// within the free slot for longer names or badges, or hide it altogether.
fn note_column(
    left: Pixels,
    right: Pixels,
    sidebar_width: Pixels,
    rem: Pixels,
) -> Option<(Pixels, Pixels)> {
    let end = (right - rem * 0.25).floor();
    let min_width = (rem * 3.5).ceil();
    let start = (sidebar_width * 0.54)
        .round()
        .min(end - min_width)
        .max((left + rem * 1.1).ceil());
    let width = end - start;
    (width >= min_width).then_some((start, width))
}

/// Only hovering lays out the full name and original multiline note.
pub(super) struct NoteTooltip {
    pub(super) title: Option<SharedString>,
    pub(super) note: Option<SharedString>,
}

impl Render for NoteTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme();
        div()
            .bg(rgb(t.popup))
            .border_1()
            .border_color(rgb(t.border_strong))
            .rounded(px(5.))
            .px(px(9.))
            .py(px(6.))
            .max_w(px(320.))
            .text_size(rems(0.76))
            .line_height(rems(1.12))
            .text_color(rgb(t.text))
            .when_some(self.title.clone(), |tip, title| {
                tip.child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            })
            .when_some(self.note.clone(), |tip, note| {
                tip.child(
                    div()
                        .line_clamp(8)
                        .text_ellipsis()
                        .max_h(rems(8. * 1.12))
                        .child(note),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_keep_one_line_and_signal_more_without_changing_the_original() {
        for (note, expected) in [
            ("开发工具", "开发工具"),
            ("  中文\t目录 \r\nOwner: Lin", "中文 目录…"),
            ("\n  UI 🚀…\nSecond line", "UI 🚀…"),
            ("one\u{2028}two", "one…"),
            ("one\rtwo", "one…"),
            ("  \t\n", ""),
        ] {
            assert_eq!(first_line(note).as_ref(), expected);
        }
    }

    #[test]
    fn notes_align_and_never_borrow_space_from_labels_or_badges() {
        let column = |left, right| note_column(px(left), px(right), px(580.), px(16.));
        assert_eq!(column(155., 542.).unwrap().0, column(230., 441.).unwrap().0);
        assert!(column(295., 342.).is_none());
        for scale in [0.9, 1., 1.1, 1.2, 1.3] {
            let rem = px(16. * scale);
            for left in (120..610).step_by(5) {
                for right in [240., 306., 408., 514.] {
                    let left = px(left as f32);
                    let end = px(right);
                    if let Some((x, width)) = note_column(left, end, px(560.), rem) {
                        assert!(x >= left + rem);
                        assert!(width >= rem * 3.5);
                        assert!(x + width <= end);
                    }
                }
            }
        }
    }
}
