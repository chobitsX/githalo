//! Portable app data is a deliberate copy or a switch, never an autosaved
//! preference. Paths are probed only after a user action.
use super::*;
use crate::ui::updater_ui::AppUpdateState;
use githalo::profile::{self, Location, Problem, Profile, Stage, Target, Transfer};

#[derive(Default)]
pub(in crate::ui) struct DataForm {
    token: Arc<()>,
    choice: Option<Location>,
    target: Option<Target>,
    error: Option<Problem>,
    checking: bool,
    existing_only: bool,
    review: bool,
    trusted: bool,
    transfer: Option<Transfer>,
}

fn mode(location: &Location) -> &'static str {
    match location {
        Location::System => tr!(DATA_SYS),
        Location::Beside => tr!(DATA_BESIDE),
        Location::Custom(_) => tr!(DATA_CUSTOM),
    }
}

pub(in crate::ui) fn caption(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(theme().muted))
        .child(text.into())
}

pub(in crate::ui) fn path_line(id: &'static str, path: &Path) -> impl IntoElement {
    let display = githalo::platform::display_path(path)
        .to_string_lossy()
        .into_owned();
    let raw = display.clone();
    div()
        .id(id)
        .role(Role::Button)
        .tab_index(0)
        .aria_label(display.clone())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(5.))
        .min_w_0()
        .rounded(px(4.))
        .text_size(px(12.))
        .text_color(rgb(theme().muted))
        .hover(|s| s.bg(rgb(theme().hover)))
        .focus_visible(|s| s.bg(rgb(theme().active)))
        .child(elide(display.clone()).flex_1())
        .child(icon_sized(Icon::Copy, theme().subtle, 12.))
        .tooltip(tooltip(display))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(raw.clone())))
}

pub(in crate::ui) fn summary_card(target: &Target) -> Div {
    let mut card = settings_card()
        .p(px(13.))
        .gap(px(5.))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(tr!(DATA_FOUND)),
        )
        .child(path_line("data-result-path", &target.root));
    if let Some(s) = &target.existing {
        card = card.child(caption(tr_format!(
            DataCount,
            repos = s.repositories,
            groups = s.groups
        )));
        if let Some(at) = s.modified {
            let time = chrono::DateTime::<chrono::Local>::from(at)
                .format("%Y-%m-%d %H:%M")
                .to_string();
            card = card.child(caption(tr_format!(DataModified, time)));
        }
    }
    card
}

pub(in crate::ui) fn trust_button(checked: bool) -> Control {
    div()
        .id("data-trust")
        .role(Role::Button)
        .tab_index(0)
        .aria_selected(checked)
        .aria_label(tr!(DATA_TRUST))
        .flex()
        .items_center()
        .gap(px(7.))
        .py(px(4.))
        .rounded(px(5.))
        .map(Control::tool)
        .child(checkbox_mark(checked))
        .child(caption(tr!(DATA_TRUST)))
}

impl DesktopView {
    pub(in crate::ui) fn data_switching(&self) -> bool {
        self.data_form
            .as_ref()
            .is_some_and(|f| f.transfer.is_some())
    }

    pub(in crate::ui) fn dismiss_data_form(&mut self, cx: &mut Context<Self>) {
        if let Some(tx) = self.data_form.as_ref().and_then(|f| f.transfer.as_ref()) {
            tx.cancel();
        } else if let Some(f) = &mut self.data_form
            && f.review
        {
            f.review = false;
            f.trusted = false;
            f.error = None;
        } else {
            self.data_form = None;
        }
        cx.notify();
    }

    pub(in crate::ui) fn recover_from_welcome(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings_section = SettingsSection::Workspace;
        self.open_settings_dialog(w, cx);
        self.data_form = Some(DataForm::default());
        self.pick_data(true, cx);
    }

    fn manage_data(&mut self, cx: &mut Context<Self>) {
        let Some(p) = profile::active() else {
            return;
        };
        self.data_form = Some(DataForm::default());
        if p.location != Location::Beside && !p.paths.on_system_drive(&Location::Beside) {
            self.inspect_data(Location::Beside, false, cx);
        }
        cx.notify();
    }

