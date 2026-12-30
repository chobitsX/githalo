//! Containing refs belong to the detail selection. Graph decorations include
//! only direct refs and intentionally have a different action and lifetime.
use super::ref_overflow::display_name;
use super::*;
use gpui::{
    AvailableSpace, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Task,
    UniformListScrollHandle,
};
use std::time::Duration;

mod popup;
pub(in crate::ui) use popup::ContainingPopup;

const TRACK: Pixels = px(10.);
const REF_AREA: &str = "containing-ref-area";

#[derive(Clone)]
struct Source {
    worktree: Option<(WorktreeId, u64)>,
    oid: String,
    refs: Arc<Vec<CommitRef>>,
    extra: Option<Arc<Vec<CommitRef>>>,
    branches: usize,
}

impl Source {
    fn read(view: &DesktopView) -> Self {
        let frame = &view.history_details.frame;
        let oid = frame.primary().map(|c| c.oid.clone()).unwrap_or_default();
        let extra = view
            .tag_locations
            .extra
            .as_ref()
            .and_then(|x| x.direct.get(&oid))
            .cloned();
        Self {
            worktree: view.history_details.selection.worktree,
            oid,
            refs: frame.refs.clone(),
            extra,
            // The Git reader sorts the current branch first, then local and
            // remote branches, followed by tags. Extra remote refs are tags.
            branches: frame.refs.partition_point(|r| r.kind != CommitRefKind::Tag),
        }
    }

    fn len(&self) -> usize {
        self.refs.len() + self.extra.as_ref().map_or(0, |v| v.len())
    }

    fn get(&self, index: usize) -> Option<&CommitRef> {
        if index < self.refs.len() {
            self.refs.get(index)
        } else {
            self.extra.as_ref()?.get(index - self.refs.len())
        }
    }

    fn same_data(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.refs, &other.refs)
            && match (&self.extra, &other.extra) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    fn selected(&self, view: &DesktopView) -> bool {
        let w = &view.workspace;
        !view.history_details.holding
            && self.worktree.is_some()
            && self.worktree == w.active_target().map(|t| (t.id, t.path_revision))
            && matches!(w.selected_commits.as_slice(), [oid] if oid == &self.oid)
            && w.selected_commit.as_ref() == Some(&self.oid)
    }

    fn actionable(&self, view: &DesktopView) -> bool {
        self.selected(view)
            && !view.workspace.commit_refs_pending
            && view.workspace.commit_refs_error.is_none()
            && Arc::ptr_eq(&self.refs, &view.workspace.selected_commit_refs)
            && self.same_data(&Self::read(view))
    }
}

fn full_ref(reference: &CommitRef) -> String {
    let prefix = match reference.kind {
        CommitRefKind::Head | CommitRefKind::LocalBranch => "refs/heads/",
        CommitRefKind::RemoteBranch => "refs/remotes/",
        CommitRefKind::Tag => "refs/tags/",
    };
    format!("{prefix}{}", reference.name)
}

fn row_height(rem: Pixels) -> Pixels {
    (rem * COMMIT_REF_ROW_REMS).ceil()
}

fn capacity(height: Pixels, header: Pixels, row: Pixels) -> usize {
    ((height - header - COMMIT_REF_GAP) / row).floor().max(0.) as usize
}

// GPUI knows the final remaining space only after the message, actions and
// split constraints have been laid out. Lay out the list in that same pass,
// without a measurement frame, a feedback loop, or a partial last row.
struct Viewport {
    header: Div,
    more: Option<AnyElement>,
    list: Option<AnyElement>,
    row_count: usize,
    header_height: Pixels,
    row_height: Pixels,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
}

