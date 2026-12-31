//! Destination selection belongs to this review only. A cached preview paints
//! the list while validating, never supplies the operation for confirmation.
use super::*;
use githalo::branch_ops::PushTargets;
use gpui::{Bounds, ScrollStrategy, UniformListScrollHandle};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct PushState {
    pub(super) selected: Option<String>,
    pub(super) changed: Option<String>,
    targets: Option<Arc<PushTargets>>,
    last: Vec<Arc<RemotePreview>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    menu: Option<Menu>,
}

struct Menu {
    catalog: Arc<PushTargets>,
    focused: usize,
    checked: Option<usize>,
    default_index: Option<usize>,
    scroll: UniformListScrollHandle,
}

// Keep the canonical catalog sorted. Move only the default into the
// first visual row, without copying a potentially very large list.
fn catalog_index(row: usize, default: Option<usize>) -> usize {
    match default {
        Some(i) if row == 0 => i,
        Some(i) if row <= i => row - 1,
        _ => row,
    }
}

impl PushState {
    pub(super) fn open(&self) -> bool {
        self.menu.is_some()
    }

    pub(super) fn accepts(&self, p: &RemotePreview) -> bool {
        p.selected_remote() == self.selected.as_deref().map(OsStr::new)
    }

    pub(super) fn name<'a>(&'a self, catalog: Option<&'a PushTargets>) -> Option<&'a str> {
        self.selected
            .as_deref()
            .or_else(|| catalog?.default.as_deref())
    }

    fn remember(&mut self, p: Arc<RemotePreview>) {
        self.last.retain(|old| old.remote() != p.remote());
        self.last.truncate(2);
        self.last.insert(0, p);
    }

    pub(super) fn previous(&self) -> Option<&RemotePreview> {
        let name = self.name(self.targets.as_deref());
        self.last
            .iter()
            .find(|p| p.remote().to_str() == name)
            .or_else(|| self.last.first())
            .map(Arc::as_ref)
    }
}

impl DesktopView {
    pub(super) fn push_catalog<'a>(&'a self, state: &'a PushState) -> Option<&'a Arc<PushTargets>> {
        self.workspace
            .daily
            .push_targets
            .as_ref()
            .or(state.targets.as_ref())
            .filter(|t| Some(&t.worktree) == self.active_worktree())
    }

    pub(super) fn push_button_text(&self, state: &PushState, force: bool) -> String {
        let Some(remote) = state.name(self.push_catalog(state).map(AsRef::as_ref)) else {
            return tr!(COMMON_PUSH).into();
        };
        if force {
            tr_format!(PushTargetForce, remote)
        } else {
            tr_format!(PushTargetConfirm, remote)
        }
    }

