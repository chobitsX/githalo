//! Titlebar feedback. The three buttons share one clock and keep stable hit targets.
use super::{DesktopView, theme};
use crate::ui::components::{Icon, icon};
use crate::ui::hover_fade::{HoverFade, ease_out};
use githalo::worktree::WorktreeId;
use gpui::{
    Context, Div, FontWeight, PathBuilder, Stateful, Task, Window, canvas, div, linear_color_stop,
    linear_gradient, point, prelude::*, px, rems, rgb,
};
use std::time::{Duration, Instant};

const ENTER: Duration = Duration::from_millis(100);
const EXIT: Duration = Duration::from_millis(80);
const FADE_OUT: Duration = Duration::from_millis(160);
const REVOLUTION: Duration = Duration::from_millis(900);
const TICK: Duration = Duration::from_millis(40);

#[derive(Default)]
struct Activity {
    started: Option<Instant>,
    stopped: Option<Instant>,
}

#[derive(Default, Clone, Copy)]
pub(in crate::ui) struct Motion {
    pub(in crate::ui) opacity: f32,
    angle: f32,
}

impl Activity {
    fn sample(&mut self, busy: bool, animate: bool, now: Instant) -> Motion {
        if !animate {
            *self = Self::default();
            return Motion {
                opacity: if busy { 1. } else { 0. },
                angle: 0.,
            };
        }
        if busy && self.stopped.take().is_some() {
            self.started = None;
        }
        if busy {
            self.started.get_or_insert(now);
        }
        let Some(start) = self.started else {
            return Motion::default();
        };
        let elapsed = now.saturating_duration_since(start);
        let opacity = if busy {
            // Give feedback on the press frame, even for a very quick check.
            0.5 + 0.5 * ease_out(elapsed, ENTER)
        } else {
            let end = *self.stopped.get_or_insert(now);
            let fade = 1. - ease_out(now.saturating_duration_since(end), FADE_OUT);
            if fade <= 0. {
                *self = Self::default();
                return Motion::default();
            }
            fade
        };
        let angle =
            std::f32::consts::TAU * (elapsed.as_secs_f32() / REVOLUTION.as_secs_f32()).fract();
        Motion { opacity, angle }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum SyncAction {
    Fetch,
    Pull,
    Push,
}

#[derive(Default)]
pub(in crate::ui) struct SyncHover {
    hovered: Option<SyncAction>,
    fades: [HoverFade; 3],
    owner: Option<WorktreeId>,
    activity: [Activity; 3],
    clock: Option<Task<()>>,
    busy: bool,
}

impl SyncHover {
    fn update(&mut self, action: SyncAction, over: bool) {
        if over {
            self.hovered = Some(action);
        } else if self.hovered == Some(action) {
            self.hovered = None;
        }
    }

    fn sample(&mut self, enabled: [bool; 3], animate: bool, now: Instant) -> [f32; 3] {
        std::array::from_fn(|i| {
            let hot = enabled[i] && self.hovered.is_some_and(|a| a as usize == i);
            self.fades[i].opacity(hot, animate && enabled[i], now, ENTER, EXIT)
        })
    }

    pub(in crate::ui) fn busy(&self) -> bool {
        self.busy
    }

    pub(in crate::ui) fn pause(&mut self) {
        self.clock = None;
        self.activity = Default::default();
    }

    pub(in crate::ui) fn frame(
        &mut self,
        owner: WorktreeId,
        enabled: [bool; 3],
        busy: [bool; 3],
        animate: bool,
        window: &Window,
        cx: &mut Context<DesktopView>,
    ) -> ([f32; 3], [Motion; 3]) {
        self.busy = busy.contains(&true);
        if self.owner.replace(owner) != Some(owner) {
            self.pause();
        }
        let now = Instant::now();
        let hover = self.sample(enabled, animate, now);
        if self.fades.iter().any(HoverFade::running) {
            window.request_animation_frame();
        }
        let motion = std::array::from_fn(|i| self.activity[i].sample(busy[i], animate, now));
        // Continuous feedback is capped, even on high refresh rate displays.
        // Ordinary status updates and input already trigger their own draws.
        if !self.activity.iter().any(|a| a.started.is_some()) {
            self.clock = None;
        } else if self.clock.is_none() {
            self.clock = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor().timer(TICK).await;
                let _ = weak.update(cx, |view, cx| {
                    // Let the next paint request its own tick. Slow frames
                    // never accumulate a backlog of redraws.
                    view.sync_hover.clock = None;
                    cx.notify();
                });
            }));
        }
        (hover, motion)
    }
}