impl IntoElement for Viewport {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Viewport {
    type RequestLayoutState = ();
    type PrepaintState = AnyElement;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let slot = div()
            .h(self.header_height)
            .flex_shrink_0()
            .when(self.list.is_some(), |d| d.flex_grow(1.));
        (slot.into_any_element().request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let visible =
            capacity(bounds.size.height, self.header_height, self.row_height).min(self.row_count);
        let overflow = visible < self.row_count;
        let header = std::mem::replace(&mut self.header, div())
            .h(self.header_height)
            .w(bounds.size.width)
            .flex_shrink_0()
            .when(overflow, |row| row.children(self.more.take()));
        let mut section = div()
            .size_full()
            .flex()
            .flex_col()
            .gap(COMMIT_REF_GAP)
            .child(header);
        if visible > 0
            && let Some(list) = self.list.take()
        {
            // Include the inset in the hover group so crossing from a badge
            // to the thumb never hides it. Only opacity changes on hover.
            if overflow {
                section = section.w(bounds.size.width + TRACK).group(REF_AREA);
            }
            let rows = div()
                .flex()
                .w_full()
                .flex_shrink_0()
                .h(self.row_height * visible as f32)
                .child(list)
                .when(overflow, |d| {
                    d.child(
                        self.scrollbar.render(
                            div()
                                .id("containing-ref-track")
                                .w(TRACK)
                                .h_full()
                                .flex_shrink_0()
                                .when(
                                    !self.scrollbar.is_dragging() && !window.last_input_was_touch(),
                                    |track| {
                                        track.opacity(0.).group_hover(REF_AREA, |s| s.opacity(1.))
                                    },
                                ),
                            self.scroll.clone(),
                            |_, _| {},
                            |_| None,
                        ),
                    )
                });
            section = section.child(rows);
        }
        let mut child = section.into_any_element();
        child.prepaint_as_root(
            bounds.origin,
            bounds.size.map(AvailableSpace::Definite),
            window,
            cx,
        );
        child
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        child.paint(window, cx);
    }
}

#[derive(Clone)]
struct Wrapped {
    source: Source,
    rows: Rc<Vec<Range<usize>>>,
    height: Pixels,
}

// Cache geometry, never the names or an action. The workspace's own
// per-commit cache controls whether these weak identities can match again.
struct RecentRows {
    oid: String,
    refs: Weak<Vec<CommitRef>>,
    extra: Option<Weak<Vec<CommitRef>>>,
    font_size: Pixels,
    width: Pixels,
    widths: Arc<Vec<Pixels>>,
    rows: Rc<Vec<Range<usize>>>,
}

impl RecentRows {
    fn matches(&self, source: &Source, font_size: Pixels) -> bool {
        self.font_size == font_size
            && self.oid == source.oid
            && self.refs.as_ptr() == Arc::as_ptr(&source.refs)
            && self.extra.as_ref().map(Weak::as_ptr) == source.extra.as_ref().map(Arc::as_ptr)
    }
}

#[derive(Default)]
pub(super) struct ContainingRefLayout {
    recent: Vec<RecentRows>,
    source: Option<Source>,
    font_size: Pixels,
    width: Pixels,
    requested: Pixels,
    badge_widths: Option<Arc<Vec<Pixels>>>,
    wrapped: Option<Wrapped>,
    pending: Option<Arc<()>>,
    snap: Option<Task<()>>,
}

impl ContainingRefLayout {
    pub(super) fn leave_selection(&mut self, changed_worktree: bool) {
        let previous = std::mem::take(self);
        if changed_worktree {
            return;
        }
        self.recent = previous.recent;
        if let (Some(source), Some(wrapped), Some(widths)) =
            (previous.source, previous.wrapped, previous.badge_widths)
            && source.same_data(&wrapped.source)
            && source.len() <= 256
            && previous.width > px(0.)
        {
            self.recent.truncate(3);
            self.recent.insert(
                0,
                RecentRows {
                    oid: source.oid,
                    refs: Arc::downgrade(&source.refs),
                    extra: source.extra.as_ref().map(Arc::downgrade),
                    font_size: previous.font_size,
                    width: previous.width,
                    widths,
                    rows: wrapped.rows,
                },
            );
        }
    }

    fn begin(&mut self, source: &Source, font_size: Pixels, height: Pixels) {
        let mut recent = std::mem::take(&mut self.recent);
        let hit = recent
            .iter()
            .position(|entry| entry.matches(source, font_size))
            .map(|i| recent.remove(i));
        *self = Self {
            recent,
            source: Some(source.clone()),
            font_size,
            wrapped: self.wrapped.take(),
            ..Self::default()
        };
        if let Some(hit) = hit {
            self.badge_widths = Some(hit.widths);
            self.width = hit.width;
            self.wrapped = Some(Wrapped {
                source: source.clone(),
                rows: hit.rows,
                height,
            });
        }
    }