    pub(in crate::ui) fn close_push_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            ..
        })) = &mut self.overlay
            && state.push.menu.take().is_some()
        {
            cx.notify();
            return true;
        }
        false
    }

    fn open_push_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            kind: ReviewDialog::Push { .. },
            target,
            ..
        })) = &mut self.overlay
        else {
            return;
        };
        let push = &mut state.push;
        let Some(catalog) = self
            .workspace
            .daily
            .push_targets
            .as_ref()
            .or(push.targets.as_ref())
            .filter(|t| {
                !t.entries.is_empty()
                    && t.worktree == *target
                    && self.workspace.active_target() == Some(target)
            })
            .cloned()
        else {
            return;
        };
        let index_of = |name: &str| {
            catalog
                .entries
                .binary_search_by(|r| r.name.as_str().cmp(name))
                .ok()
        };
        let default_index = catalog.default.as_deref().and_then(index_of);
        let checked =
            push.name(Some(&catalog))
                .and_then(index_of)
                .map(|index| match default_index {
                    Some(i) if index == i => 0,
                    Some(i) if index < i => index + 1,
                    _ => index,
                });
        let focused = checked.unwrap_or(0);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(focused, ScrollStrategy::Center);
        push.menu = Some(Menu {
            catalog,
            checked,
            default_index,
            focused,
            scroll,
        });
        self.overlay_focus.focus(w, cx);
        cx.notify();
    }

    fn select_push_remote(&mut self, name: Option<String>, retry: bool, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            target,
            kind:
                ReviewDialog::Push {
                    branch_ref,
                    up_to,
                    force_with_lease,
                },
            ..
        })) = &mut self.overlay
        else {
            return;
        };
        let push = &mut state.push;
        push.menu = None;
        cx.notify();
        if self.workspace.active_target() != Some(target) || self.workspace.writing(target.id) {
            return;
        }
        let daily = &self.workspace.daily;
        let list = daily.push_targets.as_ref().or(push.targets.as_ref());
        if !retry
            && (daily.preparing || daily.review.is_some())
            && push.name(list.map(AsRef::as_ref)) == name.as_deref()
        {
            return;
        }
        if let Some(review) = daily.review.as_ref()
            && let ReviewKind::Remote(p) = &review.kind
            && p.kind() == RemoteOperation::Push
            && p.worktree() == target
        {
            push.remember(p.clone());
        }
        if let Some(catalog) = &daily.push_targets {
            push.targets = Some(catalog.clone())
        }
        if !retry {
            push.selected = name;
        }
        *force_with_lease = false;
        state.reason = None;
        state.scroll.set_offset(gpui::Point::default());
        state.start_validation(cx);
        self.workspace.dispatch(githalo::workspace::Action::Daily(
            DailyAction::PreparePush {
                target: target.clone(),
                branch_ref: branch_ref.clone(),
                remote: state.push.selected.clone(),
                up_to_oid: up_to.as_ref().map(|(oid, _)| oid.clone()),
            },
        ));
    }

    fn push_menu_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            ..
        })) = &mut self.overlay
        else {
            return;
        };
        let Some(menu) = &mut state.push.menu else {
            return;
        };
        let count = menu.catalog.entries.len();
        let key = event.keystroke.key.as_str();
        match key {
            "enter" | "space" => {
                let name = menu.catalog.entries[catalog_index(menu.focused, menu.default_index)]
                    .name
                    .clone();
                self.select_push_remote(Some(name), false, cx);
            }
            "escape" | "tab" => {
                self.close_push_menu(cx);
            }
            "up" | "down" | "home" | "end" => {
                menu.focused = match key {
                    "up" => (menu.focused + count - 1) % count,
                    "down" => (menu.focused + 1) % count,
                    "home" => 0,
                    _ => count - 1,
                };
                menu.scroll
                    .scroll_to_item(menu.focused, ScrollStrategy::Nearest);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(in crate::ui) fn push_menu_layer(
        &self,
        state: &RemoteReviewState,
        size: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let menu = state.push.menu.as_ref()?;
        let bounds = state.push.bounds.get();
        let width = (size.width - px(28.)).min(px(355.));
        let point = gpui::point(bounds.right() - width, bounds.bottom() + px(4.));
        let catalog = menu.catalog.clone();
        let checked = menu.checked;
        let default_index = menu.default_index;
        let focused = menu.focused;
        let len = catalog.entries.len();
        let height = (size.height - px(56.)).min(px(48. * len.min(6) as f32));
        let t = theme();
        let list = uniform_list(
            "push-remote-options",
            len,
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|index| {
                        let row = &catalog.entries[catalog_index(index, default_index)];
                        let name = row.name.clone();
                        let selected = checked == Some(index);
                        let label = if row.multiple {
                            tr_format!(PushUrlCount, count = row.address_count)
                        } else {
                            row.url.clone()
                        };
                        let default = Some(&name) == catalog.default.as_ref();
                        div()
                            .id(("push-remote-option", index))
                            .w_full()
                            .role(Role::ListBoxOption)
                            .aria_selected(selected)
                            .aria_label(name.clone())
                            .tooltip(tooltip(format!("{name} · {label}")))
                            .h(px(48.))
                            .px(px(10.))
                            .rounded(px(5.))
                            .flex()
                            .gap(px(9.))
                            .items_center()
                            .when(selected, |b| b.bg(rgb(t.active)))
                            .when(focused == index, |b| {
                                b.border_1().border_color(rgb(t.brand_text))
                            })
                            .map(|b| Control::row(b, selected, true))
                            .child(
                                div()
                                    .w(px(15.))
                                    .when(selected, |v| v.child(icon(Icon::Check, t.brand_text))),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                elide(name.clone())
                                                    .text_ellipsis_middle()
                                                    .font_weight(FontWeight::MEDIUM),
                                            )
                                            .when(default, |b| {
                                                b.child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(t.brand_text))
                                                        .child(tr!(PUSH_TARGET_DEFAULT)),
                                                )
                                            }),
                                    )
                                    .child(
                                        elide(label)
                                            .text_ellipsis_middle()
                                            .text_color(rgb(if row.multiple {
                                                t.brand_text
                                            } else {
                                                t.subtle
                                            }))
                                            .text_size(px(11.5)),
                                    ),
                            )
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.select_push_remote(Some(name.clone()), false, cx)
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .track_scroll(&menu.scroll)
        .w_full()
        .h(height);
        // A separate hit target consumes the entire outside click, including
        // clicks over the primary action, before removing this layer.
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .on_mouse_down(
                            gpui::MouseButton::Right,
                            cx.listener(|v, _, _, cx| {
                                v.close_push_menu(cx);
                                cx.stop_propagation()
                            }),
                        )
                        .id("dismiss-push-choices")
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.close_push_menu(cx);
                            cx.stop_propagation()
                        })),
                )
                .child(
                    gpui::anchored()
                        .position(point)
                        .snap_to_window_with_margin(px(8.))
                        .child(
                            div()
                                .id("push-target-list")
                                .role(Role::ListBox)
                                .aria_label(tr!(PUSH_TARGET_HEADING))
                                .track_focus(&self.overlay_focus)
                                .on_key_down(cx.listener(Self::push_menu_key))
                                .occlude()
                                .w(width)
                                .p(px(5.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(rgb(t.border_strong))
                                .bg(rgb(t.popup))
                                .shadow(super::super::overlay::popup_shadow())
                                .child(list),
                        ),
                ),
        )
    }

    pub(super) fn push_route(
        &self,
        state: &PushState,
        preview: Option<&RemotePreview>,
        local: Div,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let catalog = self.push_catalog(state).map(AsRef::as_ref);
        let name = state.name(catalog);
        let choice = name.and_then(|s| catalog?.find(s));
        let enabled = catalog.is_some_and(|c| !c.entries.is_empty());
        let label = preview
            .map(|p| {
                format!(
                    "{}/{}",
                    p.remote().to_string_lossy(),
                    p.remote_ref()
                        .to_string_lossy()
                        .trim_start_matches("refs/heads/")
                )
            })
            .unwrap_or_else(|| {
                name.unwrap_or(if self.workspace.daily.preparing {
                    tr!(PUSH_TARGET_LOADING)
                } else {
                    tr!(PUSH_CHOOSE_TARGET)
                })
                .to_owned()
            });
        let url = preview
            .and_then(|p| p.remote_url())
            .map(|u| u.to_string_lossy().into_owned())
            .or_else(|| {
                choice.map(|c| {
                    if c.multiple {
                        tr_format!(PushUrlCount, count = c.address_count)
                    } else {
                        c.url.clone()
                    }
                })
            })
            .unwrap_or_default();
        let dest = div()
            .id("push-remote-select")
            .role(Role::Button)
            .aria_label(format!("{} · {label}", tr!(PUSH_TARGET_HEADING)))
            .aria_expanded(state.open())
            .min_w_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(5.))
            .h(px(66.))
            .px(px(12.))
            .rounded(px(6.))
            .when(!narrow, |b| b.flex_1())
            .when(narrow, |b| b.w_full())
            .bg(rgb(t.brand_bg))
            .border_1()
            .border_color(rgb(t.brand_border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.5))
                    .text_color(rgb(t.brand_text))
                    .child(tr!(PUSH_TARGET_HEADING))
                    .when(choice.is_some(), |b| {
                        b.child(if state.selected.is_none() {
                            tr!(PUSH_TARGET_DEFAULT)
                        } else {
                            tr!(PUSH_TARGET_ONCE)
                        })
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(rgb(t.brand_text))
                    .child(icon(Icon::Globe, t.brand_text))
                    .child(
                        elide(label.clone())
                            .flex_1()
                            .text_ellipsis_middle()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(enabled, |b| b.child(icon(Icon::ChevronDown, t.brand_text))),
            )
            .when(enabled, |b| {
                b.tab_index(0)
                    .cursor_pointer()
                    .hover(|b| b.border_color(rgb(t.brand)))
                    .tooltip(tooltip(label))
                    .on_key_down(cx.listener(|v, e: &gpui::KeyDownEvent, w, cx| {
                        if matches!(e.keystroke.key.as_str(), "up" | "down") {
                            v.open_push_menu(w, cx);
                            cx.stop_propagation()
                        }
                    }))
                    .on_click(cx.listener(|v, _, w, cx| v.open_push_menu(w, cx)))
            });
        let bounds = state.bounds.clone();
        let empty = catalog.is_some_and(|c| c.entries.is_empty());
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .when(narrow, |b| b.flex_col())
                    .on_children_prepainted(move |children, _, _| {
                        if let Some(last) = children.last() {
                            bounds.set(*last);
                        }
                    })
                    .child(local.when(narrow, |b| b.flex_none().w_full()))
                    .when(!narrow, |b| b.child("→"))
                    .child(dest),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        elide(url.clone())
                            .flex_1()
                            .text_ellipsis_middle()
                            .text_color(rgb(t.muted))
                            .text_size(px(11.5))
                            .id("push-url")
                            .tooltip(tooltip(url)),
                    )
                    .child(
                        text_button(
                            "manage-push-remote",
                            if empty {
                                tr!(SETTINGS_ADD_REMOTE)
                            } else {
                                tr!(ACTION_MANAGE_REMOTES)
                            },
                            false,
                        )
                        .on_click(cx.listener(|v, _, w, cx| v.manage_push_remote(w, cx))),
                    ),
            )
            .when(
                !self.workspace.daily.preparing && preview.is_none(),
                |body| {
                    body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_color(rgb(if empty { t.muted } else { t.error }))
                                    .child(self.workspace.daily.error.clone().unwrap_or_else(
                                        || {
                                            tr!(REVIEW_PREVIEW_CHANGED_SELECT_OPERATION_AGAIN)
                                                .into()
                                        },
                                    )),
                            )
                            .when(!empty, |row| {
                                row.child(
                                    text_button("retry-push-preview", tr!(COMMON_RETRY), false)
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.select_push_remote(None, true, cx)
                                        })),
                                )
                            }),
                    )
                },
            )
    }
}

