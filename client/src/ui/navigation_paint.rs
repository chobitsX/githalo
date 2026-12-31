//! GPUI normally consumes a navigation notification at the next display tick.
//! On macOS a visible window can miss that tick (for example around occlusion
//! changes). Ask AppKit for a single asynchronous layer display only when a
//! new selection is still waiting, never draw synchronously from input.
use super::*;

#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) struct NavigationPaint {
    deadline: Option<gpui::Task<()>>,
    recovery: Option<gpui::Subscription>,
    requested: bool,
}

#[cfg(target_os = "macos")]
impl NavigationPaint {
    pub(super) fn begin_frame(&mut self) {
        self.deadline = None;
        // A natural frame won the race. Stop watching completion notifications.
        if !std::mem::take(&mut self.requested) {
            self.recovery = None;
        }
    }
}

impl DesktopView {
    pub(super) fn tab_motion_allowed(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.navigation_paint.recovery.is_some() {
            return false;
        }
        self.window_active
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn expect_navigation_paint(&mut self, _: &mut Context<Self>) {}

    #[cfg(target_os = "macos")]
    pub(super) fn expect_navigation_paint(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.main_window else {
            return;
        };
        if self.navigation_paint.deadline.is_some() || self.navigation_paint.requested {
            return;
        }
        // Share one deadline across a burst. New input must not postpone it.
        self.navigation_paint.deadline = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(48))
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let paint = &mut view.navigation_paint;
                    paint.deadline = None;
                    if !window.is_visible() {
                        return;
                    }
                    if !request_display(window) {
                        return;
                    }
                    paint.requested = true;
                    // The first recovered frame can still contain a pending
                    // read. Cover subsequent notifications until natural frames
                    // resume. A quiet window creates no more timers or draws.
                    if paint.recovery.is_none() {
                        paint.recovery = Some(cx.observe(&cx.entity(), |view, _, cx| {
                            view.expect_navigation_paint(cx);
                        }));
                    }
                });
            });
        }));
    }
}

#[cfg(target_os = "macos")]
fn request_display(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return false;
    };
    // SAFETY: GPUI supplies the live window's NSView, borrowed only for this
    // main-thread window update. Do not retain it or look up the key window.
    let view = unsafe { handle.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    view.setNeedsDisplay(true);
    true
}
