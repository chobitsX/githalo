//! The titlebar actions share one frame request, even when moving between them.
use super::{DesktopView, theme};
use crate::ui::hover_fade::HoverFade;
use gpui::{
    Context, Div, Stateful, Window, linear_color_stop, linear_gradient, prelude::*, px, rgb,
};
use std::time::{Duration, Instant};

const ENTER: Duration = Duration::from_millis(100);
const EXIT: Duration = Duration::from_millis(80);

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

    pub(in crate::ui) fn frame(
        &mut self,
        enabled: [bool; 3],
        animate: bool,
        window: &Window,
    ) -> [f32; 3] {
        let opacity = self.sample(enabled, animate, Instant::now());
        if self.fades.iter().any(HoverFade::running) {
            window.request_animation_frame();
        }
        opacity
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
                    .h_full()
                    .rounded_t(px(6.))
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
