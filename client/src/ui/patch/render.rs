use super::*;
pub(super) fn line() -> Div {
    div().flex().items_center().min_w_0().gap(px(8.))
}
pub(super) fn panel() -> Div {
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .min_w_0()
        .border_1()
        .border_color(rgb(theme().border))
        .rounded(px(7.))
        .overflow_hidden()
}
pub(super) fn repo_name(target: &WorktreeTarget) -> String {
    target
        .root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
pub(super) fn close(cx: &mut Context<DesktopView>) -> Control {
    icon_button("patch-close", Icon::Close, tr!(COMMON_CLOSE))
        .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx)))
}
fn strip() -> Div {
    line()
        .px(px(10.))
        .h(px(34.))
        .flex_shrink_0()
        .bg(rgb(theme().chrome))
        .border_b_1()
        .border_color(rgb(theme().border))
}
fn details(data: &Review, at: Selection, can_toggle: bool, cx: &mut Context<DesktopView>) -> Div {
    let t = theme();
    let m = &data.messages()[at.message];
    let title = if data.is_mail() {
        m.title.clone()
    } else {
        tr!(PATCH_PLAIN).to_owned()
    };
    let body = &m.body[..m.body.floor_char_boundary(m.body.len().min(4096))];
    let tip = format!("{}\n{}\n{}\n{}", title, m.author, m.date, body);
    let controls = line().gap(px(3.)).when(data.messages().len() > 1, |r| {
        r.children([false, true].into_iter().map(|forward| {
            let enabled = if forward {
                at.message + 1 < data.messages().len()
            } else {
                at.message > 0
            };
            let (icon, tip) = if forward {
                (Icon::ChevronRight, tr!(PATCH_NEXT))
            } else {
                (Icon::ChevronLeft, tr!(PATCH_PREVIOUS))
            };
            available_icon_button(("patch-nav", usize::from(forward)), icon, tip, enabled)
                .size(px(23.))
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |v, _, _, cx| v.move_patch_commit(forward, cx)))
                })
        }))
    });
    line()
        .min_h(px(50.))
        .bg(rgb(t.card))
        .px(px(11.))
        .py(px(7.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(t.border))
        .when(data.is_mail(), |r| {
            r.child(pill(
                format!("{} / {}", at.message + 1, data.messages().len()),
                t.brand_bg,
                t.brand_border,
                t.brand_text,
            ))
        })
        .child(
            div()
                .id("patch-metadata")
                .tooltip(tooltip(tip))
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    elide(title.lines().next().unwrap_or("").to_owned())
                        .font_weight(FontWeight::MEDIUM),
                )
                .child(
                    elide(if data.is_mail() {
                        format!("{}  ·  {}", m.author, m.date)
                    } else {
                        tr!(PATCH_PLAIN_INFO).into()
                    })
                    .text_size(px(12.))
                    .text_color(rgb(t.muted)),
                ),
        )
        .when_some(m.literal_text, |row, literal| {
            let action = if literal {
                tr!(PATCH_READ_AS_MAIL)
            } else {
                tr!(PATCH_READ_AS_TEXT)
            };
            row.child(
                command_button("patch-read-as", action, false, can_toggle)
                    .tooltip(tooltip(tr!(PATCH_AMBIGUOUS_TEXT).to_owned()))
                    .when(can_toggle, |b| {
                        b.on_click(cx.listener(move |v, _, w, cx| v.toggle_patch_text(at, w, cx)))
                    }),
            )
        })
        .child(
            elide(tr_format!(CommonFiles, count = m.files.len()))
                .flex_shrink_0()
                .text_size(px(12.))
                .text_color(rgb(t.muted)),
        )
        .child(controls)
}
impl Import {
    fn files(&self, data: &Arc<Review>, cx: &mut Context<DesktopView>) -> Div {
        let t = theme();
        let len = self.rows.len();
        let rows = self.rows.clone();
        let selected = self.selected;
        let review = data.clone();
        let owner = self.work.0.clone();
        let list = uniform_list(
            "patch-import-list",
            len,
            cx.processor(move |_, range: Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let row = rows[i];
                        let msg = &review.messages()[row.message];
                        let change = &msg.files[row.file];
                        let path = change.path.display().to_string();
                        let name = change
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        let parent = change
                            .path
                            .parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .map(|p| p.display().to_string());
                        let tip = if review.is_mail() {
                            format!("{}\n{}", msg.title, path)
                        } else {
                            path.clone()
                        };
                        let token = owner.clone();
                        let entry = line()
                            .id(("patch-import-file", i))
                            .aria_label(tip.clone())
                            .role(Role::ListItem)
                            .aria_selected(i == selected)
                            .w_full()
                            .h(px(44.))
                            .px(px(8.))
                            .gap(px(6.))
                            .tooltip(tooltip(tip))
                            .when(i == selected, |r| r.bg(rgb(t.active)))
                            .when(review.messages().len() > 1, |r| {
                                r.child(
                                    elide(format!("{:02}", row.message + 1))
                                        .text_size(px(11.))
                                        .text_color(rgb(t.brand_text)),
                                )
                            })
                            .child(file_type_icon(&change.path))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        elide(name)
                                            .text_ellipsis_middle()
                                            .font_weight(FontWeight::MEDIUM),
                                    )
                                    .when_some(parent, |r, p| {
                                        r.child(
                                            elide(p)
                                                .text_size(px(11.))
                                                .text_ellipsis_middle()
                                                .text_color(rgb(t.muted)),
                                        )
                                    }),
                            )
                            .when_some(change.added, |r, n| {
                                r.child(
                                    elide(format!("+{n}"))
                                        .text_size(px(11.))
                                        .text_color(rgb(t.success)),
                                )
                            })
                            .when_some(change.removed, |r, n| {
                                r.child(
                                    elide(format!("−{n}"))
                                        .text_size(px(11.))
                                        .text_color(rgb(t.error)),
                                )
                            });
                        Control::row(entry, selected == i, true).on_click(cx.listener(
                            move |v, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::ImportPatch(f))) =
                                    &mut v.overlay
                                    && f.work.owns(&token)
                                {
                                    f.select(i, cx);
                                }
                            },
                        ))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .w_full()
        .h_full()
        .flex_1()
        .min_w_0();
        panel()
            .child(
                strip().child(icon(Icon::Folder, t.muted)).child(
                    elide(tr_format!(PatchFiles, count = len)).font_weight(FontWeight::MEDIUM),
                ),
            )
            .child(with_vertical_scrollbar(
                list,
                &self.scroll,
                &self.scrollbar,
                "patch-import-scroll",
            ))
    }
}

