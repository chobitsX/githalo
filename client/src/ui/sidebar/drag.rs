//! The drag owns edge scrolling so recycling its source row cannot interrupt it.
use super::{
    DesktopView, DraggedRepo, GroupId, Icon, SidebarRow, WorktreeId, elide, icon_sized,
    sidebar_row_same_slot, theme,
};
use gpui::{
    App, Bounds, Context, Entity, ListOffset, ListState, Pixels, Point, Render, Subscription,
    WeakEntity, Window, div, prelude::*, px, rgb,
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) struct DropAnchor {
    id: WorktreeId,
    from: Option<GroupId>,
    to: Option<GroupId>,
    selected: Option<WorktreeId>,
    scroll: ListOffset,
    row_top: Pixels,
    insertion: Pixels,
}

#[derive(Clone, Copy)]
pub(super) struct Landing {
    pub(super) index: usize,
    pub(super) top: ListOffset,
    y: Pixels,
    height: Pixels,
}

impl DropAnchor {
    pub(super) fn capture(
        view: &DesktopView,
        dragged: &DraggedRepo,
        to: Option<GroupId>,
        window: &Window,
    ) -> Option<Self> {
        let list = &view.sidebar_list_state;
        let viewport = list.viewport_bounds();
        let pointer = window.mouse_position();
        let scroll = list.logical_scroll_top();
        // Only on mouse-up, stop at the hit row. Never retain a virtual row
        // index as the identity of the destination across an async write.
        for ix in scroll.item_ix..list.item_count() {
            let bounds = list.bounds_for_item(ix)?;
            if bounds.top() > pointer.y {
                break;
            }
            if bounds.bottom() <= pointer.y {
                continue;
            }
            let before = matches!(
                view.sidebar_board_cache.rows.get(ix),
                Some(SidebarRow::Repo { .. })
            ) && pointer.y < bounds.center().y;
            let row_top = bounds.top() - viewport.top();
            return Some(Self {
                id: dragged.id,
                from: dragged.from,
                to,
                selected: view.workspace.selected,
                scroll,
                row_top,
                insertion: if before {
                    row_top
                } else {
                    bounds.bottom() - viewport.top()
                },
            });
        }
        None
    }

    fn destination(&self, rows: &[SidebarRow]) -> Option<(usize, Pixels)> {
        let mut header = None;
        for (index, row) in rows.iter().enumerate() {
            match row {
                SidebarRow::GroupHeader { group_id, .. } if *group_id == self.to => {
                    header = Some((index, self.row_top));
                }
                SidebarRow::Repo {
                    id,
                    group,
                    nested_parent: None,
                    ..
                } if *id == self.id && *group == self.to => return Some((index, self.insertion)),
                _ => {}
            }
        }
        // Respect collapsed groups and folders instead of expanding them.
        header
    }

    pub(super) fn resolve(
        self,
        view: &DesktopView,
        rows: &[SidebarRow],
        stable: Option<ListOffset>,
    ) -> Option<Landing> {
        let list = &view.sidebar_list_state;
        let scroll = list.logical_scroll_top();
        // Respect any later navigation or manual scroll.
        if view.workspace.selected != self.selected
            || self.scroll.item_ix != scroll.item_ix
            || self.scroll.offset_in_item != scroll.offset_in_item
        {
            return None;
        }
        let member = |group| {
            view.workspace
                .groups
                .iter()
                .any(|g| g.id == group && g.members.contains(&self.id))
        };
        if member(self.from) || !member(self.to) {
            return None;
        }
        let (index, y) = self.destination(rows)?;
        let viewport = list.viewport_bounds();
        // If the rows leading to the insertion still fit, keep the exact
        // viewport. A partially visible new row needs only a minimal reveal.
        if let Some(top) = stable
            && let Some(count) = index.checked_sub(top.item_ix)
            && scroll.item_ix + count < list.item_count()
            && let Some(bounds) = list.bounds_for_item(scroll.item_ix + count)
            && bounds.top() < viewport.bottom()
            && let Some(old) = view
                .sidebar_board_cache
                .rows
                .get(scroll.item_ix..scroll.item_ix + count)
            && old
                .iter()
                .zip(&rows[top.item_ix..index])
                .all(|(a, b)| sidebar_row_same_slot(a, b))
        {
            return Some(Landing {
                index,
                top,
                y: px(0.),
                height: viewport.size.height,
            });
        }
        Some(Landing {
            index,
            top: ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            },
            y,
            height: viewport.size.height,
        })
    }
}