    fn pick_data(&mut self, existing: bool, cx: &mut Context<Self>) {
        let Some(form) = &self.data_form else {
            return;
        };
        if self.path_prompt_open || form.transfer.is_some() {
            return;
        }
        let token = Arc::downgrade(&form.token);
        self.path_prompt_open = true;
        self.suppress_activation_reload(Duration::from_secs(2));
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!(DATA_CHOOSE_DIALOG).into()),
        });
        cx.spawn(async move |view, cx| {
            let result = prompt.await;
            let _ = view.update(cx, |v, cx| {
                v.path_prompt_open = false;
                v.suppress_activation_reload(Duration::from_millis(1500));
                if token.strong_count() == 0 {
                    return;
                }
                if let Ok(Ok(Some(paths))) = result
                    && let Some(root) = paths.into_iter().next()
                {
                    v.inspect_data(Location::Custom(root), existing, cx);
                }
            });
        })
        .detach();
    }

    fn inspect_data(&mut self, location: Location, existing: bool, cx: &mut Context<Self>) {
        let (Some(p), Some(form)) = (profile::active(), &mut self.data_form) else {
            return;
        };
        if form.transfer.is_some() {
            return;
        }
        *form = DataForm {
            choice: Some(location.clone()),
            existing_only: existing,
            checking: true,
            ..Default::default()
        };
        let token = Arc::downgrade(&form.token);
        cx.notify();
        let check = cx
            .background_executor()
            .spawn(async move { p.inspect(location, existing) });
        cx.spawn(async move |view, cx| {
            let result = check.await;
            let _ = view.update(cx, |v, cx| {
                if token.strong_count() == 0 {
                    return;
                }
                if let Some(form) = &mut v.data_form {
                    form.checking = false;
                    match result {
                        Ok(target) => {
                            form.review = existing && target.existing.is_some();
                            form.target = Some(target);
                        }
                        Err(error) => form.error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn data_conflict(&self, cx: &gpui::App) -> bool {
        self.workspace.profile_busy()
            || self.portraits.changing_local_pictures()
            || self.file_viewer_ui.has_dirty_editors(cx)
            || self.has_unsaved_commit(cx)
            || self.proxy_settings_applying
            || matches!(self.app_update, AppUpdateState::Downloading { .. })
    }

    fn start_transfer(&mut self, cx: &mut Context<Self>) {
        let blocked = self.data_conflict(cx);
        let Some(form) = &mut self.data_form else {
            return;
        };
        let Some(target) = form.target.clone() else {
            return;
        };
        if form.transfer.is_some() {
            return;
        }
        if target.existing.is_some() && !form.review {
            form.review = true;
            form.trusted = false;
            cx.notify();
            return;
        }
        if target.existing.is_some() && !form.trusted {
            return;
        }
        if blocked {
            form.error = Some(Problem::Conflict);
            cx.notify();
            return;
        }
        let transfer = Transfer::default();
        form.transfer = Some(transfer.clone());
        form.error = None;
        let token = Arc::downgrade(&form.token);
        self.workspace.set_auto_fetch_activity(false, false);
        let (done, saved) = async_channel::bounded(1);
        self.save_preferences_with_completion(Some(done));
        cx.notify();
        // Poll only the phase flag, and notify only when it changes.
        let watch = transfer.clone();
        cx.spawn(async move |view, cx| {
            let mut previous = Stage::Waiting;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(110))
                    .await;
                if token.strong_count() == 0 {
                    break;
                }
                let next = watch.stage();
                if next != previous {
                    if view.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                    previous = next;
                }
                if matches!(next, Stage::Switching | Stage::Cancelled) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let result = if matches!(saved.recv().await, Ok(Ok(()))) {
                let rx = view.update(cx, |v, cx| {
                    if v.data_conflict(cx) {
                        None
                    } else {
                        Some(v.workspace.switch_profile(target, transfer))
                    }
                });
                match rx {
                    Ok(Some(rx)) => rx.recv().await.unwrap_or(Err(Problem::Failed)),
                    _ => Err(Problem::Conflict),
                }
            } else {
                Err(Problem::Write)
            };
            let _ = view.update(cx, |v, cx| match result {
                Ok(()) => v.quit_app(cx),
                Err(e) => {
                    if let Some(form) = &mut v.data_form {
                        form.transfer = None;
                        form.token = Arc::new(());
                        form.error = Some(e);
                        form.trusted = false;
                        if matches!(
                            e,
                            Problem::Changed
                                | Problem::Restart
                                | Problem::Unavailable
                                | Problem::Invalid
                        ) {
                            form.target = None;
                            form.review = false;
                        }
                    }
                    v.workspace
                        .set_auto_fetch_activity(v.window_active, v.auto_fetch_background);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn location_card(&self, p: &Profile, entry: bool, cx: &Context<Self>) -> Div {
        let label = p.managed.unwrap_or_else(|| mode(&p.location));
        let path = if p.managed.is_some() {
            p.database.as_path()
        } else {
            p.database.parent().unwrap_or(&p.database)
        };
        settings_card().child(
            div()
                .flex()
                .gap(px(12.))
                .items_center()
                .p(px(12.))
                .child(icon_sized(Icon::Folder, theme().brand_text, 18.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(3.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(label))
                        .child(path_line("data-path", path))
                        .when(self.workspace.ready, |d| {
                            d.child(caption(tr_format!(
                                DataCount,
                                repos = self.workspace.repos.len(),
                                groups = self.workspace.groups.len().saturating_sub(usize::from(
                                    self.workspace.groups.last().is_some_and(|g| g.id.is_none())
                                ))
                            )))
                        }),
                )
                .when(entry && p.managed.is_none(), |d| {
                    d.child(
                        text_button("manage-data", tr!(DATA_MANAGE), false)
                            .on_click(cx.listener(|v, _, _, cx| v.manage_data(cx))),
                    )
                }),
        )
    }

    pub(super) fn data_entry(&self, p: &Profile, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(settings_section_label(tr!(DATA_SECTION)))
            .child(self.location_card(p, true, cx))
            .child(caption(if p.managed.is_some() {
                tr!(DATA_MANAGED)
            } else {
                tr!(DATA_SUMMARY)
            }))
    }

    pub(super) fn data_progress(&self, cx: &mut Context<Self>) -> Div {
        let stage = self
            .data_form
            .as_ref()
            .and_then(|v| v.transfer.as_ref())
            .map(Transfer::stage)
            .unwrap_or(Stage::Waiting);
        let text = match stage {
            Stage::Waiting => tr!(DATA_WAITING),
            Stage::Copying => tr!(DATA_COPYING),
            Stage::Verifying => tr!(DATA_VERIFYING),
            Stage::Switching => tr!(DATA_SWITCHING),
            Stage::Cancelled => tr!(DATA_CANCELLED),
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .flex_col()
            .justify_end()
            .bg(gpui::rgba(0x18283b18))
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(22.))
                    .gap(px(12.))
                    .h(px(64.))
                    .bg(rgb(theme().sidebar_bg))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .child(icon_sized(Icon::Folder, theme().brand_text, 18.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(text))
                            .child(caption(tr!(DATA_SAFE))),
                    )
                    .when(!matches!(stage, Stage::Switching | Stage::Cancelled), |d| {
                        d.child(
                            text_button("data-cancel-progress", tr!(COMMON_CANCEL), false)
                                .on_click(cx.listener(|v, _, _, cx| v.dismiss_data_form(cx))),
                        )
                    }),
            )
    }

    pub(super) fn data_settings(&self, f: &DataForm, p: &Profile, cx: &mut Context<Self>) -> Div {
        let option = |id: &'static str, loc: Location, custom: bool| {
            let selected = if custom {
                matches!(f.choice, None | Some(Location::Custom(_)))
            } else {
                f.choice.as_ref() == Some(&loc)
            };
            let label = if custom { tr!(DATA_CUSTOM) } else { mode(&loc) };
            let path = if custom {
                f.choice
                    .as_ref()
                    .filter(|_| selected)
                    .map(|l| p.paths.root(l))
            } else {
                Some(p.paths.root(&loc))
            };
            let hint = path.as_ref().map_or_else(
                || tr!(DATA_CHOOSE).to_owned(),
                |s| {
                    githalo::platform::display_path(s)
                        .to_string_lossy()
                        .into_owned()
                },
            );
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(selected)
                .tab_index(0)
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(10.))
                .p(px(11.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(if selected {
                    theme().brand
                } else {
                    theme().border
                }))
                .bg(rgb(if selected {
                    theme().brand_bg
                } else {
                    theme().card
                }))
                .map(Control::tool)
                .child(radio_dot(selected))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(3.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(label))
                        .child(
                            elide(hint.clone())
                                .text_size(px(12.))
                                .text_color(rgb(theme().muted)),
                        ),
                )
                .tooltip(tooltip(hint))
                .when(custom, |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme().brand_text))
                            .child(tr!(SETTINGS_BROWSE_ACTION)),
                    )
                })
                .on_click(cx.listener(move |v, _, _, cx| {
                    if custom {
                        v.pick_data(false, cx)
                    } else {
                        v.inspect_data(loc.clone(), false, cx)
                    }
                }))
        };
        let existing = f.target.as_ref().filter(|t| t.existing.is_some());
        let can =
            f.target.is_some() && (!f.review || f.trusted) && !f.checking && !self.data_switching();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(settings_section_label(tr!(DATA_IN_USE)))
            .child(self.location_card(p, false, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mt(px(4.))
                    .child(settings_section_label(tr!(DATA_NEW_LOCATION)))
                    .child(
                        text_button("data-existing", tr!(DATA_EXISTING), false)
                            .on_click(cx.listener(|v, _, _, cx| v.pick_data(true, cx))),
                    ),
            )
            .when(p.location != Location::Beside, |d| {
                d.child(option("data-next-app", Location::Beside, false))
            })
            .child(option(
                "data-next-custom",
                Location::Custom(PathBuf::new()),
                true,
            ))
            .when(p.location != Location::System, |d| {
                d.child(option("data-next-system", Location::System, false))
            });
        if f.checking {
            body = body.child(caption(tr!(DATA_CHECKING)));
        } else if let Some(t) = existing {
            body = if f.review {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(settings_section_label(tr!(DATA_IN_USE)))
                    .child(self.location_card(p, false, cx))
                    .child(settings_section_label(tr!(DATA_NEW_LOCATION)))
                    .child(summary_card(t))
                    .child(caption(tr!(DATA_SWITCH_NOTE)))
            } else {
                body.child(caption(tr!(DATA_FOUND)).text_color(rgb(theme().brand_text)))
                    .child(caption(tr!(DATA_SWITCH_NOTE)))
            };
        } else {
            let system = f.choice.as_ref().map_or_else(
                || p.paths.on_system_drive(&Location::Beside),
                |l| p.paths.on_system_drive(l),
            );
            body = body
                .when(system, |d| {
                    d.child(caption(tr!(DATA_SYSTEM_WARNING)).text_color(rgb(theme().warning)))
                })
                .child(caption(tr!(DATA_COPY_NOTE)).text_color(rgb(theme().text)))
                .child(caption(tr!(DATA_COPY_SCOPE)));
        }
        let primary = if f.review {
            tr!(DATA_SWITCH)
        } else if existing.is_some() {
            tr!(DATA_REVIEW)
        } else {
            tr!(DATA_COPY)
        };
        div()
            .flex()
            .flex_col()
            .h_full()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(10.))
                    .px(px(18.))
                    .h(px(68.))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(
                        icon_button("data-back", Icon::ChevronLeft, tr!(DATA_BACK))
                            .on_click(cx.listener(|v, _, _, cx| v.dismiss_data_form(cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(tr!(DATA_LOCATION)),
                            )
                            .child(caption(tr!(DATA_SCOPE))),
                    ),
            )
            .child(
                div()
                    .id(if f.review {
                        "data-review-inner"
                    } else {
                        "data-inner"
                    })
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(21.))
                    .py(px(14.))
                    .child(body),
            )
            .when(f.review, |d| {
                d.child(div().px(px(20.)).py(px(7.)).flex_shrink_0().child(
                    trust_button(f.trusted).on_click(cx.listener(|v, _, _, cx| {
                        if let Some(f) = &mut v.data_form
                            && f.transfer.is_none()
                        {
                            f.trusted = !f.trusted;
                            cx.notify();
                        }
                    })),
                ))
            })
            .when_some(f.error, |d, e| {
                d.child(
                    div()
                        .px(px(20.))
                        .py(px(7.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .bg(rgb(theme().warn_bg))
                        .child(
                            caption(e.message())
                                .flex_1()
                                .text_color(rgb(theme().warning)),
                        )
                        .when(f.choice.is_some() && f.target.is_none(), |d| {
                            d.child(
                                text_button("data-retry", tr!(COMMON_RETRY), false).on_click(
                                    cx.listener(|v, _, _, cx| {
                                        if let Some(loc) =
                                            v.data_form.as_ref().and_then(|f| f.choice.clone())
                                        {
                                            let only = v
                                                .data_form
                                                .as_ref()
                                                .is_some_and(|f| f.existing_only);
                                            v.inspect_data(loc, only, cx);
                                        }
                                    }),
                                ),
                            )
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .flex_shrink_0()
                    .h(px(54.))
                    .px(px(19.))
                    .border_t_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().sidebar_bg))
                    .child(
                        elide(tr!(DATA_AFTER))
                            .flex_1()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted)),
                    )
                    .child(
                        text_button(
                            "data-dismiss",
                            if f.review {
                                tr!(DATA_BACK)
                            } else {
                                tr!(COMMON_CANCEL)
                            },
                            false,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.dismiss_data_form(cx))),
                    )
                    .child(
                        command_button("data-submit", primary, true, can).when(can, |b| {
                            b.on_click(cx.listener(|v, _, _, cx| v.start_transfer(cx)))
                        }),
                    ),
            )
    }
}
