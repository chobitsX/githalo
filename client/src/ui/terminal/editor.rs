//! Drafts live in the modal entity. Typing does not write preferences, start
//! processes or change the program used by any normal terminal entry point.
use super::*;
use githalo::i18n::msg;
use gpui::{ScrollHandle, WeakEntity};
use terminal::{Argument, MAX_ARG_CHARS, MAX_ARGS, MAX_PROFILE_CHARS};

enum Field {
    Value(Entity<TextField>),
    Directory,
}
pub(in crate::ui) struct Editor {
    owner: WeakEntity<DesktopView>,
    program: String,
    kind: Launcher,
    directory: Option<String>,
    fields: Vec<Field>,
    scroll: ScrollHandle,
    error: Option<String>,
}

impl DesktopView {
    pub(super) fn edit_launch_options(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(program) = self.terminal.preference.path().map(str::to_owned) else {
            return;
        };
        let kind = Launcher::for_program(program.as_ref());
        if !matches!(kind, Launcher::WindowsTerminal | Launcher::Custom) {
            return;
        }
        self.terminal.clear_test();
        let options = self.terminal.profiles.options(&program);
        let owner = cx.weak_entity();
        let directory = self
            .workspace
            .active_target()
            .map(|t| t.root.display().to_string());
        let editor = cx.new(|cx| {
            let mut e = Editor {
                owner,
                program,
                kind,
                directory,
                fields: Vec::new(),
                scroll: ScrollHandle::new(),
                error: None,
            };
            if e.profile() {
                e.fields.push(e.field(options.profile, cx));
            } else if options.arguments.is_empty() {
                e.fields.push(e.field(String::new(), cx));
            } else {
                for arg in options.arguments {
                    e.fields.push(match arg {
                        Argument::Directory => Field::Directory,
                        Argument::Literal(text) => e.field(text, cx),
                    });
                }
            }
            e
        });
        self.open_confirmation(Dialog::TerminalOptions(editor.clone()), w, cx);
        editor.update(cx, |e, cx| e.focus(0, w, cx));
    }
}