// A membership change may splice across the entire viewport. Preserve
// the first visible row by identity, including any scrolling since release.
pub(super) fn stable_top(
    old: &[SidebarRow],
    new: &[SidebarRow],
    top: ListOffset,
) -> Option<ListOffset> {
    let row = old.get(top.item_ix)?;
    let item_ix = new.iter().position(|r| sidebar_row_same_slot(row, r))?;
    Some(ListOffset { item_ix, ..top })
}

impl Landing {
    pub(super) fn pin(self, row: gpui::AnyElement) -> gpui::AnyElement {
        div()
            .w_full()
            .child(row)
            .on_children_prepainted(move |bounds, window, _| {
                let Some(mut rect) = bounds.first().copied() else {
                    return;
                };
                // Include the desired space above the landing in GPUI's reveal
                // request. It measures only enough preceding rows to fill that
                // space, and corrects the offset before the frame is painted.
                let space = self.y.min(self.height - rect.size.height).max(px(0.));
                rect.origin.y -= space;
                rect.size.height += space;
                window.request_autoscroll(rect);
            })
            .into_any_element()
    }
}

fn edge_speed(bounds: Bounds<Pixels>, pointer: Point<Pixels>, scale: f32) -> f32 {
    if !bounds.contains(&pointer) {
        return 0.;
    }
    let band = (32. * scale).min(f32::from(bounds.size.height) * 0.25);
    let above = f32::from(pointer.y - bounds.top());
    let below = f32::from(bounds.bottom() - pointer.y);
    let distance = above.min(below);
    if distance >= band {
        return 0.;
    }
    // A small nudge near the inner edge, up to 720 logical pixels/s at the rim.
    let depth = 1. - distance / band;
    let speed = (64. + 656. * depth * depth) * scale;
    if above < below { -speed } else { speed }
}

fn can_scroll(list: &ListState, speed: f32) -> bool {
    if speed < 0. {
        let top = list.logical_scroll_top();
        top.item_ix > 0 || top.offset_in_item > px(0.)
    } else if speed > 0. && list.item_count() > 0 {
        // The total height can be unknown for a lazy list. Only check the end row.
        list.bounds_for_item(list.item_count() - 1)
            .is_none_or(|last| last.bottom() > list.viewport_bounds().bottom() + px(0.5))
    } else {
        false
    }
}

struct Motion {
    down: bool,
    entered: Instant,
    last: Instant,
}

impl Motion {
    fn new(speed: f32, now: Instant) -> Self {
        Self {
            down: speed > 0.,
            entered: now,
            last: now,
        }
    }

    fn step(&mut self, speed: f32, now: Instant) -> Pixels {
        if self.down != (speed > 0.) {
            *self = Self::new(speed, now);
        }
        // Ease in for precise drops on the last visible row. Never catch up
        // by jumping several rows if the display misses a refresh.
        let ramp = (now.duration_since(self.entered).as_secs_f32() / 0.14).min(1.);
        let dt = now.duration_since(self.last).min(Duration::from_millis(32));
        self.last = now;
        px(speed * dt.as_secs_f32() * ramp)
    }
}

pub(super) struct DragRepoBadge {
    name: String,
    offset: Point<Pixels>,
    owner: WeakEntity<DesktopView>,
    motion: Option<Motion>,
    scheduled: bool,
    _escape: Subscription,
    _activation: Subscription,
}

