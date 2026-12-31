use super::*;
use githalo::repo_admin::{PushUrlEdit, RemoteEntry};

pub(super) struct AddressEditor {
    entry: RemoteEntry,
    fetch: Entity<TextField>,
    push: Entity<TextField>,
    separate: bool,
}

impl DesktopView {
    fn edit_address(&mut self, entry: RemoteEntry, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay else {
            return;
        };
        let Some(current) = &entry.edit else {
            form.error = Some(tr!(ADDRESS_READ_ONLY).into());
            cx.notify();
            return;
        };
        let fetch = cx.new(|cx| {
            TextField::new(
                if current.fetch.is_none() {
                    msg::ADDRESS_MASKED
                } else {
                    msg::ADDRESS_FETCH
                },
                current.fetch.clone().unwrap_or_default(),
                false,
                cx,
            )
        });
        let push = cx.new(|cx| {
            TextField::new(
                if current.separate && current.push.is_none() {
                    msg::ADDRESS_MASKED
                } else {
                    msg::ADDRESS_PUSH
                },
                current.push.clone().unwrap_or_default(),
                false,
                cx,
            )
        });
        for field in [&fetch, &push] {
            cx.subscribe(field, |_, _, _: &text_field::Changed, cx| cx.notify())
                .detach();
        }
        form.error = None;
        form.editor = Some(Box::new(AddressEditor {
            separate: current.separate,
            entry,
            fetch,
            push,
        }));
        cx.notify();
    }

