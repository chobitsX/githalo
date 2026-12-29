//! One decorative layer behind the local tabs. Selection and hit targets are
//! always the current layout. Only the background moves between tabs.
use super::*;
use crate::ui::hover_fade::{HoverFade, ease_out};
use gpui::{Bounds, HitboxBehavior, canvas, fill, point, size};
use std::time::{Duration, Instant};

const SLIDE: Duration = Duration::from_millis(145);
const FADE: Duration = Duration::from_millis(90);

#[derive(Clone, Copy)]
struct Slide {
    start: Instant,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
}

impl Slide {
    fn at(self, now: Instant) -> Bounds<Pixels> {
        let t = ease_out(now.saturating_duration_since(self.start), SLIDE);
        let mut rect = self.to;
        rect.origin.x = self.from.left() + (self.to.left() - self.from.left()) * t;
        rect.size.width = self.from.size.width + (self.to.size.width - self.from.size.width) * t;
        rect
    }
}

#[derive(Default)]
pub(crate) struct PanelHighlight {
    active: Option<Panel>,
    rect: Option<Bounds<Pixels>>,
    slide: Option<Slide>,
    bounds: Vec<Bounds<Pixels>>,
    hover: [HoverFade; 5],
    pressed: Option<usize>,
}

impl PanelHighlight {
    pub(in crate::ui) fn cancel_press(&mut self) {
        self.pressed = None;
    }

    fn pressed_tab(&self, mouse: gpui::Point<Pixels>, hovered: bool) -> Option<usize> {
        self.pressed.filter(|i| {
            hovered
                && self
                    .bounds
                    .get(i + 1)
                    .is_some_and(|rect| rect.contains(&mouse))
        })
    }

    fn select(
        &mut self,
        panel: Panel,
        next: Bounds<Pixels>,
        animate: bool,
        now: Instant,
    ) -> Bounds<Pixels> {
        if !animate
            || self
                .rect
                .is_none_or(|r| r.top() != next.top() || r.size.height != next.size.height)
        {
            self.slide = None;
        } else if self.active != Some(panel) {
            // A second click during motion continues from the current position.
            self.slide = self.rect.map(|rect| Slide {
                start: now,
                from: self.slide.map_or(rect, |m| m.at(now)),
                to: next,
            });
        } else if self.rect != Some(next) {
            // Resize, scale and language changes are layout, not navigation.
            self.slide = None;
        }
        self.active = Some(panel);
        self.rect = Some(next);
        self.slide = self
            .slide
            .filter(|m| now.saturating_duration_since(m.start) < SLIDE);
        self.slide.map_or(next, |m| m.at(now))
    }
}