impl DragRepoBadge {
    pub(super) fn start(
        owner: &WeakEntity<DesktopView>,
        name: &str,
        offset: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let source = window.window_handle();
        cx.new(|cx| Self {
            name: name.to_owned(),
            offset,
            owner: owner.clone(),
            motion: None,
            scheduled: false,
            _escape: cx.intercept_keystrokes(move |key, w, cx| {
                if key.keystroke.key == "escape"
                    && w.window_handle() == source
                    && cx.stop_active_drag(w)
                {
                    cx.stop_propagation();
                }
            }),
            _activation: cx.observe_window_activation(window, |_, w, cx| {
                if !w.is_window_active() {
                    cx.stop_active_drag(w);
                }
            }),
        })
    }

    fn speed(view: &DesktopView, w: &Window) -> f32 {
        if !view.window_active
            || !view.board_visible()
            || view.fullscreen_diff.is_some()
            || view.overlay.is_some()
            || view.popup_menu_kind.is_some()
        {
            return 0.;
        }
        let list = &view.sidebar_list_state;
        let speed = edge_speed(
            list.viewport_bounds(),
            w.mouse_position(),
            view.ui_scale as f32 / 100.,
        );
        if can_scroll(list, speed) { speed } else { 0. }
    }

    // GPUI paints the badge after laying out the list, even if the source
    // has scrolled out of view. Queue at most one outstanding frame.
    fn schedule(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let speed = Self::speed(owner.read(cx), window);
        if speed == 0. {
            self.motion = None;
            return;
        }
        self.motion
            .get_or_insert_with(|| Motion::new(speed, Instant::now()));
        if self.scheduled {
            return;
        }
        self.scheduled = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |w, cx| {
            let _ = weak.update(cx, |drag, cx| {
                drag.scheduled = false;
                let Some(owner) = drag.owner.upgrade() else {
                    return;
                };
                let view = owner.read(cx);
                let speed = Self::speed(view, w);
                if !cx.has_active_drag() || speed == 0. {
                    drag.motion = None;
                    return;
                }
                if let Some(motion) = &mut drag.motion {
                    view.sidebar_list_state
                        .scroll_by(motion.step(speed, Instant::now()));
                    App::notify(cx, owner.entity_id());
                }
            });
        });
    }
}