pub(in crate::ui) struct PushReturn {
    kind: ReviewDialog,
    remote: Option<String>,
    changed: Option<String>,
}

impl DesktopView {
    fn manage_push_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            kind,
            target,
            ..
        })) = &self.overlay
        else {
            return;
        };
        if self.active_worktree() != Some(target) || self.workspace.writing(target.id) {
            return;
        }
        let name = state
            .push
            .name(self.push_catalog(&state.push).map(AsRef::as_ref))
            .map(str::to_owned);
        let mut kind = kind.clone();
        let ReviewDialog::Push {
            force_with_lease, ..
        } = &mut kind
        else {
            return;
        };
        *force_with_lease = false;
        let resume = PushReturn {
            kind,
            remote: state.push.selected.clone(),
            changed: state.push.changed.clone(),
        };
        let target = target.clone();
        self.workspace
            .dispatch(githalo::workspace::Action::Daily(DailyAction::CancelReview));
        self.open_remotes_dialog(target, window, cx);
        if let Some(Overlay::Dialog(Dialog::Remotes(form))) = &mut self.overlay {
            form.resume = Some(Box::new(resume));
            form.preselect = name;
        }
    }

    pub(in crate::ui) fn resume_push(
        &mut self,
        resume: PushReturn,
        target: WorktreeTarget,
        edited: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.active_worktree() != Some(&target) || self.workspace.writing(target.id) {
            return;
        }
        let ReviewDialog::Push {
            branch_ref, up_to, ..
        } = &resume.kind
        else {
            return;
        };
        self.workspace.repo_ops.cancel_remote_list();
        let mut state = RemoteReviewState::new(cx);
        state.push.changed = edited.clone().or(resume.changed);
        state.push.selected = edited.or(resume.remote);
        let action = DailyAction::PreparePush {
            target: target.clone(),
            branch_ref: branch_ref.clone(),
            remote: state.push.selected.clone(),
            up_to_oid: up_to.as_ref().map(|p| p.0.clone()),
        };
        self.overlay = Some(Overlay::Dialog(Dialog::GitReview {
            target,
            kind: resume.kind,
            remote: Some(state),
            picker: None,
        }));
        self.workspace
            .dispatch(githalo::workspace::Action::Daily(action));
        cx.notify();
    }
}
