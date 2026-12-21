//! Reversible hover fade. Only the caller schedules frames, once per strip.
use std::time::{Duration, Instant};

pub(super) fn ease_out(elapsed: Duration, duration: Duration) -> f32 {
    let t = (elapsed.as_secs_f32() / duration.as_secs_f32()).min(1.);
    1. - (1. - t).powi(3)
}

#[derive(Clone, Copy, Default)]
pub(super) struct HoverFade {
    since: Option<Instant>,
    from: f32,
    visible: bool,
}

impl HoverFade {
    pub(super) fn running(&self) -> bool {
        self.since.is_some()
    }

    pub(super) fn opacity(
        &mut self,
        visible: bool,
        animate: bool,
        now: Instant,
        enter: Duration,
        exit: Duration,
    ) -> f32 {
        let end = if self.visible { 1. } else { 0. };
        let duration = if self.visible { enter } else { exit };
        let current = match self.since {
            Some(start) if animate && now.saturating_duration_since(start) < duration => {
                self.from
                    + (end - self.from) * ease_out(now.saturating_duration_since(start), duration)
            }
            _ => {
                self.since = None;
                end
            }
        };
        if visible != self.visible {
            self.from = current;
            self.since = animate.then_some(now);
            self.visible = visible;
        }
        if animate {
            current
        } else if visible {
            1.
        } else {
            0.
        }
    }
}