impl Editor {
    fn profile(&self) -> bool {
        self.kind == Launcher::WindowsTerminal
    }
    pub(in crate::ui) fn title(&self) -> &'static str {
        if self.profile() {
            tr!(TERMINAL_PROFILE_TITLE)
        } else {
            tr!(TERMINAL_ARGS)
        }
    }
    fn field(&self, value: String, cx: &mut Context<Self>) -> Field {
        let profile = self.profile();
        let field = cx.new(|cx| {
            let (hint, max) = if profile {
                (msg::TERMINAL_PROFILE_NAME, MAX_PROFILE_CHARS)
            } else {
                (msg::TERMINAL_ARG_VALUE, MAX_ARG_CHARS)
            };
            TextField::new(hint, value, false, cx).with_char_limit(max)
        });
        cx.subscribe(&field, |v, _, _: &text_field::Changed, cx| {
            v.error = None;
            cx.notify()
        })
        .detach();
        cx.subscribe(&field, move |v, _, _: &text_field::LimitReached, cx| {
            v.error = Some(
                if profile {
                    tr!(TERMINAL_PROFILE_INVALID)
                } else {
                    tr!(TERMINAL_ARGS_LONG)
                }
                .to_owned(),
            );
            cx.notify()
        })
        .detach();
        Field::Value(field)
    }
    fn focus(&self, index: usize, w: &mut Window, cx: &mut App) {
        if let Some(Field::Value(field)) = self.fields.get(index) {
            field.focus_handle(cx).focus(w, cx)
        }
    }
    fn draft(&self, cx: &App) -> LaunchOptions {
        let mut draft = LaunchOptions::defaults(self.program.as_ref());
        for field in &self.fields {
            match field {
                Field::Directory => draft.arguments.push(Argument::Directory),
                Field::Value(input) if self.profile() => {
                    draft.profile = input.read(cx).text().to_owned()
                }
                Field::Value(input) => draft
                    .arguments
                    .push(Argument::Literal(input.read(cx).text().to_owned())),
            }
        }
        draft
    }
    fn insert(&mut self, directory: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.fields.len() >= MAX_ARGS || self.profile() || directory && self.has_directory() {
            return;
        }
        let field = if directory {
            Field::Directory
        } else {
            self.field(String::new(), cx)
        };
        if directory
            && matches!(self.fields.last(),Some(Field::Value(input)) if input.read(cx).text().is_empty())
        {
            self.fields.pop();
        }
        self.fields.push(field);
        let last = self.fields.len() - 1;
        self.focus(last, w, cx);
        self.scroll.scroll_to_item(last);
        self.error = None;
        cx.notify();
    }
    fn has_directory(&self) -> bool {
        self.fields.iter().any(|f| matches!(f, Field::Directory))
    }
    fn set_profile(&mut self, profile: &str, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(Field::Value(input)) = self.fields.first() {
            input.update(cx, |f, cx| f.set_text(profile.into(), cx));
            self.focus(0, w, cx);
        }
    }
    fn dismiss(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity();
        let options = save.then(|| self.draft(cx));
        let _ = self.owner.update(cx, |view, cx| {
            let Some(Overlay::Dialog(Dialog::TerminalOptions(active))) = &view.overlay else {
                return;
            };
            if active != &me {
                return;
            }
            if let Some(options) = options
                && let Err(error) = view.set_launch_options(&self.program, options, cx)
            {
                self.error = Some(error.into());
                return;
            }
            view.close_overlay(w, cx);
        });
        cx.notify();
    }

    fn profile_body(&self, o: &LaunchOptions, cx: &mut Context<Self>) -> Div {
        let Field::Value(field) = &self.fields[0] else {
            unreachable!()
        };
        column()
            .child(note(tr!(TERMINAL_PROFILE_HELP)))
            .child(
                div().flex().flex_wrap().gap(px(6.)).children(
                    ["", "PowerShell", "Command Prompt"]
                        .into_iter()
                        .enumerate()
                        .map(|(index, key)| {
                            let text = if key.is_empty() {
                                tr!(TERMINAL_PROFILE_DEFAULT)
                            } else {
                                key
                            };
                            diff_toggle_option(
                                ("terminal-profile-choice", index),
                                o.profile == key,
                                true,
                            )
                            .aria_label(text)
                            .child(text)
                            .on_click(cx.listener(move |v, _, w, cx| v.set_profile(key, w, cx)))
                        }),
                ),
            )
            .child(field.clone())
    }

    fn parameters(&self, o: &LaunchOptions, window: &Window, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let can_add = self.fields.len() < MAX_ARGS;
        let can_dir = can_add && !self.has_directory();
        // Keep both the edit controls and the error slot stationary while typing.
        let window_rows = if window.viewport_size().height >= px(510.) {
            4
        } else {
            2
        };
        let row_h = text_field::single_line_height(window).ceil().max(px(32.));
        let gap = (px(38.) - row_h).max(px(3.));
        let table_height = row_h * window_rows as f32 + gap * (window_rows - 1) as f32;
        let rows = column()
            .id("terminal-argument-fields")
            .track_scroll(&self.scroll)
            .gap(gap)
            .h(table_height)
            .flex_shrink_0()
            .overflow_y_scroll()
            .children(self.fields.iter().enumerate().map(|(i, field)| {
                let value = match field {
                    Field::Value(input) => input.clone().into_any_element(),
                    Field::Directory => line()
                        .h(px(28.))
                        .rounded(px(5.))
                        .px(px(9.))
                        .bg(rgb(t.brand_bg))
                        .text_color(rgb(t.brand_text))
                        .child(icon(Icon::Folder, t.brand_text))
                        .child(tr!(TERMINAL_ARGS_DIRECTORY))
                        .into_any_element(),
                };
                line()
                    .h(row_h)
                    .flex_shrink_0()
                    .child(
                        div()
                            .w(px(20.))
                            .text_size(px(12.))
                            .text_color(rgb(t.muted))
                            .text_right()
                            .child((i + 1).to_string()),
                    )
                    .child(div().flex_1().min_w_0().child(value))
                    .child(
                        icon_button(
                            ("terminal-remove", i),
                            Icon::Close,
                            &tr_format!(TerminalArgRemove, index = i + 1),
                        )
                        .size(px(24.))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if i < v.fields.len() {
                                v.fields.remove(i);
                                v.error = None;
                                v.focus(i.min(v.fields.len().saturating_sub(1)), w, cx);
                                cx.notify()
                            }
                        })),
                    )
            }));
        let preview = o.arguments.iter().enumerate().map(|(i, arg)| {
            let (value, color) = match arg {
                Argument::Directory => (
                    self.directory
                        .clone()
                        .unwrap_or_else(|| tr!(TERMINAL_ARGS_DIRECTORY).to_string()),
                    t.brand_text,
                ),
                Argument::Literal(text) if text.is_empty() => {
                    (tr!(TERMINAL_ARG_VALUE).to_owned(), t.subtle)
                }
                Argument::Literal(text) => (format!("{text:?}"), t.text),
            };
            elide(value.clone())
                .id(("terminal-argv", i))
                .line_height(px(16.))
                .max_w_full()
                .text_ellipsis_middle()
                .py(px(2.))
                .px(px(6.))
                .bg(rgb(t.panel))
                .rounded(px(4.))
                .text_color(rgb(color))
                .tooltip(tooltip(value))
        });
        column()
            .child(note(tr!(TERMINAL_ARGS_HELP)))
            .child(rows)
            .child(
                line()
                    .flex_wrap()
                    .child(
                        icon_text_button(
                            "terminal-add-arg",
                            Icon::Add,
                            tr!(TERMINAL_ARGS_ADD),
                            false,
                            can_add,
                        )
                        .when(can_add, |b| {
                            b.on_click(cx.listener(|v, _, w, cx| v.insert(false, w, cx)))
                        }),
                    )
                    .child(
                        icon_text_button(
                            "terminal-add-dir",
                            Icon::Folder,
                            tr!(TERMINAL_ARGS_INSERT),
                            false,
                            can_dir,
                        )
                        .when(can_dir, |b| {
                            b.on_click(cx.listener(|v, _, w, cx| v.insert(true, w, cx)))
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .rounded(px(7.))
                    .bg(rgb(t.chrome))
                    .p(px(10.))
                    .child(
                        line()
                            .child(
                                elide(tr!(TERMINAL_ARGS_PREVIEW))
                                    .font_weight(FontWeight::MEDIUM)
                                    .flex_shrink_0(),
                            )
                            .child(
                                elide(self.program.clone())
                                    .id("terminal-edit-program")
                                    .flex_1()
                                    .text_ellipsis_middle()
                                    .text_color(rgb(t.muted))
                                    .text_size(px(12.))
                                    .tooltip(tooltip(self.program.clone())),
                            ),
                    )
                    .child(
                        div()
                            .id("terminal-preview-args")
                            .h(px(48.))
                            .overflow_y_scroll()
                            .child(
                                line()
                                    .gap(px(5.))
                                    .flex_wrap()
                                    .font_family(crate::ui::history::mono_font())
                                    .text_size(px(12.))
                                    .children(preview),
                            )
                            .when(o.arguments.is_empty(), |b| {
                                b.child(note(tr!(TERMINAL_ARGS_HINT)))
                            }),
                    ),
            )
    }
}

fn line() -> Div {
    div().flex().min_w_0().items_center().gap(px(8.))
}
fn column() -> Div {
    div().flex().flex_col().min_w_0().gap(px(10.))
}
fn note(text: &'static str) -> Div {
    div()
        .text_color(rgb(theme().muted))
        .text_size(px(12.))
        .line_height(px(18.))
        .child(text)
}

impl Render for Editor {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme();
        let height = w.viewport_size().height;
        let o = self.draft(cx);
        let error = self
            .error
            .clone()
            .or_else(|| o.validate(self.kind).err().map(str::to_owned));
        let valid = error.is_none()
            && self
                .fields
                .iter()
                .all(|f| !matches!(f,Field::Value(field) if field.read(cx).is_composing()));
        let untouched = matches!(o.arguments.as_slice(),[Argument::Literal(value)] if value.is_empty())
            && self.error.is_none();
        let color = if error.is_some() && !untouched {
            t.error
        } else {
            t.muted
        };
        let message = error.filter(|_| !untouched).unwrap_or_else(|| {
            if self.profile() {
                String::new()
            } else {
                tr!(TERMINAL_ARGS_WARNING).into()
            }
        });
        let header = line()
            .flex_shrink_0()
            .px(px(16.))
            .pt(px(12.))
            .justify_between()
            .child(dialog_heading(self.title()))
            .child(
                icon_button("terminal-edit-close", Icon::Close, tr!(COMMON_CLOSE))
                    .on_click(cx.listener(|v, _, w, cx| v.dismiss(false, w, cx))),
            );
        let body = div()
            .id("terminal-edit-body")
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.))
            .py(px(12.))
            .child(if self.profile() {
                self.profile_body(&o, cx)
            } else {
                self.parameters(&o, w, cx)
            });
        let footer = line()
            .px(px(16.))
            .py(px(12.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(t.border))
            .child(
                text_button("terminal-options-reset", tr!(TERMINAL_ARGS_RESTORE), false).on_click(
                    cx.listener(|v, _, w, cx| {
                        if v.profile() {
                            v.set_profile("", w, cx)
                        } else {
                            v.fields.clear();
                            v.scroll = ScrollHandle::new();
                        }
                        v.error = None;
                        cx.notify();
                    }),
                ),
            )
            .child(div().flex_1())
            .child(
                text_button("terminal-options-cancel", tr!(COMMON_CANCEL), false)
                    .on_click(cx.listener(|v, _, w, cx| v.dismiss(false, w, cx))),
            )
            .child(
                command_button("terminal-options-save", tr!(COMMON_SAVE), true, valid)
                    .when(valid, |b| {
                        b.on_click(cx.listener(|v, _, w, cx| v.dismiss(true, w, cx)))
                    }),
            );
        column()
            .gap(px(0.))
            .min_h_0()
            .max_h(height - px(36.))
            .child(header)
            .child(body)
            .child(
                div().px(px(16.)).h(px(26.)).flex_shrink_0().child(
                    elide(message.clone())
                        .id("terminal-args-note")
                        .text_size(px(12.))
                        .text_color(rgb(color))
                        .tooltip(tooltip(message)),
                ),
            )
            .child(footer)
    }
}