    pub(in crate::ui) fn cancel_address_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay else {
            return false;
        };
        if form.saving.is_some() {
            return true;
        }
        if let Some(resume) = form.resume.take() {
            let target = form.target.clone();
            if self.active_worktree() != Some(&target) {
                return false;
            }
            self.overlay_focus.focus(window, cx);
            self.resume_push(*resume, target, None, cx);
        } else if form.editor.take().is_some() {
            form.error = None;
            self.overlay_focus.focus(window, cx);
            cx.notify();
        } else {
            return false;
        }
        true
    }

    // Consume only the specific write we issued. A late write cannot open a
    // review in another worktree or resurrect a dismissed dialog.
    pub(in crate::ui) fn sync_remote_editor(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay else {
            return;
        };
        if self.workspace.active_target() != Some(&form.target) {
            return;
        }
        let target = form.target.clone();
        if let Some((serial, name)) = &form.saving {
            let Some(result) = self.workspace.write_result(&target, *serial) else {
                return;
            };
            let name = name.clone();
            form.saving = None;
            if let Err(err) = result {
                form.error = Some(err.clone().into());
                return;
            }
            if let Some(resume) = form.resume.take() {
                self.resume_push(*resume, target, Some(name), cx);
                return;
            }
            form.name_input.update(cx, TextField::reset);
            form.url_input.update(cx, TextField::reset);
            form.editor = None;
            form.error = None;
        }
        if !self.workspace.repo_ops.remotes_loading
            && self.workspace.repo_ops.remotes_error.is_none()
            && let Some(name) = form.preselect.take()
            && let Some((t, rows)) = self.workspace.repo_ops.remotes.as_ref()
            && t == &target
            && let Ok(i) = rows.binary_search_by(|r| r.name.cmp(&name))
        {
            self.edit_address(rows[i].clone(), cx);
        }
    }

    fn save_address(&mut self, cx: &mut Context<Self>) {
        if !self.daily_can_write() || self.workspace.repo_ops.remotes_loading {
            return;
        }
        let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay else {
            return;
        };
        if form.saving.is_some() || self.workspace.active_target() != Some(&form.target) {
            return;
        }
        let target = form.target.clone();
        let (name, action) = if let Some(editor) = &form.editor {
            let Some(original) = &editor.entry.edit else {
                return;
            };
            let fetch = editor.fetch.read(cx);
            let push = editor.push.read(cx);
            if push.is_composing() || fetch.is_composing() {
                return;
            }
            let f = fetch.text().trim();
            let p = push.text().trim();
            if f.is_empty() && original.fetch.is_some()
                || editor.separate
                    && p.is_empty()
                    && (!original.separate || original.push.is_some())
            {
                form.error = Some(tr!(REPO_ENTER_VALID_REMOTE_URL).into());
                cx.notify();
                return;
            }
            let fetch =
                (!f.is_empty() && Some(f) != original.fetch.as_deref()).then(|| f.to_owned());
            let push = if !editor.separate && original.separate {
                PushUrlEdit::FollowFetch
            } else if editor.separate && !p.is_empty() && Some(p) != original.push.as_deref() {
                PushUrlEdit::Replace(p.to_owned())
            } else {
                PushUrlEdit::Keep
            };
            if fetch.is_none() && push == PushUrlEdit::Keep {
                return;
            }
            (
                editor.entry.name.clone(),
                RepoOpAction::EditRemote {
                    target: target.clone(),
                    expected: Box::new(editor.entry.clone()),
                    fetch,
                    push,
                },
            )
        } else {
            if form.name_input.read(cx).is_composing() || form.url_input.read(cx).is_composing() {
                return;
            }
            let name = form.name_input.read(cx).text().trim().to_owned();
            let url = form.url_input.read(cx).text().trim().to_owned();
            if name.is_empty() || url.is_empty() {
                form.error = Some(tr!(SETTINGS_ENTER_BOTH_REMOTE_NAME_URL).into());
                cx.notify();
                return;
            }
            (
                name.clone(),
                RepoOpAction::AddRemote {
                    target: target.clone(),
                    name,
                    url,
                },
            )
        };
        form.error = None;
        self.dispatch_repo_op(action, cx);
        if let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay {
            if self.workspace.writing(target.id)
                && let Some(id) = self.workspace.write_serial(&target)
            {
                form.saving = Some((id, name));
            } else if let Some(error) = &self.workspace.daily.error {
                form.error = Some(error.clone().into())
            }
        }
        cx.notify();
    }

    fn address_footer(&self, form: &RemotesDialog, enabled: bool, cx: &mut Context<Self>) -> Div {
        let submit = if form.editor.is_none() {
            tr!(SETTINGS_ADD_REMOTE)
        } else if form.resume.is_some() {
            tr!(ADDRESS_SAVE_RETURN)
        } else {
            tr!(COMMON_SAVE)
        };
        let close = if form.editor.is_some() || form.resume.is_some() {
            tr!(COMMON_CANCEL)
        } else {
            tr!(COMMON_DONE)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when_some(form.error.clone(), |d, err| {
                d.child(div().text_color(rgb(theme().error)).child(err))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().when(form.saving.is_some(), |b| {
                        b.child(elide(tr!(ADDRESS_SAVE_PENDING)))
                    }))
                    .child(
                        command_button("cancel-address", close, false, form.saving.is_none()).when(
                            form.saving.is_none(),
                            |b| {
                                b.on_click(cx.listener(|v, _, w, cx| {
                                    if !v.cancel_address_edit(w, cx) {
                                        v.close_overlay(w, cx)
                                    }
                                }))
                            },
                        ),
                    )
                    .child(
                        command_button("save-address", submit, true, enabled).when(enabled, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.save_address(cx)))
                        }),
                    ),
            )
    }

    pub(super) fn remote_editor(
        &self,
        form: &RemotesDialog,
        editor: &AddressEditor,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let data = editor.entry.edit.as_ref().expect("editable remote");
        let separate = editor.separate;
        let enabled = form.saving.is_none()
            && self.daily_can_write()
            && !self.workspace.repo_ops.remotes_loading
            && self.active_worktree() == Some(&form.target);
        let changed = separate != data.separate
            || editor.fetch.read(cx).text().trim() != data.fetch.as_deref().unwrap_or_default()
            || separate
                && editor.push.read(cx).text().trim() != data.push.as_deref().unwrap_or_default();
        let change = div()
            .id("use-push-url")
            .role(Role::CheckBox)
            .aria_label(tr!(ADDRESS_SEPARATE))
            .aria_toggled(if separate {
                Toggled::True
            } else {
                Toggled::False
            })
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(7.))
            .py(px(5.))
            .rounded(px(4.))
            .map(|b| Control::row(b, false, enabled))
            .child(checkbox_mark(separate))
            .child(tr!(ADDRESS_SEPARATE))
            .when(enabled, |b| {
                b.on_click(cx.listener(|v, _, w, cx| {
                    if let Some(Overlay::Dialog(Dialog::Remotes(f))) = &mut v.overlay
                        && let Some(edit) = &mut f.editor
                    {
                        edit.separate = !edit.separate;
                        if edit.separate {
                            edit.push.focus_handle(cx).focus(w, cx)
                        } else {
                            v.overlay_focus.focus(w, cx)
                        }
                        cx.notify()
                    }
                }))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_h_0()
            .child(dialog_heading(tr!(ADDRESS_EDIT)))
            .child(
                div()
                    .id("remote-editor-details")
                    .flex()
                    .flex_col()
                    .gap(px(9.))
                    .max_h((height - px(194.)).max(px(95.)))
                    .overflow_y_scroll()
                    .child(review_detail(tr!(COMMON_REMOTE), editor.entry.name.clone()))
                    .child(
                        div()
                            .text_color(rgb(t.muted))
                            .text_size(px(12.))
                            .child(tr!(ADDRESS_SCOPE)),
                    )
                    .child(tr!(ADDRESS_FETCH))
                    .child(editor.fetch.clone())
                    .child(change)
                    .when(separate, |b| b.child(editor.push.clone()))
                    .when(!separate, |b| {
                        b.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(if data.separate { t.warning } else { t.muted }))
                                .child(if data.separate {
                                    tr!(ADDRESS_RESTORE)
                                } else {
                                    tr!(ADDRESS_FOLLOW)
                                }),
                        )
                    }),
            )
            .child(self.address_footer(form, enabled && changed, cx))
    }

    pub(super) fn remote_list(
        &self,
        form: &RemotesDialog,
        height: Pixels,
        remotes: Option<&[RemoteEntry]>,
        writable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        if let Some(name) = &form.preselect
            && self.workspace.repo_ops.remotes_loading
        {
            return div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(dialog_heading(tr!(ADDRESS_EDIT)))
                .child(review_detail(tr!(COMMON_REMOTE), name.clone()))
                .child(
                    div()
                        .h(px(154.))
                        .text_color(rgb(t.muted))
                        .child(tr!(SETTINGS_LOADING_REMOTES_ACTION)),
                )
                .child(self.address_footer(form, false, cx));
        }
        let retry = || {
            let target = form.target.clone();
            text_button("retry-remotes", tr!(COMMON_RETRY), false).on_click(cx.listener(
                move |v, _, _, cx| {
                    v.dispatch_repo_op(
                        RepoOpAction::LoadRemotes {
                            target: target.clone(),
                        },
                        cx,
                    )
                },
            ))
        };
        let list = match remotes {
            Some(rows) if !rows.is_empty() => {
                let n = rows.len();
                let target = form.target.clone();
                uniform_list(
                    "remotes-list",
                    n,
                    cx.processor(move |view, range: Range<usize>, _, cx| {
                        let Some((_, rows)) = view
                            .workspace
                            .repo_ops
                            .remotes
                            .as_ref()
                            .filter(|(t, _)| t == &target)
                        else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|i| {
                                let row = rows.get(i)?;
                                let edit = row.clone();
                                let remove = row.clone();
                                let info = row.clone();
                                let can_edit = writable && edit.edit.is_some();
                                let secondary = if row.multiple {
                                    tr_format!(PushUrlCount, count = row.address_count)
                                } else {
                                    row.push_url.clone()
                                };
                                Some(
                                    div()
                                        .w_full()
                                        .h(px(56.))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .px(px(6.))
                                        .border_b_1()
                                        .border_color(rgb(t.border))
                                        .child(
                                            div()
                                                .id(("remote-summary", i))
                                                .when(can_edit, |d| {
                                                    d.cursor_pointer()
                                                        .hover(|d| d.bg(rgb(t.hover)))
                                                        .on_click(cx.listener(
                                                            move |v, _, _, cx| {
                                                                v.edit_address(info.clone(), cx)
                                                            },
                                                        ))
                                                })
                                                .flex()
                                                .flex_col()
                                                .min_w_0()
                                                .flex_1()
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.))
                                                        .child(icon(Icon::Globe, t.brand_text))
                                                        .child(
                                                            elide(row.name.clone())
                                                                .text_ellipsis_middle()
                                                                .font_weight(FontWeight::MEDIUM),
                                                        ),
                                                )
                                                .child(
                                                    elide(row.fetch_url.clone())
                                                        .id(("remote-fetch", i))
                                                        .text_ellipsis_middle()
                                                        .text_color(rgb(t.muted))
                                                        .text_size(px(11.5))
                                                        .tooltip(tooltip(row.fetch_url.clone())),
                                                )
                                                .when(
                                                    row.multiple || row.push_url != row.fetch_url,
                                                    |d| {
                                                        d.child(
                                                            elide(format!(
                                                                "{} · {secondary}",
                                                                tr!(ADDRESS_PUSH)
                                                            ))
                                                            .id(("remote-push", i))
                                                            .text_ellipsis_middle()
                                                            .text_color(rgb(t.subtle))
                                                            .text_size(px(11.))
                                                            .tooltip(tooltip(secondary)),
                                                        )
                                                    },
                                                ),
                                        )
                                        .child(
                                            command_button(
                                                ("edit-remote", i),
                                                tr!(COMMON_EDIT),
                                                false,
                                                can_edit,
                                            )
                                            .when(!can_edit, |b| {
                                                b.tooltip(tooltip(tr!(ADDRESS_READ_ONLY).into()))
                                            })
                                            .when(
                                                can_edit,
                                                |b| {
                                                    b.on_click(cx.listener(move |v, _, _, cx| {
                                                        v.edit_address(edit.clone(), cx)
                                                    }))
                                                },
                                            ),
                                        )
                                        .child(
                                            danger_button(
                                                ("remove-remote", i),
                                                tr!(SETTINGS_REMOVE),
                                                writable,
                                            )
                                            .when(
                                                writable,
                                                |b| {
                                                    b.on_click(cx.listener(move |v, _, w, cx| {
                                                        if let Some(Overlay::Dialog(
                                                            Dialog::Remotes(form),
                                                        )) = &mut v.overlay
                                                        {
                                                            form.pending_remove =
                                                                Some(remove.clone());
                                                            v.overlay_focus.focus(w, cx);
                                                            cx.notify();
                                                        }
                                                    }))
                                                },
                                            ),
                                        ),
                                )
                            })
                            .collect()
                    }),
                )
                .h((height * 0.3)
                    .clamp(px(56.), px(224.))
                    .min(px(n as f32 * 56.)))
                .w_full()
                .into_any_element()
            }
            Some(_) => div()
                .text_color(rgb(t.muted))
                .child(tr!(SETTINGS_NO_REMOTES_CONFIGURED))
                .into_any_element(),
            None if self.workspace.repo_ops.remotes_loading => div()
                .child(tr!(SETTINGS_LOADING_REMOTES_ACTION))
                .into_any_element(),
            None => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(tr!(SETTINGS_CANNOT_LOAD_REMOTES))
                .child(retry())
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(dialog_heading(tr!(SETTINGS_MANAGE_REMOTES)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&form.target.root)
                    .display()
                    .to_string(),
            ))
            .child(list)
            .when_some(
                self.workspace
                    .repo_ops
                    .remotes_error
                    .as_ref()
                    .filter(|_| remotes.is_some()),
                |d, err| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().text_color(rgb(t.error)).child(err.clone()))
                            .child(retry()),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(form.name_input.clone())
                    .child(form.url_input.clone()),
            )
            .child(self.address_footer(form, writable && remotes.is_some(), cx))
    }
}
