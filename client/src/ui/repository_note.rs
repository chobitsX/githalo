use githalo::i18n::msg;
use githalo::registry::{REPOSITORY_NOTE_LIMIT, RegistryError};
use githalo::tr;
use githalo::worktree::{WorktreeId, WorktreeTarget};
use gpui::{
    Context, Div, Entity, Focusable, FontWeight, Render, Role, SharedString, Window, div,
    prelude::*, px, rems, rgb,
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

/// Only the actual hover allocates a tooltip or lays out the note.
pub(super) struct NoteTooltip(pub(super) SharedString);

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
            .child(
                div()
                    .line_clamp(8)
                    .text_ellipsis()
                    .max_h(rems(8. * 1.12))
                    .child(self.0.clone()),
            )
    }
}