impl SyncAction {
    pub(in crate::ui) fn id(self) -> &'static str {
        match self {
            Self::Fetch => "refresh-current",
            Self::Pull => "pull-current",
            Self::Push => "push-current",
        }
    }

    pub(in crate::ui) fn style(
        self,
        button: Stateful<Div>,
        opacity: f32,
        enabled: bool,
        cx: &Context<DesktopView>,
    ) -> Stateful<Div> {
        let t = theme();
        button
            .on_hover(cx.listener(move |view, over: &bool, window, cx| {
                view.sync_hover
                    .update(self, *over && !window.last_input_was_touch());
                if enabled {
                    cx.notify();
                }
            }))
            .when(enabled, |b| {
                b.tab_index(0)
                    .cursor_pointer()
                    .when(opacity > 0., |b| {
                        let (top, bottom) = if githalo::theme::is_light() {
                            (t.panel, t.active)
                        } else {
                            (t.hover, t.brand_bg)
                        };
                        b.bg(linear_gradient(
                            180.,
                            linear_color_stop(rgb(top), 0.),
                            linear_color_stop(rgb(bottom), 1.),
                        )
                        .opacity(opacity * 0.80))
                    })
                    .focus_visible(move |s| s.bg(rgb(t.active)).text_color(rgb(t.brand_text)))
                    .active(move |s| s.bg(rgb(t.active_border).opacity(0.42)))
            })
    }

    /// Only the leading glyph changes. Label position, button bounds and
    /// adjacent hit targets do not depend on count, progress or state.
    pub(in crate::ui) fn glyph(
        self,
        color: u32,
        badge: Option<(String, u32, u32, u32)>,
        motion: Motion,
    ) -> Div {
        let slot = div()
            .relative()
            .w(rems(2.25))
            .h(rems(1.25))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center();
        let symbol = match self {
            Self::Fetch => Icon::Fetch,
            Self::Pull => Icon::Download,
            Self::Push => Icon::Upload,
        };
        let alpha = motion.opacity;
        // Don't superimpose the count and ring on the initial press.
        slot.when(alpha < 0.5, |slot| {
            let item = match badge {
                Some((text, bg, border, fg)) => {
                    let compact = text.len() > 2;
                    let arrow = if self == Self::Pull { "↓" } else { "↑" };
                    div()
                        .flex_shrink_0()
                        .rounded(px(5.))
                        .px(rems(if compact { 0.08 } else { 0.20 }))
                        .py(px(0.5))
                        .bg(rgb(bg))
                        .border_1()
                        .border_color(rgb(border))
                        .text_size(rems(if compact { 0.56 } else { 0.67 }))
                        .line_height(rems(0.92))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(fg))
                        .child(format!("{arrow}{text}"))
                }
                None => div().flex().child(icon(symbol, color)),
            };
            slot.child(item.opacity(1. - 2. * alpha))
        })
        .when(alpha >= 0.5, |slot| {
            slot.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let radius = bounds.size.height * 0.30;
                        let stroke = bounds.size.height * 0.089;
                        let pos = |a: f32| center + point(radius * a.sin(), -radius * a.cos());
                        let arc = |start: f32, amount: f32| {
                            let mut builder = PathBuilder::stroke(stroke);
                            builder.move_to(pos(start));
                            builder.arc_to(
                                point(radius, radius),
                                px(0.),
                                amount > std::f32::consts::PI,
                                true,
                                pos(start + amount),
                            );
                            builder.build()
                        };
                        if let Ok(track) = arc(0., std::f32::consts::TAU - 0.01) {
                            window.paint_path(track, rgb(color).opacity(alpha * 0.22));
                        }
                        if let Ok(path) = arc(motion.angle, std::f32::consts::PI * 1.32 * alpha) {
                            window.paint_path(path, rgb(color).opacity(alpha));
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        })
    }

    pub(in crate::ui) fn indicator(color: u32, percent: u8) -> Div {
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .w(gpui::relative(f32::from(percent.min(100)) / 100.))
            .h(px(2.))
            .bg(rgb(color))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_progress_and_count_changes_do_not_resize_the_toolbar() {
        let mut empty = SyncAction::Pull.glyph(0, None, Motion::default());
        let slot = empty.style();
        assert!(slot.size.width.is_some() && slot.size.height.is_some());
        assert_eq!(slot.flex_shrink, Some(0.));
        for count in ["1", "12", "123", "999+"] {
            for opacity in [0., 0.5, 1.] {
                let mut glyph = SyncAction::Push.glyph(
                    0,
                    Some((count.to_owned(), 0, 0, 0)),
                    Motion { opacity, angle: 1. },
                );
                assert_eq!(glyph.style().size, slot.size);
            }
        }
        for p in [0, 9, 100] {
            let mut line = SyncAction::indicator(0, p);
            assert_eq!(line.style().position, Some(gpui::Position::Absolute));
        }
    }

    #[test]
    fn activity_is_immediate_continuous_and_stops_after_fading() {
        let mut a = Activity::default();
        let t = Instant::now();
        let start = a.sample(true, true, t);
        assert!(start.opacity > 0.);
        let mid = a.sample(true, true, t + ENTER);
        assert_ne!(mid.angle, start.angle);
        assert_eq!(mid.opacity, 1.);
        let stop = t + REVOLUTION;
        assert_eq!(a.sample(false, true, stop).opacity, 1.);
        let ending = a.sample(false, true, stop + FADE_OUT / 2);
        assert!(ending.opacity > 0. && ending.opacity < 1.);
        assert_eq!(a.sample(false, true, stop + FADE_OUT).opacity, 0.);
        assert!(a.started.is_none());
    }

    #[test]
    fn occlusion_halts_the_clock_without_losing_busy_state() {
        let mut strip = SyncHover {
            busy: true,
            ..Default::default()
        };
        strip.activity[SyncAction::Push as usize].sample(true, true, Instant::now());
        strip.pause();
        assert!(strip.busy());
        assert!(strip.clock.is_none() && strip.activity.iter().all(|a| a.started.is_none()));
    }

    #[test]
    fn reduced_motion_retains_feedback_without_a_clock() {
        let mut a = Activity::default();
        let t = Instant::now();
        a.sample(true, true, t);
        assert_eq!(a.sample(true, false, t + ENTER).opacity, 1.);
        assert!(a.started.is_none());
        assert_eq!(a.sample(false, false, t + ENTER).opacity, 0.);
    }

    #[test]
    fn transition_stops_at_rest_and_fades_out_faster() {
        let start = Instant::now();
        let mut motion = SyncHover::default();
        let all = [true; 3];
        motion.update(SyncAction::Pull, true);
        assert_eq!(motion.sample(all, true, start), [0.; 3]);
        let middle = motion.sample(all, true, start + ENTER / 2);
        assert!(middle[1] > 0. && middle[1] < 1.);
        assert_eq!(motion.sample(all, true, start + ENTER), [0., 1., 0.]);
        assert!(!motion.fades.iter().any(HoverFade::running));
        motion.update(SyncAction::Pull, false);
        motion.sample(all, true, start + ENTER);
        assert_eq!(motion.sample(all, true, start + ENTER + EXIT), [0.; 3]);
        assert!(!motion.fades.iter().any(HoverFade::running));
    }

    #[test]
    fn switching_buttons_ignores_out_of_order_leave_and_reverses_in_place() {
        let start = Instant::now();
        let all = [true; 3];
        let mut motion = SyncHover::default();
        motion.update(SyncAction::Fetch, true);
        motion.sample(all, true, start);
        let t = start + ENTER / 3;
        let before = motion.sample(all, true, t);
        motion.update(SyncAction::Push, true);
        motion.update(SyncAction::Fetch, false);
        assert_eq!(motion.sample(all, true, t), before);
        let t = t + EXIT / 3;
        let during = motion.sample(all, true, t);
        assert!(during[0] < before[0] && during[2] > 0.);
        motion.update(SyncAction::Fetch, true);
        assert_eq!(motion.sample(all, true, t), during);
        assert_eq!(motion.sample(all, true, t + ENTER), [1., 0., 0.]);
        assert!(!motion.fades.iter().any(HoverFade::running));
    }

    #[test]
    fn disabled_actions_and_reduced_motion_do_not_schedule_frames() {
        let start = Instant::now();
        let mut motion = SyncHover::default();
        motion.update(SyncAction::Push, true);
        motion.sample([true; 3], true, start);
        assert_eq!(
            motion.sample([true, false, false], true, start + ENTER / 2),
            [0.; 3]
        );
        assert!(!motion.fades.iter().any(HoverFade::running));
        assert_eq!(motion.sample([true; 3], false, start + ENTER), [0., 0., 1.]);
        assert!(!motion.fades.iter().any(HoverFade::running));
        motion.update(SyncAction::Push, false);
        assert_eq!(motion.sample([true; 3], false, start + ENTER), [0.; 3]);
        assert!(!motion.fades.iter().any(HoverFade::running));
    }
}