    fn top_item(&self, scroll: &UniformListScrollHandle) -> Option<(&Source, usize)> {
        let wrapped = self.wrapped.as_ref()?;
        let offset = -scroll.0.borrow().base_handle.offset().y;
        let row = (offset / wrapped.height).floor().max(0.) as usize;
        Some((&wrapped.source, wrapped.rows.get(row)?.start))
    }

    // Keep native precision scrolling. One cancellable timer watches the
    // offset until the gesture (or scrollbar drag) actually settles.
    fn snap_after_scroll(
        &mut self,
        view: &DesktopView,
        height: Pixels,
        cx: &mut Context<DesktopView>,
    ) {
        let scroll = &view.commit_refs_scroll;
        let mut y = -scroll.0.borrow().base_handle.offset().y;
        if self.snap.is_some() || (y - height * (y / height).round()).abs() < px(0.1) {
            return;
        }
        self.snap = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let again = view.update(cx, |view, cx| {
                    let scroll = &view.commit_refs_scroll;
                    let now = -scroll.0.borrow().base_handle.offset().y;
                    if now != y || view.history_details.refs_scrollbar.is_dragging() {
                        y = now;
                        return true;
                    }
                    view.history_details.containing_refs.borrow_mut().snap = None;
                    if ListScrollbar::apply_scroll_y(
                        scroll,
                        f32::from(height * (now / height).round()),
                    ) {
                        cx.notify();
                    }
                    false
                });
                if !matches!(again, Ok(true)) {
                    break;
                }
            }
        }));
    }
}