impl DesktopView {
    pub(in crate::ui) fn patch_keys(
        &mut self,
        e: &gpui::KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.keystroke.modifiers.modified() {
            return;
        }
        if matches!(e.keystroke.key.as_str(), "left" | "right") {
            self.move_patch_commit(e.keystroke.key == "right", cx);
            cx.stop_propagation();
            return;
        }
        if let Some(Overlay::Dialog(Dialog::ImportPatch(f))) = &mut self.overlay {
            let row = match e.keystroke.key.as_str() {
                "up" => f.selected.saturating_sub(1),
                "down" => f.selected + 1,
                _ => return,
            };
            f.select(row, cx);
            cx.stop_propagation();
        }
    }

    pub(in crate::ui) fn import_patch_dialog(
        &self,
        f: &Import,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let result = f
            .submitted
            .and_then(|n| self.workspace.write_result(&f.target, n));
        let stale = f.submitted.is_some() && f.submitted != self.workspace.write_serial(&f.target);
        let block = if stale {
            Some(tr!(PATCH_REVIEW_REQUIRED))
        } else if f.submitted.is_none() {
            self.patch_blocker(&f.target, f.dirty)
        } else {
            None
        };
        let ready = f.checked && block.is_none() && f.pending.is_none();
        let (badge, bg, fg) = if let Some(outcome) = result {
            if outcome.is_ok() {
                (tr!(PATCH_APPLIED_OK), t.brand_bg, t.brand_text)
            } else {
                (tr!(PATCH_NOT_APPLIED), t.danger_bg, t.error)
            }
        } else if f.submitted.is_some() && !stale {
            (tr!(PATCH_APPLYING), t.chrome, t.muted)
        } else if f.error.is_some() || block.is_some() {
            (tr!(PATCH_BLOCKED), t.warn_bg, t.warning)
        } else if f.checked {
            (tr!(PATCH_CLEAN), t.brand_bg, t.brand_text)
        } else if f.review.is_some() {
            (tr!(PATCH_CHECKING), t.chrome, t.muted)
        } else {
            (tr!(PATCH_READING), t.chrome, t.muted)
        };
        let header = line()
            .child(icon(Icon::DownloadTray, t.brand_text))
            .child(dialog_heading(tr!(PATCH_IMPORT_TITLE)))
            .child(
                elide(f.source.clone())
                    .flex_1()
                    .text_ellipsis_middle()
                    .text_size(px(12.))
                    .text_color(rgb(t.muted))
                    .id("patch-source")
                    .tooltip(tooltip(f.source.clone())),
            )
            .child(pill(badge, bg, bg, fg))
            .child(close(cx));
        let mut target = line()
            .child(elide(tr!(PATCH_TARGET)).text_color(rgb(t.muted)))
            .child(icon(Icon::RepoBook, t.muted))
            .child(
                elide(repo_name(&f.target))
                    .max_w(width * 0.37)
                    .font_weight(FontWeight::MEDIUM),
            );
        let mut message = String::new();
        let mut action = tr!(PATCH_IMPORT_TITLE).to_owned();
        let error = f
            .error
            .clone()
            .or_else(|| block.map(str::to_owned))
            .or_else(|| result.and_then(|r| r.as_ref().err()).cloned());
        let pane_height = (height - px(278.)).clamp(px(110.), px(468.));
        let list_height = if error.is_some() {
            (pane_height - px(52.)).max(px(70.))
        } else {
            pane_height
        };
        let mut body = div().flex().flex_col().min_h_0().gap(px(10.));
        if let Some(data) = &f.review {
            let count = data.messages().len();
            if data.is_mail() {
                message = tr_format!(PatchWillCommit, count);
                action = tr_format!(PatchCommitAction, count);
            } else {
                message = tr!(PATCH_WILL_EDIT).into();
                action = tr!(PATCH_WORKTREE_ACTION).into();
            }
            target = target
                .child(
                    pill(data.branch(), t.accent_bg, t.accent_border, t.link)
                        .max_w(width * 0.30)
                        .truncate()
                        .text_ellipsis_middle()
                        .id("patch-branch")
                        .tooltip(tooltip(data.branch())),
                )
                .when_some(data.head(), |r, id| {
                    r.child(elide(id[..8].to_owned()).text_color(rgb(t.muted)))
                });
            let at = f.shown.as_ref().map(|s| s.0).unwrap_or(f.rows[f.selected]);
            let path = data.messages()[at.message].files[at.file]
                .path
                .display()
                .to_string();
            let side = (width * 0.26).clamp(px(202.), px(304.));
            let diff_w = (width - side - px(12.)).max(px(120.));
            let bar = strip()
                .child(
                    elide(path.clone())
                        .flex_1()
                        .id("patch-diff-name")
                        .tooltip(tooltip(path))
                        .text_ellipsis_middle(),
                )
                .when(f.pending.is_some() && diff_w >= px(570.), |r| {
                    r.child(
                        elide(tr!(SETTINGS_LOADING_DIFF_ACTION))
                            .text_color(rgb(t.muted))
                            .text_size(px(11.)),
                    )
                })
                .when(
                    diff_w >= px(462.) && matches!(f.shown, Some((_, Preview::Diff(_)))),
                    |r| {
                        r.child(self.diff_mode_toggle_for(
                            "patch-diff-mode",
                            self.split_for_width(diff_w),
                            true,
                            cx,
                        ))
                    },
                );
            let content = match &f.shown {
                Some((_, Preview::Diff(diff))) => diff.render(
                    self,
                    "patch-preview-lines",
                    diff_w,
                    (tr!(IMAGE_DIFF_BEFORE), tr!(IMAGE_DIFF_AFTER)),
                    cx,
                ),
                Some((_, Preview::Binary)) => empty(tr!(PATCH_BINARY_HINT)).into_any_element(),
                Some((_, Preview::Large)) => empty(tr!(PATCH_LARGE)).into_any_element(),
                None => empty(tr!(SETTINGS_LOADING_DIFF_ACTION)).into_any_element(),
            };
            let can_toggle = !f.refreshing && f.submitted.is_none() && f.pending.is_none();
            body = body.child(details(data, at, can_toggle, cx)).child(
                line()
                    .items_stretch()
                    .gap(px(10.))
                    .h(list_height)
                    .min_h_0()
                    .child(f.files(data, cx).w(side).flex_shrink_0())
                    .child(panel().flex_1().child(bar).child(content)),
            );
        } else {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(list_height + px(67.))
                    .rounded(px(7.))
                    .bg(rgb(t.card))
                    .child(
                        elide(if f.error.is_some() {
                            tr!(PATCH_INVALID)
                        } else {
                            tr!(PATCH_WAITING)
                        })
                        .text_color(rgb(t.muted)),
                    ),
            );
        }
        target = target.child(
            elide(f.target.root.display().to_string())
                .flex_1()
                .text_color(rgb(t.subtle))
                .text_size(px(11.5))
                .text_ellipsis_middle()
                .id("patch-path")
                .tooltip(tooltip(f.target.root.display().to_string())),
        );
        if let Some(Ok(done)) = result {
            message = done.clone();
        } else if f.submitted.is_some() {
            message = if error.is_none() {
                tr!(PATCH_APPLYING).to_owned()
            } else {
                String::new()
            };
        }
        let footer = line()
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(t.border))
            .pt(px(10.))
            .child(
                elide(message.clone())
                    .id("patch-delivery")
                    .tooltip(tooltip(message))
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(t.muted)),
            )
            .child(
                text_button(
                    "patch-cancel",
                    if f.submitted.is_some() {
                        tr!(COMMON_CLOSE)
                    } else {
                        tr!(COMMON_CANCEL)
                    },
                    false,
                )
                .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
            )
            .when(f.review.is_some() && f.submitted.is_none(), |r| {
                r.child(
                    command_button("patch-confirm", action, true, ready).when(ready, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| v.confirm_patch(cx)))
                    }),
                )
            });
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(10.))
            .child(header)
            .child(target)
            .child(body)
            .when_some(error, |b, e| {
                let target = f.target.clone();
                let files = f.paths.clone();
                b.child(
                    line()
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .bg(rgb(t.warn_bg))
                        .px(px(10.))
                        .py(px(6.))
                        .child(
                            elide(e.lines().next().unwrap_or("").to_owned())
                                .flex_1()
                                .text_color(rgb(t.warning))
                                .id("patch-diagnostic")
                                .tooltip(tooltip(e)),
                        )
                        .when(f.submitted.is_none(), |r| {
                            r.child(
                                text_button("patch-check", tr!(PATCH_RECHECK), false).on_click(
                                    cx.listener(move |v, _, w, cx| {
                                        v.open_patch(target.clone(), files.clone(), w, cx)
                                    }),
                                ),
                            )
                        }),
                )
            })
            .child(footer)
    }
}