pub(super) fn strip(
    tabs: [(Panel, gpui::Stateful<Div>); 5],
    active: Panel,
    motion: Rc<RefCell<PanelHighlight>>,
    animate: bool,
) -> Div {
    let index = tabs.iter().position(|(id, _)| *id == active).unwrap_or(0);
    let geometry = motion.clone();
    let down = motion.clone();
    let up = motion.clone();
    let outside = motion.clone();
    let background = canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, cx| {
            let mut state = motion.borrow_mut();
            // The first child is the absolute background canvas.
            let Some(active_rect) = state.bounds.get(index + 1).copied() else {
                return;
            };
            let mouse = window.mouse_position();
            let hovered = hitbox.is_hovered(window)
                && !cx.has_active_drag()
                && !window.last_input_was_touch();
            let now = Instant::now();
            let selected = state.select(active, active_rect, animate, now);
            let height = window.rem_size() * 1.64;
            let mut paint = |rect: Bounds<Pixels>, color: u32, alpha: f32| {
                let pos = point(rect.left(), rect.center().y - height * 0.5);
                let area = Bounds::new(pos, size(rect.size.width, height));
                window
                    .paint_quad(fill(area, rgb(color).opacity(alpha)).corner_radii(height * 0.36));
            };
            let mut running = state.slide.is_some();
            let pressed = state.pressed_tab(mouse, hovered);
            let PanelHighlight { bounds, hover, .. } = &mut *state;
            for (i, (entry, rect)) in hover.iter_mut().zip(bounds.iter().skip(1)).enumerate() {
                let opacity = entry.opacity(
                    hovered && i != index && rect.contains(&mouse),
                    animate,
                    now,
                    FADE,
                    FADE,
                );
                if opacity > 0. {
                    paint(*rect, theme().control_hover, opacity);
                }
                running |= entry.running();
            }
            paint(selected, theme().active, 1.);
            if let Some(i) = pressed {
                paint(
                    bounds[i + 1],
                    if i == index {
                        theme().selected_pressed
                    } else {
                        theme().control_pressed
                    },
                    1.,
                );
            }
            if running {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .inset_0();
    div()
        .flex()
        .relative()
        .items_center()
        .gap(px(3.))
        .flex_shrink_0()
        // The five tabs share a single animated capsule. Keep the visual
        // press inside it without shrinking their full-height hit targets.
        .on_mouse_down(MouseButton::Left, move |e, w, _| {
            let mut state = down.borrow_mut();
            state.pressed = state
                .bounds
                .iter()
                .skip(1)
                .position(|r| r.contains(&e.position));
            w.refresh();
        })
        .capture_any_mouse_up(move |e, w, _| {
            if e.button == MouseButton::Left && up.borrow_mut().pressed.take().is_some() {
                w.refresh();
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, w, _| {
            if outside.borrow_mut().pressed.take().is_some() {
                w.refresh();
            }
        })
        .on_children_prepainted(move |bounds, _, _| geometry.borrow_mut().bounds = bounds)
        .child(background)
        .children(tabs.into_iter().map(|(_, tab)| tab))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(x: f32, w: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(80.)), size(px(w), px(40.)))
    }

    #[test]
    fn panel_press_follows_only_the_original_hit_target_until_release() {
        let mut state = PanelHighlight {
            bounds: vec![tab(0., 150.), tab(0., 70.), tab(72., 78.)],
            pressed: Some(1),
            ..Default::default()
        };
        let target = state.bounds[2].center();
        assert_eq!(state.pressed_tab(target, true), Some(1));
        assert_eq!(state.pressed_tab(state.bounds[1].center(), true), None);
        assert_eq!(state.pressed_tab(target, false), None);
        assert_eq!(state.pressed_tab(target, true), Some(1));
        state.cancel_press();
        assert_eq!(state.pressed_tab(target, true), None);
    }

    #[test]
    fn rapid_reselection_starts_from_the_moving_highlight_and_settles() {
        let t = Instant::now();
        let mut motion = PanelHighlight::default();
        let files = tab(0., 64.);
        let commit = tab(110., 90.);
        let log = tab(64., 46.);
        assert_eq!(motion.select(Panel::ProjectFiles, files, true, t), files);
        assert!(motion.slide.is_none());
        assert_eq!(motion.select(Panel::Commit, commit, true, t), files);
        let halfway = t + SLIDE / 2;
        let mid = motion.select(Panel::Commit, commit, true, halfway);
        assert!(mid.left() > files.left() && mid.left() < commit.left());
        assert!(mid.size.width > files.size.width && mid.size.width < commit.size.width);
        assert_eq!(motion.select(Panel::Repositories, log, true, halfway), mid);
        assert_eq!(
            motion.select(Panel::Repositories, log, true, halfway + SLIDE),
            log
        );
        assert!(motion.slide.is_none());
    }

    #[test]
    fn layout_changes_and_reduced_motion_snap_to_the_current_tab() {
        let t = Instant::now();
        let mut motion = PanelHighlight::default();
        motion.select(Panel::ProjectFiles, tab(0., 56.), true, t);
        motion.select(Panel::Stash, tab(280., 90.), true, t);
        let compact = tab(205., 67.);
        assert_eq!(motion.select(Panel::Stash, compact, true, t), compact);
        assert!(motion.slide.is_none());
        let commit = tab(98., 64.);
        assert_eq!(motion.select(Panel::Commit, commit, false, t), commit);
        assert!(motion.slide.is_none());
    }

    #[test]
    fn hover_reverses_without_jumping_and_stops_requesting_frames() {
        let start = Instant::now();
        let mut h = HoverFade::default();
        assert_eq!(h.opacity(true, true, start, FADE, FADE), 0.);
        let t = start + FADE / 2;
        let mid = h.opacity(true, true, t, FADE, FADE);
        assert!(mid > 0. && mid < 1.);
        assert_eq!(h.opacity(false, true, t, FADE, FADE), mid);
        assert_eq!(h.opacity(false, true, t + FADE, FADE, FADE), 0.);
        assert!(!h.running());
        assert_eq!(h.opacity(true, false, t + FADE, FADE, FADE), 1.);
        assert!(!h.running());
    }
}
