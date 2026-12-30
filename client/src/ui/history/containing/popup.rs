//! Search and select a containing branch or tag without changing checkout.
use super::*;
use crate::ui::{
    Confirm, PaletteDown, PaletteUp,
    overlay::Overlay,
    text_field::{self, TextField},
};
use githalo::i18n::msg;
use gpui::{Entity, Focusable, anchored};
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    Branches,
    Tags,
}

struct Matches {
    // Identity ranges for the unfiltered case. No scan or allocation on open,
    // clearing the search, or switching between categories.
    indices: Option<Arc<Vec<usize>>>,
    branches: usize,
    total: usize,
}
impl Matches {
    fn all(source: &Source) -> Self {
        Self {
            indices: None,
            branches: source.branches,
            total: source.len(),
        }
    }
    fn filter(source: &Source, query: &str, cancel: &Weak<()>) -> Option<Self> {
        let mut hits = Vec::new();
        let mut branches = 0;
        let query = query.to_lowercase();
        for index in 0..source.len() {
            if index % 64 == 0 && cancel.strong_count() == 0 {
                return None;
            }
            if source.get(index)?.name.to_lowercase().contains(&query) {
                hits.push(index);
                if index < source.branches {
                    branches += 1;
                }
            }
        }
        Some(Self {
            branches,
            total: hits.len(),
            indices: Some(Arc::new(hits)),
        })
    }
    fn range(&self, scope: Scope) -> Range<usize> {
        match scope {
            Scope::All => 0..self.total,
            Scope::Branches => 0..self.branches,
            Scope::Tags => self.branches..self.total,
        }
    }
    fn index(&self, scope: Scope, row: usize) -> Option<usize> {
        let offset = self.range(scope).nth(row)?;
        self.indices
            .as_ref()
            .map_or(Some(offset), |v| v.get(offset).copied())
    }
}

pub(in crate::ui) struct ContainingPopup {
    source: Source,
    anchor: Point<Pixels>,
    input: Entity<TextField>,
    scope: Scope,
    hits: Matches,
    pending: Option<Arc<()>>,
    selected: usize,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
}

