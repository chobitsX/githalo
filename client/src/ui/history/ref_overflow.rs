//! Inspect the remainder of one commit's *direct* decorations. The detail
//! panel's containing refs may include descendants and are not a data source.
use super::{Commit, CommitRef, CommitRefKind, DesktopView, ListScrollbar, short_oid};
use crate::ui::{
    Confirm, PaletteDown, PaletteUp,
    components::*,
    overlay::{Overlay, popup_shadow},
};
use githalo::{tr, tr_format};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, FontWeight, MouseButton, Pixels, Point, Role,
    ScrollStrategy, UniformListScrollHandle, Window, anchored, div, prelude::*, px, rems, rgb,
    uniform_list,
};
use std::{
    ops::Range,
    sync::{Arc, Weak},
    time::Duration,
};

const PREVIEW: usize = 5;
const ROW_REMS: f32 = 1.875;

#[derive(Clone)]
struct Fold {
    page: Weak<Vec<Commit>>,
    source: usize,
    skip: usize,
}

impl Fold {
    fn refs<'a>(&self, page: &'a Arc<Vec<Commit>>) -> Option<&'a [CommitRef]> {
        if !std::ptr::eq(self.page.as_ptr(), Arc::as_ptr(page)) {
            return None;
        }
        page.get(self.source)?
            .refs
            .get(self.skip..)
            .filter(|refs| !refs.is_empty())
    }
}

fn heading(commit: &Commit, count: usize) -> String {
    tr_format!(LogFoldedRefs, count, oid = short_oid(&commit.oid))
}

pub(super) fn decorations(
    page: &Arc<Vec<Commit>>,
    source: usize,
    layout: super::columns::Layout,
    entity: &Entity<DesktopView>,
    window: &mut Window,
    cx: &gpui::App,
) -> Option<AnyElement> {
    let commit = &page[source];
    let count = commit.refs.len();
    if count == 0 || !layout.has_ref_space() {
        return None;
    }
    let width = layout.primary_width(count);
    let skip = usize::from(width.is_some());
    let first = width.map(|width| {
        let r = &commit.refs[0];
        let fold = Fold {
            page: Arc::downgrade(page),
            source,
            skip: 0,
        };
        let label = gpui::SharedString::from(bounded_name(&r.name));
        let button = primary(r, width, layout.left(), label.clone())
            .id(("log-primary-ref", fold.page.as_ptr() as usize))
            .aria_label(label)
            .aria_description(kind_label(r.kind));
        fold.button(button, true, entity, window, cx)
    });
    let more = (count > skip).then(|| {
        let fold = Fold {
            page: Arc::downgrade(page),
            source,
            skip,
        };
        let t = theme();
        let button = div()
            .id(("log-folded-refs", fold.page.as_ptr() as usize))
            .aria_label(heading(commit, count - skip))
            .child(
                pill(
                    format!("+{}", count - skip),
                    t.card,
                    t.border_strong,
                    t.muted,
                )
                .hover(|s| {
                    s.bg(rgb(t.active))
                        .border_color(rgb(t.brand))
                        .text_color(rgb(t.brand_text))
                }),
            );
        fold.button(button, false, entity, window, cx)
    });
    // A single inline label needs no extra flex container on each visible row.
    if layout.ref_column.is_none() && (first.is_none() || more.is_none()) {
        return first.or(more);
    }
    Some(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(5.))
            .when_some(layout.ref_column, |row, w| row.w(w))
            .children(first)
            .children(more)
            .into_any_element(),
    )
}

// Bound shaping work before measuring. Leave the original name on the page
// for copying. Do not scan the middle of a pathological packed ref.
fn bounded_name(name: &str) -> String {
    if name.len() <= 192 {
        return name.to_owned();
    }
    let first = name.floor_char_boundary(64);
    let last = name.ceil_char_boundary(name.len() - 120);
    format!("{}…{}", &name[..first], &name[last..])
}

fn kind_label(kind: CommitRefKind) -> &'static str {
    match kind {
        CommitRefKind::Head => tr!(COMMON_CURRENT_BRANCH),
        CommitRefKind::LocalBranch => tr!(REVIEW_LOCAL_BRANCH),
        CommitRefKind::RemoteBranch => tr!(COMMON_REMOTE_BRANCH),
        CommitRefKind::Tag => tr!(LOG_REF_KIND_TAG),
    }
}

