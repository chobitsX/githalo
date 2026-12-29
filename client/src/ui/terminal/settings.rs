use super::*;
use crate::ui::admin::{settings_card, settings_section_label};

fn line() -> Div {
    div().flex().min_w_0().items_center().gap(px(8.))
}
fn divider() -> Div {
    div()
        .border_t_1()
        .border_color(rgb(theme().border))
        .px(px(13.))
        .py(px(10.))
}
fn mode_label(mode: OpenMode) -> &'static str {
    match mode {
        OpenMode::Tab => tr!(TERMINAL_TAB),
        OpenMode::Window => tr!(TERMINAL_WINDOW),
        OpenMode::Native => tr!(TERMINAL_NATIVE),
    }
}

impl DesktopView {
    pub(super) fn wsl_terminal_active(&self) -> bool {
        cfg!(windows)
            && self
                .workspace
                .active_target()
                .is_some_and(|t| githalo::wsl::is_wsl_path(&t.root))
    }

    /// Load just the selected application's icon on first visit. The stable
    /// placeholder reserves the final bounds while disk access is pending.
    pub(in crate::ui) fn sync_terminal_program(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.terminal.preference.path() else {
            return;
        };
        if self
            .terminal
            .program
            .as_ref()
            .is_some_and(|p| p.path == path)
        {
            return;
        }
        if let Some(cached) = self
            .terminal
            .cached()
            .and_then(|apps| apps.into_iter().find(|p| p.path == path))
        {
            self.terminal.program = Some(cached);
            return;
        }
        let path = path.to_owned();
        self.terminal.program = Some(Program {
            path: path.clone(),
            icon: None,
        });
        #[cfg(target_os = "macos")]
        cx.spawn(async move |weak, cx| {
            let p = cx
                .background_executor()
                .spawn(async move { Program::load(std::path::Path::new(&path)) })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if v.terminal.preference.path() == Some(&p.path) && p.icon.is_some() {
                    v.terminal.program = Some(p);
                    cx.notify();
                }
            });
        })
        .detach();
        #[cfg(not(target_os = "macos"))]
        let _ = cx;
    }

    pub(super) fn set_launch_options(
        &mut self,
        path: &str,
        options: LaunchOptions,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.terminal.preference.path() != Some(path) {
            return Err(tr!(TERMINAL_OPTIONS_MISMATCH));
        }
        self.terminal.profiles.set(path, options)?;
        self.terminal.clear_test();
        self.save_preferences();
        cx.notify();
        Ok(())
    }

    fn mode_row(
        &self,
        kind: Launcher,
        options: &LaunchOptions,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let choices = kind.modes();
        let custom = kind == Launcher::Custom;
        let hint = if custom {
            tr!(TERMINAL_ARGS_HINT)
        } else {
            match options.mode {
                OpenMode::Tab => tr!(TERMINAL_TAB_HINT),
                OpenMode::Window => tr!(TERMINAL_WINDOW_HINT),
                OpenMode::Native => tr!(TERMINAL_NATIVE_HINT),
            }
        };
        let compact =
            width < px(680.) || (choices.len() == 3 && (self.ui_scale > 110 || width < px(795.)));
        let selector = if custom {
            let count = options.arguments.len();
            let label = if count == 0 {
                tr!(TERMINAL_ARGS_OPEN).to_owned()
            } else {
                tr_format!(TerminalArgsEdit, count)
            };
            text_button("terminal-args", label, false)
                .on_click(cx.listener(|v, _, w, cx| v.edit_launch_options(w, cx)))
                .into_any_element()
        } else if choices.len() == 1 {
            elide(tr!(TERMINAL_NATIVE))
                .text_color(rgb(t.muted))
                .into_any_element()
        } else {
            diff_toggle_group()
                .children(choices.iter().enumerate().map(|(i, &mode)| {
                    let selected = mode == options.mode;
                    let text = mode_label(mode);
                    diff_toggle_option(("terminal-mode", i), selected, true)
                        .aria_label(text)
                        .h(px(26.))
                        .px(px(if compact { 6. } else { 10. }))
                        .child(elide(text))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if selected {
                                return;
                            }
                            let Some(path) = v.terminal.preference.path().map(str::to_owned) else {
                                return;
                            };
                            if Launcher::for_program(path.as_ref()) != kind {
                                return;
                            }
                            let mut next = v.terminal.profiles.options(&path);
                            next.mode = mode;
                            if let Err(e) = v.set_launch_options(&path, next, cx) {
                                v.terminal.feedback = Some(TestFeedback::Failed(e.into()));
                                cx.notify();
                            }
                        }))
                }))
                .into_any_element()
        };
        divider()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                line()
                    .justify_between()
                    .when(compact && choices.len() > 1, |r| {
                        r.flex_col().items_start().gap(px(5.))
                    })
                    .child(
                        elide(if custom {
                            tr!(TERMINAL_ARGS)
                        } else {
                            tr!(TERMINAL_OPEN_MODE)
                        })
                        .font_weight(FontWeight::MEDIUM),
                    )
                    .child(selector),
            )
            .child(
                div()
                    .text_color(rgb(t.muted))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .child(hint),
            )
    }

    pub(in crate::ui) fn terminal_settings(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let current = self.terminal.preference.path();
        let configured = current.unwrap_or_default();
        let program = self
            .terminal
            .program
            .as_ref()
            .filter(|p| current == Some(&p.path));
        let name = if let Some(p) = program {
            p.label().to_owned()
        } else if current.is_some() {
            tr!(TERMINAL_AUTOMATIC).to_owned()
        } else {
            tr!(TERMINAL_ASK_NEXT).to_owned()
        };
        let path = match current {
            None => tr!(TERMINAL_ASK_HINT),
            Some("") => tr!(TERMINAL_AUTOMATIC),
            Some(path) => path,
        }
        .to_string();
        let wsl = self.wsl_terminal_active();
        let testing = matches!(self.terminal.feedback, Some(TestFeedback::Running));
        let can_test =
            !testing && self.workspace.active_target().is_some() && (current.is_some() || wsl);
        let discovering = matches!(&self.overlay,Some(Overlay::Dialog(Dialog::Terminal(form))) if form.is_settings() && form.show && form.loading());
        let (label, color, tip) = match &self.terminal.feedback {
            _ if discovering => (tr!(TERMINAL_SELECTING), t.muted, None),
            Some(TestFeedback::Running) => (tr!(SETTINGS_TESTING_ACTION), t.muted, None),
            Some(TestFeedback::Started) => (tr!(TERMINAL_STARTED), t.brand_text, None),
            Some(TestFeedback::Failed(m)) => (tr!(TERMINAL_TEST_FAILED), t.error, Some(m.clone())),
            None => (tr!(TERMINAL_ALL_REPOS), t.muted, None),
        };
        let badge = if let Some(icon) = program.and_then(|p| p.icon.clone()) {
            gpui::img(icon)
                .size(px(34.))
                .flex_shrink_0()
                .into_any_element()
        } else {
            line()
                .size(px(34.))
                .flex_shrink_0()
                .rounded(px(8.))
                .bg(rgb(t.brand_bg))
                .justify_center()
                .child(icon_sized(Icon::Terminal, t.brand_text, 20.))
                .into_any_element()
        };
        let top = line()
            .gap(px(11.))
            .px(px(13.))
            .py(px(12.))
            .child(badge)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        line()
                            .child(elide(name).font_weight(FontWeight::SEMIBOLD))
                            .when(width >= px(702.) && current.is_some(), |r| {
                                r.child(pill(
                                    tr!(TERMINAL_DEFAULT_TITLE),
                                    t.chrome,
                                    t.border,
                                    t.muted,
                                ))
                            }),
                    )
                    .child(
                        elide(path.clone())
                            .id("terminal-path")
                            .text_ellipsis_middle()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(rgb(t.muted))
                            .tooltip(tooltip(path)),
                    ),
            )
            .child(
                text_button("terminal-custom", tr!(TERMINAL_CHANGE), false)
                    .on_click(cx.listener(|v, _, w, cx| v.edit_terminal(w, cx))),
            );
        let defaults = LaunchOptions::defaults(configured.as_ref());
        let options = self
            .terminal
            .profiles
            .saved(configured)
            .unwrap_or(&defaults);
        let kind = Launcher::for_program(configured.as_ref());
        let body = settings_card()
            .flex_shrink_0()
            .child(top)
            .when(current.is_some(), |b| {
                b.child(self.mode_row(kind, options, width, cx))
            })
            .when(kind == Launcher::WindowsTerminal, |b| {
                let profile = if options.profile.is_empty() {
                    tr!(TERMINAL_PROFILE_DEFAULT).into()
                } else {
                    options.profile.clone()
                };
                b.child(
                    divider().child(
                        line()
                            .child(elide(tr!(TERMINAL_PROFILE)).font_weight(FontWeight::MEDIUM))
                            .child(
                                elide(profile)
                                    .flex_1()
                                    .text_ellipsis_middle()
                                    .text_color(rgb(t.muted)),
                            )
                            .child(
                                text_button("terminal-profile", tr!(TERMINAL_CHANGE), false)
                                    .on_click(
                                        cx.listener(|v, _, w, cx| v.edit_launch_options(w, cx)),
                                    ),
                            ),
                    ),
                )
            })
            .when(wsl, |b| {
                b.child(
                    divider()
                        .text_color(rgb(t.muted))
                        .text_size(px(12.))
                        .child(tr!(TERMINAL_WSL)),
                )
            })
            .child(
                divider().child(
                    line()
                        .child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(rgb(color)),
                        )
                        .child(
                            elide(label)
                                .id("terminal-test-status")
                                .role(Role::Status)
                                .aria_label(label)
                                .text_size(px(12.))
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(color))
                                .map(|s| {
                                    let message = tip.unwrap_or_else(|| label.to_owned());
                                    s.aria_description(message.clone())
                                        .tooltip(tooltip(message))
                                }),
                        )
                        .child(
                            command_button("terminal-test", tr!(TERMINAL_TEST), false, can_test)
                                .when(can_test, |b| {
                                    b.on_click(cx.listener(|v, _, w, cx| v.test_terminal(w, cx)))
                                }),
                        ),
                ),
            );
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(8.))
            .child(settings_section_label(tr!(TERMINAL_SETTINGS)))
            .child(body)
    }
}
