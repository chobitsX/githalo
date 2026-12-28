use super::*;

impl Picker {
    pub(in crate::ui) fn title(&self) -> &'static str {
        match self.purpose {
            Purpose::Settings => tr!(TERMINAL_DEFAULT_TITLE),
            _ if self.unavailable => tr!(TERMINAL_REPLACE_TITLE),
            _ => tr!(TERMINAL_PICK_TITLE),
        }
    }
    pub(super) fn move_selection(&mut self, down: bool) {
        if self.busy || self.programs.is_empty() {
            return;
        }
        let n = self.programs.len();
        self.selected = if down {
            (self.selected + 1) % n
        } else {
            (self.selected + n - 1) % n
        };
        self.error = None;
    }
}

impl DesktopView {
    pub(in crate::ui) fn terminal_key(
        &mut self,
        e: &gpui::KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.keystroke.modifiers.modified() || self.path_prompt_open {
            return;
        }
        match e.keystroke.key.as_str() {
            "up" | "down" => {
                if let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut self.overlay {
                    form.move_selection(e.keystroke.key == "down");
                    form.reveal();
                    self.overlay_focus.focus(w, cx);
                    cx.notify();
                }
            }
            "enter" if self.overlay_focus.is_focused(w) => self.confirm_terminal(true, w, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(in crate::ui) fn terminal_picker(
        &self,
        form: &Picker,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let settings = form.is_settings();
        let available = !form.busy && !self.path_prompt_open && !form.programs.is_empty();
        let dir = form.directory.as_ref();
        let title = div()
            .flex()
            .items_center()
            .justify_between()
            .child(overlay::dialog_heading(form.title()))
            .child(
                icon_button("terminal-close", Icon::Close, tr!(COMMON_CLOSE))
                    .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
            );
        let mut contents = div()
            .id("terminal-options")
            .track_scroll(&form.scroll)
            .min_h_0()
            .max_h((height - px(220.)).max(px(105.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(1.));
        if form.programs.is_empty() {
            contents = contents.child(
                div()
                    .py(px(12.))
                    .text_color(rgb(t.muted))
                    .child(tr!(TERMINAL_SELECTING)),
            );
        }
        if form.unavailable {
            contents = contents.child(
                div()
                    .p(px(8.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .bg(rgb(t.warn_bg))
                    .text_color(rgb(t.warning))
                    .flex_shrink_0()
                    .child(tr!(TERMINAL_UNAVAILABLE)),
            );
        }
        for (index, program) in form.programs.iter().enumerate() {
            let selected = form.selected == index;
            let row = div()
                .id(("pick-terminal", index))
                .role(Role::RadioButton)
                .aria_label(program.label().to_owned())
                .aria_selected(selected)
                .flex()
                .items_center()
                .flex_shrink_0()
                .gap(px(10.))
                .h(px(49.))
                .px(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(if selected { t.brand } else { t.border }))
                .bg(rgb(if selected { t.brand_bg } else { t.panel }))
                .when(!program.path.is_empty(), |r| {
                    r.tooltip(tooltip(program.path.clone()))
                })
                .when(available, |r| {
                    r.cursor_pointer()
                        .when(!selected, |r| r.hover(|s| s.bg(rgb(t.hover))))
                        .on_click(cx.listener(move |view, _, w, cx| {
                            if let Some(Overlay::Dialog(Dialog::Terminal(form))) = &mut view.overlay
                                && !form.busy
                                && index < form.programs.len()
                            {
                                form.selected = index;
                                form.error = None;
                                view.overlay_focus.focus(w, cx);
                                cx.notify();
                            }
                        }))
                })
                .child(if let Some(icon) = &program.icon {
                    gpui::img(icon.clone())
                        .size(px(33.))
                        .flex_shrink_0()
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(33.))
                        .rounded(px(7.))
                        .bg(rgb(t.chrome))
                        .child(icon_sized(Icon::Terminal, t.brand_text, 21.))
                        .into_any_element()
                })
                .child(
                    elide(program.label().to_owned())
                        .font_weight(FontWeight::MEDIUM)
                        .text_size(px(13.5)),
                )
                .when(program.path.is_empty(), |r| {
                    r.child(pill(tr!(TERMINAL_BUILT_IN), t.card, t.border, t.muted))
                })
                .when(
                    self.terminal.preference.path() == Some(program.path.as_str()),
                    |r| {
                        r.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(t.muted))
                                .child(tr!(TERMINAL_SAVED)),
                        )
                    },
                )
                .child(div().flex_1())
                .child(
                    div()
                        .size(px(15.))
                        .rounded_full()
                        .bg(rgb(t.panel))
                        .border_color(rgb(if selected { t.brand } else { t.border_strong }))
                        .when(selected, |r| r.border_4())
                        .when(!selected, |r| r.border_1()),
                );
            contents = contents.child(row);
        }
        let confirm = if form.busy {
            tr!(TERMINAL_OPENING)
        } else if settings {
            tr!(COMMON_SAVE)
        } else {
            tr!(TERMINAL_SAVE_OPEN)
        };
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(7.))
            .flex_wrap()
            .child(
                command_button(
                    "terminal-once",
                    if settings {
                        tr!(TERMINAL_ASK_NEXT)
                    } else {
                        tr!(TERMINAL_OPEN_ONCE)
                    },
                    false,
                    available,
                )
                .when(available, |b| {
                    b.on_click(cx.listener(|v, _, w, cx| v.confirm_terminal(false, w, cx)))
                }),
            )
            .child(div().flex_1())
            .child(
                text_button("terminal-cancel", tr!(COMMON_CANCEL), false)
                    .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
            )
            .child(
                command_button("terminal-confirm", confirm, true, available).when(available, |b| {
                    b.on_click(cx.listener(|v, _, w, cx| v.confirm_terminal(true, w, cx)))
                }),
            );
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(11.))
            .child(title)
            .when_some(dir, |r, path| {
                let text = abbreviate_home_path(&path.to_string_lossy());
                r.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_color(rgb(t.muted))
                        .text_size(px(12.))
                        .child(icon(Icon::Folder, t.muted))
                        .child(
                            elide(text)
                                .flex_1()
                                .text_ellipsis_middle()
                                .id("terminal-dir")
                                .tooltip(tooltip(path.to_string_lossy().into_owned())),
                        ),
                )
            })
            .child(contents)
            .when_some(form.error.as_ref(), |d, error| {
                d.child(
                    elide(tr!(TERMINAL_TRY_AGAIN))
                        .id("terminal-picker-error")
                        .text_size(px(12.))
                        .text_color(rgb(t.error))
                        .tooltip(tooltip(error.clone())),
                )
            })
            .when(!form.programs.is_empty(), |d| {
                d.child(
                    div().flex().child(
                        command_button("choose-terminal", tr!(TERMINAL_OTHER), false, available)
                            .when(available, |b| {
                                b.on_click(cx.listener(|v, _, _, cx| v.browse_terminal(cx)))
                            }),
                    ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(rgb(t.muted))
                        .child(if settings {
                            tr!(TERMINAL_HELP)
                        } else {
                            tr!(TERMINAL_PICK_HINT)
                        }),
                )
            })
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .pt(px(12.))
                    .child(buttons),
            )
    }
}