// Use complete path segments when a long local/remote name has a
// distinguishing suffix. Both the scan and text shaping are bounded.
fn left_name(label: gpui::SharedString, width: f32) -> gpui::SharedString {
    let budget = ((width - 34.) / 6.4) as usize;
    if label.len() <= budget || !label.is_ascii() {
        return label;
    }
    if let Some((prefix, rest)) = label.split_once('/')
        && let Some((_, leaf)) = rest.rsplit_once('/')
    {
        let available = budget.saturating_sub(prefix.len() + 3);
        if leaf.len() <= available {
            return format!("{prefix}/…/{leaf}").into();
        }
        if let Some((base, number)) = leaf.rsplit_once('-')
            && !number.is_empty()
            && number.bytes().all(|c| c.is_ascii_digit())
            && let Some((_, last)) = base.rsplit_once('-')
            && last.len() + number.len() < available
        {
            return format!("{prefix}/…/{last}-{number}").into();
        }
    }
    label
}

fn primary(reference: &CommitRef, width: f32, left: bool, label: gpui::SharedString) -> Div {
    let t = theme();
    let (symbol, mark, bg, border, fg) = match reference.kind {
        CommitRefKind::Head => (
            Icon::HeadTag,
            "● ",
            t.brand_bg,
            t.brand_border,
            t.brand_text,
        ),
        CommitRefKind::LocalBranch => (Icon::Branch, "", t.accent_bg, t.accent_border, t.link),
        CommitRefKind::RemoteBranch => {
            (Icon::Globe, "", t.remote_bg, t.remote_border, t.remote_text)
        }
        CommitRefKind::Tag => (Icon::Tag, "⚑ ", t.warn_bg, t.warn_border, t.warning),
    };
    if left {
        let (symbol, bg, border, fg) = if reference.kind == CommitRefKind::Head {
            let fill = if githalo::theme::is_light() {
                t.primary_bg
            } else {
                0x086451
            };
            (Icon::Branch, fill, fill, 0xffffff)
        } else {
            (symbol, bg, border, fg)
        };
        div()
            .flex()
            .items_center()
            .h(rems(1.3125))
            .px(rems(0.375))
            .gap(rems(0.25))
            .rounded(px(5.))
            .border_1()
            .border_color(rgb(border))
            .bg(rgb(bg))
            .child(icon_sized(symbol, fg, 12.5))
            .child(
                elide(left_name(label, width))
                    .max_w(rems((width - 34.) / 16.))
                    .text_ellipsis_middle()
                    .text_size(rems(0.72))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(fg)),
            )
    } else {
        let name = if mark.is_empty() {
            label
        } else {
            format!("{mark}{label}").into()
        };
        pill(name, bg, border, fg)
            .max_w(rems(width / 16.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_middle()
            .when(reference.kind == CommitRefKind::Head, |b| {
                b.font_weight(FontWeight::MEDIUM)
            })
    }
}

impl Fold {
    fn button(
        self,
        button: gpui::Stateful<Div>,
        primary: bool,
        entity: &Entity<DesktopView>,
        window: &mut Window,
        cx: &gpui::App,
    ) -> AnyElement {
        let preview = self.clone();
        let t = theme();
        let key = if primary {
            "primary-ref-focus"
        } else {
            "more-ref-focus"
        };
        // The list owns these handles only while their rows are mounted.
        let focus = window.with_global_id((key, self.source).into(), |id, w| {
            w.with_element_state(id, |old: Option<gpui::FocusHandle>, _| {
                let focus = old.unwrap_or_else(|| cx.focus_handle().tab_index(0).tab_stop(true));
                (focus.clone(), focus)
            })
        });
        let focused = window.last_input_was_keyboard() && focus.is_focused(window);
        let mut button = button
            .role(Role::Button)
            .track_focus(&focus)
            .cursor_pointer()
            .flex_shrink_0()
            .rounded(px(4.))
            .focus_visible(|s| s.border_color(rgb(t.brand)))
            .tooltip_show_delay(Duration::from_millis(280))
            .hoverable_tooltip(scoped_tooltip(move |w, view| {
                let Some(view) = view else {
                    return div();
                };
                if preview.refs(&view.workspace.commits).is_none() || view.ref_drag.is_some() {
                    return div();
                }
                view.ref_hint_visible.set(true);
                let hint = preview.hint(w, primary);
                if primary {
                    // GPUI anchors one pixel from the pointer and can flip
                    // above the source near the bottom edge.
                    div().py(rems(1.1)).child(hint)
                } else {
                    hint
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if focused
            && entity.read(cx).overlay.is_none()
            && entity.read(cx).dismissed_ref_focus.as_ref() != Some(&focus)
        {
            let hint = self.hint(window, primary);
            button = button
                .relative()
                .child(gpui::deferred(
                    anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .offset(gpui::point(px(0.), -window.rem_size() * 1.35))
                        .snap_to_window_with_margin(px(6.))
                        .child(hint),
                ))
                .on_action(
                    window.listener_for(entity, move |v, _: &crate::ui::Dismiss, _, cx| {
                        cx.stop_propagation();
                        v.dismissed_ref_focus = Some(focus.clone());
                        cx.notify();
                    }),
                );
        }
        button
            .on_click(window.listener_for(
                entity,
                move |view, event: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if view.overlay.is_some() || self.refs(&view.workspace.commits).is_none() {
                        return;
                    }
                    view.remember_focus(window, cx);
                    view.dismissed_ref_focus = window.focused(cx);
                    view.overlay = Some(Overlay::CommitRefs(RefPopup {
                        fold: self.clone(),
                        anchor: event.position(),
                        scroll: Default::default(),
                        scrollbar: Default::default(),
                        selected: Some(0),
                    }));
                    view.overlay_focus.focus(window, cx);
                    cx.notify();
                },
            ))
            .into_any_element()
    }

    fn hint(&self, window: &Window, primary: bool) -> Div {
        if !primary {
            return self.preview(window);
        }
        let Some(page) = self.page.upgrade() else {
            return div();
        };
        let Some(first) = self.refs(&page).and_then(|rs| rs.first()) else {
            return div();
        };
        let t = theme();
        card()
            .px(px(10.))
            .py(px(7.))
            .gap(px(3.))
            .max_w((window.rem_size() * 30.).min(window.viewport_size().width - px(20.)))
            .child(
                div()
                    .text_size(rems(0.71))
                    .text_color(rgb(t.brand_text))
                    .child(kind_label(first.kind)),
            )
            .child(
                div()
                    .text_size(rems(0.8))
                    .line_height(rems(1.15))
                    .text_color(rgb(t.text))
                    .child(display_name(&first.name)),
            )
    }
}

// Keep pathological packed-ref names out of text shaping. Copy always
// resolves the original full name from the current, immutable history page.
pub(super) fn display_name(name: &str) -> String {
    if name.len() <= 1024 {
        return name.to_owned();
    }
    let start = name.floor_char_boundary(480);
    let end = name.ceil_char_boundary(name.len() - 480);
    format!("{}…{}", &name[..start], &name[end..])
}

pub(super) fn label(reference: &CommitRef) -> Div {
    let t = theme();
    let (symbol, color, kind) = match reference.kind {
        CommitRefKind::Head => (Icon::HeadTag, t.brand_text, tr!(COMMON_CURRENT_BRANCH)),
        CommitRefKind::LocalBranch => (Icon::Branch, t.link, tr!(REVIEW_LOCAL_BRANCH)),
        CommitRefKind::RemoteBranch => (Icon::Globe, t.remote_text, tr!(COMMON_REMOTE_BRANCH)),
        CommitRefKind::Tag => (Icon::Tag, t.warning, tr!(LOG_REF_KIND_TAG)),
    };
    div()
        .flex()
        .items_center()
        .min_w_0()
        .flex_1()
        .gap(px(7.))
        .child(icon_sized(symbol, color, 14.))
        .child(
            elide(display_name(&reference.name))
                .flex_1()
                .text_size(rems(0.79))
                .text_color(rgb(t.text)),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(rems(0.7))
                .text_color(rgb(t.subtle))
                .child(kind),
        )
}

pub(super) fn card() -> Div {
    let t = theme();
    div()
        .flex()
        .flex_col()
        .bg(rgb(t.popup))
        .border_1()
        .border_color(rgb(t.border_strong))
        .rounded(px(7.))
        .p(px(5.))
        .shadow(popup_shadow())
}

impl Fold {
    fn preview(&self, window: &Window) -> Div {
        let Some(page) = self.page.upgrade() else {
            return div();
        };
        let Some(refs) = self.refs(&page) else {
            return div();
        };
        let width = (window.rem_size() * 19.).min(window.viewport_size().width - px(20.));
        let preview = card()
            .w(width)
            .children(refs.iter().take(PREVIEW).map(|r| {
                div()
                    .flex()
                    .items_center()
                    .px(px(5.))
                    .h(rems(1.55))
                    .child(label(r))
            }))
            .when(refs.len() > PREVIEW, |card| {
                card.child(
                    div()
                        .text_size(rems(0.7))
                        .px(px(5.))
                        .pt(px(3.))
                        .text_color(rgb(theme().muted))
                        .child(tr_format!(LogFoldedRefsMore, count = refs.len() - PREVIEW)),
                )
            });
        // The default tooltip origin is one pixel from the cursor. Leave
        // clearance above and below so the preview never covers the count.
        div().py(rems(0.9)).child(preview)
    }
}

pub(in crate::ui) struct RefPopup {
    fold: Fold,
    anchor: Point<Pixels>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
    selected: Option<usize>,
}

impl RefPopup {
    pub(in crate::ui) fn is_current(&self, page: &Arc<Vec<Commit>>) -> bool {
        self.fold.refs(page).is_some()
    }

    pub(in crate::ui) fn panel(
        &self,
        view: &DesktopView,
        window: &Window,
        cx: &mut Context<DesktopView>,
    ) -> AnyElement {
        let page = &view.workspace.commits;
        let Some(refs) = self.fold.refs(page) else {
            return div().into_any_element();
        };
        let count = refs.len();
        let title = if self.fold.skip == 0 {
            tr_format!(LogRefList, oid = short_oid(&page[self.fold.source].oid))
        } else {
            heading(&page[self.fold.source], count)
        };
        let viewport = window.viewport_size();
        let rem = window.rem_size();
        let row_height = rem * ROW_REMS;
        let width = (rem * 23.).min(viewport.width - px(20.));
        let height =
            (row_height * count.min(9) as f32).min((viewport.height - rem * 4.).max(row_height));
        let fold = self.fold.clone();
        let selected = self.selected;
        let list = uniform_list(
            "log-hidden-ref-list",
            count,
            cx.processor(move |view, range: Range<usize>, _, cx| {
                let Some(refs) = fold.refs(&view.workspace.commits) else {
                    return Vec::new();
                };
                range
                    .filter_map(|index| {
                        let item = refs.get(index)?;
                        let hint = if item.kind == CommitRefKind::Tag {
                            tr!(BRANCH_MENU_COPY_TAG_NAME)
                        } else {
                            tr!(BRANCH_MENU_COPY_BRANCH_NAME)
                        };
                        let full = format!("{hint} · {}", display_name(&item.name));
                        Some(
                            div()
                                .id(("log-hidden-ref", index))
                                .role(Role::MenuItem)
                                .aria_label(full.clone())
                                .aria_selected(selected == Some(index))
                                .cursor_pointer()
                                .w_full()
                                .h(row_height)
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .px(px(7.))
                                .rounded(px(4.))
                                .when(selected == Some(index), |d| d.bg(rgb(theme().active)))
                                .hover(|s| s.bg(rgb(theme().hover)))
                                .child(label(item))
                                .child(icon_sized(Icon::Copy, theme().subtle, 13.))
                                .tooltip(tooltip(full))
                                .on_click(cx.listener(move |view, _, w, cx| {
                                    cx.stop_propagation();
                                    view.copy_folded_ref(index, w, cx);
                                })),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .h_full()
        .flex_1()
        .min_w_0();
        let panel =
            card()
                .id("commit-ref-menu")
                .role(Role::Menu)
                .aria_label(title.clone())
                .key_context("CommitRefList")
                .track_focus(&view.overlay_focus)
                .occlude()
                .w(width)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(7.))
                        .h(rems(1.75))
                        .child(
                            elide(title)
                                .flex_1()
                                .text_size(rems(0.73))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme().muted)),
                        )
                        .child(
                            icon_button("close-ref-list", Icon::Close, tr!(COMMON_CLOSE))
                                .size(rems(1.3))
                                .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                        ),
                )
                .child(div().flex().h(height).child(list).when(
                    row_height * count as f32 > height,
                    |d| {
                        d.child(
                            self.scrollbar.render(
                                div()
                                    .id("ref-list-scrollbar")
                                    .w(px(12.))
                                    .flex_shrink_0()
                                    .h_full(),
                                self.scroll.clone(),
                                |_, _| {},
                                |_| None,
                            ),
                        )
                    },
                ))
                .on_action(cx.listener(move |view, _: &PaletteUp, _, cx| {
                    view.step_folded_ref(false, count, cx)
                }))
                .on_action(cx.listener(move |view, _: &PaletteDown, _, cx| {
                    view.step_folded_ref(true, count, cx)
                }))
                .on_action(cx.listener(move |view, _: &Confirm, w, cx| {
                    if let Some(i) = selected {
                        view.copy_folded_ref(i, w, cx)
                    }
                }));
        anchored()
            .position(self.anchor)
            .child(div().py(rems(0.9)).child(panel))
            .into_any_element()
    }
}

impl DesktopView {
    fn step_folded_ref(&mut self, down: bool, count: usize, cx: &mut Context<Self>) {
        let Some(Overlay::CommitRefs(popup)) = &mut self.overlay else {
            return;
        };
        let next = match (popup.selected, down) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(i), true) => (i + 1).min(count - 1),
            (Some(i), false) => i.saturating_sub(1),
        };
        popup.selected = Some(next);
        popup.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn copy_folded_ref(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::CommitRefs(popup)) = &self.overlay else {
            return;
        };
        if let Some(item) = popup
            .fold
            .refs(&self.workspace.commits)
            .and_then(|refs| refs.get(index))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(item.name.clone()));
            self.notice = Some(tr!(WINDOW_COPIED_CLIPBOARD).into());
        }
        self.close_overlay(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Arc<Vec<Commit>> {
        let refs = [
            ("main", CommitRefKind::Head),
            ("codex/githalo-ux-polish", CommitRefKind::LocalBranch),
            ("v0.10.7", CommitRefKind::Tag),
        ]
        .into_iter()
        .map(|(name, kind)| CommitRef {
            name: name.into(),
            kind,
        })
        .collect();
        Arc::new(vec![Commit {
            oid: "c7ea2a18".into(),
            parents: vec![],
            subject: String::new(),
            author: String::new(),
            author_email: String::new(),
            date: String::new(),
            timestamp: None,
            refs,
        }])
    }

    #[test]
    fn folded_refs_are_only_the_hidden_part_of_this_commit() {
        let page = page();
        let mut fold = Fold {
            page: Arc::downgrade(&page),
            source: 0,
            skip: 1,
        };
        let refs = fold.refs(&page).unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].name, "codex/githalo-ux-polish");
        assert_eq!(refs[1].kind, CommitRefKind::Tag);
        fold.skip = 0;
        assert_eq!(fold.refs(&page).unwrap(), page[0].refs.as_slice());
        fold.skip = 3;
        assert!(fold.refs(&page).is_none());
    }

    #[test]
    fn folded_refs_reject_stale_page_even_with_same_oid_and_index() {
        let first = page();
        let fold = Fold {
            page: Arc::downgrade(&first),
            source: 0,
            skip: 1,
        };
        let mut next = page();
        Arc::make_mut(&mut next)[0].refs[1].name = "different".into();
        assert!(fold.refs(&next).is_none());
        drop(first);
        assert!(fold.page.upgrade().is_none());
    }

    #[test]
    fn left_badges_preserve_the_identifying_suffix_and_short_names() {
        let left_name = |name: &str, w| left_name(bounded_name(name).into(), w).to_string();
        for n in [1842, 1843] {
            let path = format!("feature/payment/checkout-refund-{n}");
            assert_eq!(left_name(&path, 180.), format!("feature/…/refund-{n}"));
        }
        assert_eq!(left_name("main", 90.), "main");
        assert_eq!(left_name("v0.10.20", 90.), "v0.10.20");
        assert_eq!(
            left_name("release/发布/版本-2", 130.),
            "release/发布/版本-2"
        );
        let long = format!("feature/{}/end-448", "a".repeat(100_000));
        let shown = left_name(&long, 140.);
        assert!(shown.len() <= 192 && shown.ends_with("end-448"));
    }

    #[test]
    fn folded_refs_bound_text_without_splitting_utf8() {
        let long = format!("prefix/{}/末尾", "远端分支".repeat(300));
        let row = bounded_name(&long);
        assert!(row.len() <= 192 && row.starts_with("prefix/") && row.ends_with("/末尾"));
        let shown = display_name(&long);
        assert!(shown.len() <= 1024 && shown.starts_with("prefix/") && shown.ends_with("/末尾"));
        assert_eq!(display_name("发布/一"), "发布/一");
    }
}