impl Render for DragRepoBadge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.schedule(window, cx);
        // Offset the label past the pointer so the drop target stays visible.
        div()
            .pl(self.offset.x + px(18.))
            .pt(self.offset.y + px(14.))
            .child(
                div()
                    .max_w(px(240.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .bg(rgb(theme().brand_bg))
                    .border_1()
                    .border_color(rgb(theme().brand))
                    .text_size(px(12.))
                    .text_color(rgb(theme().text))
                    .child(elide(self.name.clone()))
                    .when_some(self.motion.as_ref(), |badge, motion| {
                        let arrow = if motion.down {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronUp
                        };
                        badge.child(icon_sized(arrow, theme().brand_text, 14.))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::RepoFilterMode;
    use super::*;
    use githalo::registry::Registry;
    use gpui::{ListAlignment, point, size};

    #[test]
    fn only_the_two_inner_edges_scroll_and_speed_tracks_distance_and_scale() {
        let speed = |x: f32, y: f32, scale: f32| {
            let bounds = Bounds::new(point(px(7.), px(120.)), size(px(270.), px(400.)));
            edge_speed(bounds, point(px(x), px(y)), scale)
        };
        for (x, y) in [
            (6., 122.),
            (278., 518.),
            (20., 119.),
            (20., 521.),
            (50., 152.),
            (50., 488.),
            (80., 320.),
        ] {
            assert_eq!(speed(x, y, 1.), 0.);
        }
        let slow = speed(80., 493., 1.);
        let fast = speed(80., 517., 1.);
        assert!(slow > 0. && slow < fast && fast <= 720.);
        assert_eq!(speed(80., 123., 1.), -fast);
        assert_eq!(speed(80., 157., 1.), 0.);
        assert!(speed(80., 157., 1.3) < 0.);
        let short = Bounds::new(point(px(0.), px(0.)), size(px(30.), px(40.)));
        assert_eq!(edge_speed(short, point(px(8.), px(11.)), 1.), 0.);
    }

    #[test]
    fn stationary_drags_are_time_based_and_do_not_catch_up_or_coast_on_reversal() {
        let start = Instant::now();
        let distance = |hz: u32| {
            let mut motion = Motion::new(500., start);
            (1..=hz)
                .map(|n| {
                    let at = start + Duration::from_secs_f64(n as f64 / hz as f64);
                    f32::from(motion.step(500., at))
                })
                .sum::<f32>()
        };
        assert!((distance(60) - distance(120)).abs() < 3.);
        let mut motion = Motion::new(500., start);
        assert!(motion.step(500., start + Duration::from_secs(1)) <= px(16.01));
        assert_eq!(
            motion.step(-500., start + Duration::from_millis(1010)),
            px(0.)
        );
        assert!(motion.step(-500., start + Duration::from_millis(1020)) < px(0.));
    }

    #[test]
    fn an_empty_list_and_the_first_row_do_not_request_more_upward_frames() {
        let list = ListState::new(0, ListAlignment::Top, px(240.));
        assert!(!can_scroll(&list, 500.));
        assert!(!can_scroll(&list, -500.));
        list.reset_with_uniform_height(1_000, px(34.));
        assert!(!can_scroll(&list, -500.));
        list.scroll_by(px(12.));
        assert!(can_scroll(&list, -500.));
        list.scroll_by(px(-12.));
        assert!(!can_scroll(&list, -500.));
    }

    fn member(id: WorktreeId, group: GroupId) -> SidebarRow {
        SidebarRow::Repo {
            line: None,
            id,
            group: Some(group),
            detail: None,
            nested_parent: None,
            selected: false,
            nested_total: 0,
            nested_diverged: 0,
            nested_dirty: 0,
            nested_expanded: false,
            matched_self: true,
            filtered_child_matches: 0,
            filter_mode: RepoFilterMode::All,
            filtering: false,
        }
    }

    #[test]
    fn cross_group_landing_uses_the_destination_copy_or_its_collapsed_header() {
        let mut db = Registry::open(std::path::Path::new(":memory:")).unwrap();
        let from = db.create_group("A").unwrap();
        let to = db.create_group("B").unwrap();
        let other = db.create_group("C").unwrap();
        let id = WorktreeId::new(1).unwrap();
        let anchor = DropAnchor {
            id,
            from: Some(from),
            to: Some(to),
            selected: None,
            scroll: ListOffset::default(),
            row_top: px(220.),
            insertion: px(255.),
        };
        let mut rows = vec![member(id, other)];
        assert_eq!(anchor.destination(&rows), None);
        rows.push(SidebarRow::GroupHeader {
            group_id: Some(to),
            group_index: 1,
            visible_member_count: 1,
            total_member_count: 1,
            filtering: false,
            expanded: false,
            has_members: true,
        });
        assert_eq!(anchor.destination(&rows), Some((1, px(220.))));
        rows.push(member(id, to));
        assert_eq!(anchor.destination(&rows), Some((2, px(255.))));
        let old = vec![member(id, from), member(id, other)];
        let top = ListOffset {
            item_ix: 1,
            offset_in_item: px(13.5),
        };
        let adjusted = stable_top(&old, &rows, top).unwrap();
        assert_eq!(adjusted.item_ix, 0);
        assert_eq!(adjusted.offset_in_item, top.offset_in_item);
        assert!(stable_top(&old, &rows, ListOffset::default()).is_none());
    }
}