impl ContainingPopup {
    fn reset(&mut self) {
        self.selected = 0;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn item(&self, row: usize) -> Option<usize> {
        self.hits.index(self.scope, row)
    }

    fn search(&mut self, cx: &mut Context<DesktopView>) {
        self.pending = None;
        let query = self.input.read(cx).text().trim().to_owned();
        if query.is_empty() {
            self.hits = Matches::all(&self.source);
            self.reset();
        } else {
            let key = Arc::new(());
            let cancel = Arc::downgrade(&key);
            let current = cancel.clone();
            self.pending = Some(key);
            let source = self.source.clone();
            let executor = cx.background_executor().clone();
            cx.spawn(async move |view, cx| {
                executor.timer(Duration::from_millis(55)).await;
                if cancel.strong_count() == 0 {
                    return;
                }
                let Some(hits) = executor
                    .spawn(async move { Matches::filter(&source, &query, &cancel) })
                    .await
                else {
                    return;
                };
                let _ = view.update(cx, |view, cx| {
                    if current.strong_count() == 0 {
                        return;
                    }
                    if let Some(Overlay::ContainingRefs(popup)) = &mut view.overlay {
                        popup.pending = None;
                        popup.hits = hits;
                        popup.reset();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn result_row(
        &self,
        view: &DesktopView,
        row: usize,
        step: Pixels,
        pending: bool,
        cx: &Context<DesktopView>,
    ) -> Option<Stateful<Div>> {
        let index = self.item(row)?;
        let reference = self.source.get(index)?;
        let name = display_name(&reference.name);
        let marker = (reference.kind == CommitRefKind::Tag)
            .then(|| view.tag_locations.marker(&reference.name))
            .flatten();
        let hint = marker
            .as_ref()
            .map_or_else(|| name.clone(), |m| m.accessible(&name));
        let selected = row == self.selected;
        let input = self.input.clone();
        let source = self.source.clone();
        Some(
            div()
                .id(("containing-refs-item", index))
                .role(Role::Button)
                .aria_selected(selected)
                .aria_label(hint.clone())
                .tooltip(tooltip(hint))
                .w_full()
                .h(step)
                .rounded(px(4.))
                .flex()
                .items_center()
                .px(px(7.))
                .gap(px(4.))
                .when(selected, |d| d.bg(rgb(theme().active)))
                .when(!pending, |d| {
                    d.cursor_pointer().hover(|s| s.bg(rgb(theme().hover)))
                })
                .child(ref_overflow::label(reference))
                .when_some(marker, |d, m| d.child(m.render(index, true)))
                .when(!pending, |d| {
                    d.on_click(cx.listener(move |v, _, w, cx| {
                        if let Some(Overlay::ContainingRefs(p)) = &v.overlay
                            && p.input == input
                            && p.source.same_data(&source)
                            && p.item(row) == Some(index)
                        {
                            v.choose_containing_ref(row, w, cx);
                        }
                    }))
                }),
        )
    }

    pub(in crate::ui) fn panel(
        &self,
        view: &DesktopView,
        window: &Window,
        cx: &mut Context<DesktopView>,
    ) -> AnyElement {
        let t = theme();
        let title = tr_format!(LogRefList, oid = short_oid(&self.source.oid));
        let rem = window.rem_size();
        let viewport = window.viewport_size();
        let width = (rem * 24.).min(viewport.width - px(20.));
        let step = (rem * 1.8).ceil();
        let capacity = ((viewport.height - rem * 9. - px(24.)) / step)
            .floor()
            .clamp(1., 9.) as usize;
        let visible = capacity.min(self.source.len());
        let height = step * visible as f32;
        let count = self.hits.range(self.scope).len();
        let pending = self.pending.is_some() || !self.source.actionable(view);
        let tabs = diff_toggle_group().children(
            [
                (Scope::All, tr_format!(LogRefAll, count = self.hits.total)),
                (
                    Scope::Branches,
                    tr_format!(LogRefBranches, count = self.hits.branches),
                ),
                (
                    Scope::Tags,
                    tr_format!(LogRefTags, count = self.hits.total - self.hits.branches),
                ),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (scope, label))| {
                diff_toggle_option(("containing-refs-scope", i), scope == self.scope, true)
                    .aria_label(label.clone())
                    .child(elide(label))
                    .on_click(cx.listener(move |view, _, w, cx| {
                        if let Some(Overlay::ContainingRefs(popup)) = &mut view.overlay {
                            if popup.scope != scope {
                                popup.scope = scope;
                                popup.reset();
                            }
                            popup.input.focus_handle(cx).focus(w, cx);
                            cx.notify();
                        }
                    }))
            }),
        );
        let list = uniform_list(
            "containing-refs-results",
            count,
            cx.processor(move |v, range: Range<usize>, _, cx| {
                let Some(Overlay::ContainingRefs(popup)) = &v.overlay else {
                    return Vec::new();
                };
                range
                    .filter_map(|row| popup.result_row(v, row, step, pending, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .h_full()
        .flex_1()
        .min_w_0();
        let selected = self
            .item(self.selected)
            .and_then(|i| Some((i, self.source.get(i)?)));
        let hint = if pending {
            tr!(LOG_REF_FILTERING).to_owned()
        } else if let Some((i, reference)) = selected {
            let name = display_name(&reference.name);
            if i >= self.source.refs.len() {
                view.tag_locations
                    .marker(&reference.name)
                    .map_or_else(|| name.clone(), |m| m.accessible(&name))
            } else {
                if view
                    .workspace
                    .branch_filter
                    .as_ref()
                    .is_some_and(|f| *f == full_ref(reference))
                {
                    tr_format!(LogRefClear, name)
                } else {
                    tr_format!(LogRefApply, name)
                }
            }
        } else {
            String::new()
        };
        let panel = ref_overflow::card()
            .id("containing-refs-popup")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .key_context("CommitRefList")
            .track_focus(&view.overlay_focus)
            .tab_group()
            .occlude()
            .w(width)
            .p(px(8.))
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(rem * 1.45)
                    .px(px(4.))
                    .child(
                        elide(title)
                            .flex_1()
                            .text_size(rems(0.8))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(t.text)),
                    )
                    .child(
                        icon_button("close-containing-refs", Icon::Close, tr!(COMMON_CLOSE))
                            .size(rems(1.35))
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    ),
            )
            .child(self.input.clone())
            .child(div().flex().child(tabs))
            .child(
                div()
                    .flex()
                    .h(height)
                    .when(count == 0 && !pending, |d| {
                        d.items_center()
                            .justify_center()
                            .text_size(rems(0.78))
                            .text_color(rgb(t.muted))
                            .child(tr!(BRANCH_MENU_NO_MATCHING_BRANCHES_OR_TAGS))
                    })
                    .when(count > 0, |d| {
                        d.when(pending, |d| d.opacity(0.65)).child(list)
                    })
                    .when(count > visible, |d| {
                        d.child(
                            self.scrollbar.render(
                                div()
                                    .id("containing-refs-results-track")
                                    .w(TRACK)
                                    .h_full()
                                    .flex_shrink_0(),
                                self.scroll.clone(),
                                |_, _| {},
                                |_| None,
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .id("containing-ref-hint")
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .pt(px(5.))
                    .px(px(4.))
                    .h(rems(1.65))
                    .text_size(rems(0.73))
                    .text_color(rgb(t.muted))
                    .tooltip(tooltip(hint.clone()))
                    .child(elide(hint)),
            )
            .on_action(cx.listener(|v, _: &PaletteUp, _, cx| v.step_containing_ref(false, cx)))
            .on_action(cx.listener(|v, _: &PaletteDown, _, cx| v.step_containing_ref(true, cx)))
            .on_action(cx.listener(|v, _: &Confirm, w, cx| {
                if let Some(Overlay::ContainingRefs(p)) = &v.overlay {
                    v.choose_containing_ref(p.selected, w, cx);
                }
            }));
        anchored()
            .position(self.anchor)
            .snap_to_window_with_margin(px(8.))
            .child(div().py(rem * 0.9).child(panel))
            .into_any_element()
    }
}

impl DesktopView {
    pub(super) fn open_containing_popup(
        &mut self,
        anchor: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = Source::read(self);
        if !source.actionable(self) || source.len() == 0 {
            return;
        }
        self.remember_focus(w, cx);
        let input = cx.new(|cx| TextField::search(msg::LOG_REF_SEARCH, cx).with_char_limit(256));
        cx.subscribe(&input, |v, field, _: &text_field::Changed, cx| {
            if let Some(Overlay::ContainingRefs(p)) = &mut v.overlay
                && p.input == field
            {
                p.search(cx);
            }
        })
        .detach();
        input.focus_handle(cx).focus(w, cx);
        self.overlay = Some(Overlay::ContainingRefs(Box::new(ContainingPopup {
            hits: Matches::all(&source),
            source,
            input,
            anchor,
            scope: Scope::All,
            selected: 0,
            pending: None,
            scroll: UniformListScrollHandle::new(),
            scrollbar: ListScrollbar::default(),
        })));
        cx.notify();
    }

    pub(in crate::ui) fn sync_containing_popup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::ContainingRefs(p)) = &self.overlay else {
            return;
        };
        if !p.source.selected(self) || self.workspace.commit_refs_error.is_some() {
            self.close_overlay(w, cx);
            return;
        }
        let source = Source::read(self);
        if p.source.same_data(&source) || self.workspace.commit_refs_pending {
            return;
        }
        if source.len() == 0 {
            self.close_overlay(w, cx);
            return;
        }
        if let Some(Overlay::ContainingRefs(p)) = &mut self.overlay {
            p.source = source;
            p.hits = Matches::all(&p.source);
            p.search(cx);
        }
    }

    fn step_containing_ref(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(Overlay::ContainingRefs(p)) = &mut self.overlay else {
            return;
        };
        let n = p.hits.range(p.scope).len();
        if n == 0 || p.pending.is_some() {
            return;
        }
        p.selected = if down {
            (p.selected + 1).min(n - 1)
        } else {
            p.selected.saturating_sub(1)
        };
        p.scroll.scroll_to_item(p.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn choose_containing_ref(&mut self, row: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::ContainingRefs(p)) = &self.overlay else {
            return;
        };
        let Some(index) = p.item(row) else {
            return;
        };
        if p.pending.is_some() || !p.source.actionable(self) {
            return;
        }
        let source = p.source.clone();
        self.close_overlay(w, cx);
        self.apply_containing_ref(&source, index, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::sample;
    use super::*;
    #[test]
    fn containing_search_preserves_ref_kinds_order_and_remote_only_tags() {
        let source = sample();
        let all = Matches::all(&source);
        assert!(all.indices.is_none());
        assert_eq!(all.index(Scope::Branches, 0), Some(0));
        assert_eq!(all.index(Scope::Tags, 1), Some(4));
        let key = Arc::new(());
        let cancel = Arc::downgrade(&key);
        let hits = Matches::filter(&source, "ReLeAse", &cancel).unwrap();
        assert_eq!(hits.total, 4);
        assert_eq!(hits.branches, 2);
        assert_eq!(hits.index(Scope::Branches, 2), None);
        assert_eq!(hits.index(Scope::Tags, 2), None);
        for (row, path) in [
            "refs/heads/release",
            "refs/remotes/origin/release",
            "refs/tags/release",
        ]
        .iter()
        .enumerate()
        {
            let index = hits.index(Scope::All, row).unwrap();
            assert_eq!(&full_ref(source.get(index).unwrap()), path);
        }
        let remote = Matches::filter(&source, "远端", &cancel).unwrap();
        assert_eq!(remote.index(Scope::Tags, 0), Some(source.refs.len()));
        assert_eq!(remote.index(Scope::Branches, 0), None);
        assert_eq!(
            Matches::filter(&source, "absent", &cancel).unwrap().total,
            0
        );
        drop(key);
        assert!(Matches::filter(&source, "release", &cancel).is_none());
    }
}