impl DesktopView {
    fn containing_ref_rows(
        &self,
        source: &Source,
        width: Pixels,
        rem: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<Wrapped> {
        let width = width.floor().max(px(1.));
        let font_size = rem * PILL_TEXT_REMS;
        let height = row_height(rem);
        let mut layout = self.history_details.containing_refs.borrow_mut();
        if layout.font_size != font_size
            || !layout.source.as_ref().is_some_and(|s| s.same_data(source))
        {
            // Preserve the previous coherent rows while measuring a refreshed
            // snapshot of the SAME selection. Selection changes reset the cache.
            layout.begin(source, font_size, height);
        }
        layout.requested = width;
        layout.snap_after_scroll(self, height, cx);
        if layout.width == width || layout.pending.is_some() {
            return layout.wrapped.clone();
        }
        let pending = Arc::new(());
        let current = Arc::downgrade(&pending);
        let cancel = current.clone();
        layout.pending = Some(pending);
        let text_system = cx.text_system().clone();
        let widths = layout.badge_widths.clone();
        let anchor = layout
            .top_item(&self.commit_refs_scroll)
            .filter(|(old, index)| *index > 0 && !old.same_data(source))
            .map(|(old, index)| (old.clone(), index));
        let source = source.clone();
        let input = source.clone();
        let background = cx.background_executor().spawn(async move {
            let widths = match widths {
                Some(widths) => widths,
                None => Arc::new(measure_containing_refs(
                    &input.refs,
                    input.extra.as_ref().map_or(&[][..], |v| v.as_slice()),
                    text_system,
                    font_size,
                    &cancel,
                )?),
            };
            let mut relocated = None;
            if let Some((old, index)) = anchor
                && let Some(item) = old.get(index)
            {
                for i in 0..input.len() {
                    if i % 256 == 0 && cancel.strong_count() == 0 {
                        return None;
                    }
                    if input.get(i) == Some(item) {
                        relocated = Some((index, i));
                        break;
                    }
                }
            }
            (cancel.strong_count() > 0)
                .then(|| (wrap_containing_refs(&widths, width), widths, relocated))
        });
        cx.spawn(async move |view, cx| {
            let Some((rows, widths, relocated)) = background.await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if current.strong_count() == 0 {
                    return;
                }
                let mut layout = view.history_details.containing_refs.borrow_mut();
                layout.pending = None;
                layout.badge_widths = Some(widths);
                // A new width may have arrived while measuring. Reuse the
                // widths but never install obsolete line breaks.
                if layout.requested == width {
                    if let Some((_, old)) = layout.top_item(&view.commit_refs_scroll) {
                        let anchor = relocated.filter(|(i, _)| *i == old).map_or(old, |(_, i)| i);
                        let next = rows
                            .partition_point(|range| range.end <= anchor)
                            .min(rows.len().saturating_sub(1));
                        view.commit_refs_scroll
                            .scroll_to_item_strict(next, ScrollStrategy::Top);
                    }
                    layout.width = width;
                    layout.wrapped = Some(Wrapped {
                        source,
                        rows: Rc::new(rows),
                        height,
                    });
                }
                cx.notify();
            });
        })
        .detach();
        layout.wrapped.clone()
    }

    pub(super) fn containing_refs_row(
        &self,
        width: Pixels,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let source = Source::read(self);
        let frame = &self.history_details.frame;
        let rem = px(16. * f32::from(self.ui_scale) / 100.);
        let height = row_height(rem);
        let header_height = (rem * 1.25).ceil().max(px(20.));
        let branches = source.branches;
        let tags = source.len() - branches;
        let error = frame.refs_error.clone();
        let retry = |details: Arc<str>, cx: &Context<Self>| {
            let snapshot = source.clone();
            text_button("retry-containing-refs", tr!(COMMON_RETRY), false)
                .h(height)
                .flex_shrink_0()
                .text_size(rems(0.72))
                .tooltip(tooltip(details.to_string()))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if snapshot.selected(v) {
                        v.workspace.retry_commit_refs();
                        v.sync_after_dispatch(cx);
                    }
                }))
        };
        let header = div()
            .flex()
            .gap(px(4.))
            .items_center()
            .min_w_0()
            .text_size(rems(0.73))
            .text_color(rgb(theme().muted));
        if source.len() == 0 || frame.refs_loading && source.refs.is_empty() {
            let status = if error.is_some() {
                tr!(LOG_REF_FAILED)
            } else if frame.refs_loading {
                if !self.history_details.delay.elapsed {
                    return div().h(height).flex_shrink_0().into_any_element();
                }
                tr!(LOG_CHECKING_CONTAINING_BRANCHES_ACTION)
            } else {
                tr!(LOG_NOT_ANY_BRANCH_OR_TAG)
            };
            return header
                .h(height)
                .flex_shrink_0()
                .child(icon(Icon::Branch, theme().subtle))
                .child(elide(status).flex_1())
                .when_some(error, |d, e| d.child(retry(e, cx)))
                .into_any_element();
        }
        let expanded = !compact && self.commit_refs_expanded;
        if expanded && tags > 0 && !self.history_details.holding {
            self.observe_visible_tags(cx);
        }
        let controls = (tags > 0).then(|| self.tag_controls(true, cx)).flatten();
        let narrow = width < rem * 18. + if controls.is_some() { px(110.) } else { px(0.) };
        let summary = containing_refs_summary(branches, tags, githalo::i18n::current_locale());
        let label = if narrow && branches > 0 && tags > 0 {
            format!(
                "{} · {}",
                tr_format!(LogRefBranches, count = branches),
                tr_format!(LogRefTags, count = tags)
            )
        } else {
            summary.clone()
        };
        let header = header
            .child(
                div()
                    .id("containing-refs-toggle")
                    .role(Role::Button)
                    .aria_label(summary.clone())
                    .aria_expanded(expanded)
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .min_w_0()
                    .flex_1()
                    .gap(px(4.))
                    .rounded(px(4.))
                    .h_full()
                    .map(Control::tool)
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme().subtle,
                    ))
                    .child(elide(label))
                    .tooltip(tooltip(summary))
                    .on_click(cx.listener(move |v, event: &gpui::ClickEvent, w, cx| {
                        if v.history_details.holding {
                            return;
                        }
                        if compact {
                            v.open_containing_popup(event.position(), w, cx);
                        } else {
                            v.commit_refs_expanded = !v.commit_refs_expanded;
                            v.save_preferences();
                            cx.notify();
                        }
                    })),
            )
            .children(controls)
            .when_some(error, |d, e| d.child(retry(e, cx)));
        let more = if frame.refs_error.is_some() || (!compact && !expanded) {
            None
        } else {
            let snapshot = source.clone();
            let button = if narrow {
                icon_button(
                    "view-containing-refs",
                    Icon::Maximize,
                    tr!(LOG_REF_VIEW_ALL),
                )
                .size(header_height)
            } else {
                div()
                    .id("view-containing-refs")
                    .role(Role::Button)
                    .tab_index(0)
                    .aria_label(tr!(LOG_REF_VIEW_ALL))
                    .flex()
                    .items_center()
                    .h_full()
                    .rounded(px(4.))
                    .px(px(4.))
                    .map(Control::tool)
                    .child(tr!(LOG_REF_VIEW_ALL))
            };
            Some(
                button
                    .flex_shrink_0()
                    .text_color(rgb(theme().brand_text))
                    .on_click(cx.listener(move |v, event: &gpui::ClickEvent, w, cx| {
                        if snapshot.actionable(v) {
                            v.open_containing_popup(event.position(), w, cx);
                        }
                    }))
                    .into_any_element(),
            )
        };
        let mut row_count = usize::from(compact);
        let list = expanded.then(|| {
            let wrapped = self.containing_ref_rows(&source, width, rem, cx);
            // Bound the cold preview to one known-fitting item while measuring.
            let Wrapped { source, rows, .. } = wrapped.unwrap_or_else(|| Wrapped {
                source: source.clone(),
                rows: Rc::new(std::iter::once(0..1).collect()),
                height,
            });
            row_count = rows.len();
            uniform_list(
                "containing-refs-list",
                rows.len(),
                cx.processor(move |v, range: Range<usize>, _, cx| {
                    range
                        .map(|row| {
                            div()
                                .h(height)
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(COMMIT_REF_GAP)
                                .overflow_hidden()
                                .children(
                                    rows[row]
                                        .clone()
                                        .map(|i| v.containing_ref_pill(&source, i, cx)),
                                )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.commit_refs_scroll)
            .h_full()
            .flex_1()
            .min_w_0()
            .into_any_element()
        });
        Viewport {
            header,
            more,
            list,
            row_count,
            header_height,
            row_height: height,
            scroll: self.commit_refs_scroll.clone(),
            scrollbar: self.history_details.refs_scrollbar.clone(),
        }
        .into_any_element()
    }

    fn containing_ref_pill(
        &self,
        source: &Source,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reference = source.get(index).expect("measured reference");
        let remote_only = index >= source.refs.len();
        let name = display_name(&reference.name);
        let active = !remote_only
            && self
                .workspace
                .branch_filter
                .as_ref()
                .is_some_and(|f| *f == full_ref(reference));
        let marker = (reference.kind == CommitRefKind::Tag)
            .then(|| self.tag_locations.marker(&reference.name))
            .flatten();
        let aria = marker
            .as_ref()
            .map_or_else(|| name.clone(), |m| m.accessible(&name));
        let hover_label = if remote_only {
            aria.clone()
        } else {
            tr_format!(LogClickFilterLog, name)
        };
        let has_marker = marker.is_some();
        let snapshot = source.clone();
        let pill = div()
            .id(("containing-ref-pill", index))
            .role(Role::Button)
            .aria_label(aria.clone())
            .tab_index(0)
            .max_w_full()
            .min_w_0()
            .rounded(px(4.))
            .when(active, |d| d.border_1().border_color(rgb(theme().brand)))
            .hover(|s| s.opacity(0.86))
            .tooltip(tooltip(aria.clone()))
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                view.set_hovered_hint(hovered.then(|| hover_label.clone()), cx);
            }))
            .focus_visible(|s| s.bg(rgb(theme().active)))
            .child(
                ref_pill_full(reference)
                    .when(
                        reference.kind == CommitRefKind::Tag && !has_marker,
                        |badge| {
                            badge
                                .flex()
                                .items_center()
                                .child(div().w(px(20.)).flex_shrink_0())
                        },
                    )
                    .when_some(marker, |badge, marker| {
                        badge
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(marker.render(index, true))
                    }),
            )
            .on_click(cx.listener(move |v, _, _, cx| v.apply_containing_ref(&snapshot, index, cx)));
        if has_marker || name.chars().count() > 24 {
            crate::ui::tag_locations::keyboard_hint(
                Control::custom(pill, true, rgb(theme().selected_pressed).into()),
                index,
                true,
                aria,
            )
        } else {
            pill.into_any_element()
        }
    }

    fn apply_containing_ref(&mut self, source: &Source, index: usize, cx: &mut Context<Self>) {
        if !source.actionable(self) {
            return;
        }
        let Some(reference) = source.get(index) else {
            return;
        };
        if index >= source.refs.len() {
            self.locate_remote_tag(&reference.name, cx);
        } else {
            let name = full_ref(reference);
            let next = (self.workspace.branch_filter.as_ref() != Some(&name)).then_some(name);
            self.dispatch(Action::SetBranchFilter(next), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn sample() -> Source {
        let item = |kind, name: &str| CommitRef {
            kind,
            name: name.to_owned(),
        };
        Source {
            worktree: Some((WorktreeId::new(1).unwrap(), 1)),
            oid: "a".repeat(40),
            refs: Arc::new(vec![
                item(CommitRefKind::Head, "main"),
                item(CommitRefKind::LocalBranch, "release"),
                item(CommitRefKind::RemoteBranch, "origin/release"),
                item(CommitRefKind::Tag, "release"),
            ]),
            extra: Some(Arc::new(vec![item(CommitRefKind::Tag, "远端/release-42")])),
            branches: 3,
        }
    }

    #[test]
    fn complete_rows_only_across_scale_and_tiny_viewports() {
        for rem in [px(13.), px(16.), px(20.8), px(24.)] {
            let step = row_height(rem);
            let header = (rem * 1.25).ceil();
            assert_eq!(capacity(px(0.), header, step), 0);
            for n in 1..=42 {
                let exact = header + COMMIT_REF_GAP + step * n as f32;
                assert_eq!(capacity(exact - px(1.), header, step), n - 1);
                assert_eq!(capacity(exact, header, step), n);
                assert_eq!(capacity(exact + px(1.), header, step), n);
            }
        }
    }

    #[test]
    fn revisits_reuse_geometry_only_for_an_identical_snapshot_and_font() {
        let source = sample();
        let font = px(12.);
        let height = px(23.);
        let widths = Arc::new(vec![px(40.); source.len()]);
        let rows = Rc::new(wrap_containing_refs(&widths, px(185.)));
        let mut layout = ContainingRefLayout {
            source: Some(source.clone()),
            font_size: font,
            width: px(185.),
            badge_widths: Some(widths.clone()),
            wrapped: Some(Wrapped {
                source: source.clone(),
                rows: rows.clone(),
                height,
            }),
            ..Default::default()
        };
        layout.leave_selection(false);
        assert_eq!(Arc::strong_count(&source.refs), 1);
        layout.begin(&source, px(15.), height);
        assert!(layout.wrapped.is_none());
        let mut other = source.clone();
        other.extra = None;
        layout.begin(&other, font, height);
        assert!(layout.wrapped.is_none());
        layout.begin(&source, font, height);
        assert!(Arc::ptr_eq(layout.badge_widths.as_ref().unwrap(), &widths));
        assert!(Rc::ptr_eq(&layout.wrapped.as_ref().unwrap().rows, &rows));
        layout.leave_selection(true);
        layout.begin(&source, font, height);
        assert!(layout.wrapped.is_none() && layout.badge_widths.is_none());
    }

    #[test]
    fn reflow_preserves_top_item_and_remote_replacements_invalidate_actions() {
        let source = sample();
        let mut refresh = source.clone();
        assert!(source.same_data(&refresh));
        refresh.extra = None;
        assert!(!source.same_data(&refresh));
        refresh = source.clone();
        refresh.refs = Arc::new(source.refs.as_ref().clone());
        assert!(!source.same_data(&refresh));
        let widths = [px(60.); 5];
        let narrow = wrap_containing_refs(&widths, px(125.));
        let wide = wrap_containing_refs(&widths, px(200.));
        let scroll = UniformListScrollHandle::new();
        scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), -px(46.)));
        let layout = ContainingRefLayout {
            wrapped: Some(Wrapped {
                source,
                rows: Rc::new(narrow),
                height: px(23.),
            }),
            ..Default::default()
        };
        let (_, top) = layout.top_item(&scroll).unwrap();
        assert_eq!(top, 4);
        assert_eq!(wide.partition_point(|row| row.end <= top), 1);
    }
}
