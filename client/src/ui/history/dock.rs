//! Window-wide right dock sizing, independent of the selected commit and file.

use super::*;

const SASH_WIDTH: Pixels = px(6.);
const MIN_WIDTH: Pixels = px(240.);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Content {
    Details,
    Preview,
}

#[derive(Clone, Copy)]
pub(super) struct DockLayout {
    content: Content,
    pub(super) width: Pixels,
    maximum: Pixels,
}

struct Drag {
    start: DockLayout,
    origin: Pixels,
    current: Pixels,
}

pub(in crate::ui) struct HistoryDock {
    pub(in crate::ui) details_width: Option<u16>,
    pub(in crate::ui) preview_width: Option<u16>,
    drag: Option<Drag>,
}

impl HistoryDock {
    pub(in crate::ui) fn new(details_width: Option<u16>, preview_width: Option<u16>) -> Self {
        Self {
            details_width,
            preview_width,
            drag: None,
        }
    }

    pub(super) fn layout(&self, preview: bool, available: Pixels, scale: f32) -> DockLayout {
        let (content, saved) = if preview {
            (Content::Preview, self.preview_width)
        } else {
            (Content::Details, self.details_width)
        };
        let automatic = (available * 0.33).clamp(MIN_WIDTH, px(368.));
        let maximum = (available - px(360. * scale)).max(automatic);
        // A narrow window constrains only the displayed size, never the preference.
        let width = self
            .drag
            .as_ref()
            .filter(|drag| drag.start.content == content)
            .map(|drag| drag.current)
            .or_else(|| saved.map(|w| px(f32::from(w))))
            .unwrap_or(automatic)
            .clamp(MIN_WIDTH, maximum);
        DockLayout {
            content,
            width,
            maximum,
        }
    }

    fn preference(&mut self, content: Content) -> &mut Option<u16> {
        match content {
            Content::Details => &mut self.details_width,
            Content::Preview => &mut self.preview_width,
        }
    }

    fn start(&mut self, layout: DockLayout, x: Pixels) {
        self.drag = Some(Drag {
            start: layout,
            origin: x,
            current: layout.width,
        });
    }

    pub(in crate::ui) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(in crate::ui) fn move_to(&mut self, x: Pixels) -> bool {
        let Some(drag) = self.drag.as_mut() else {
            return false;
        };
        let next = (drag.start.width + (drag.origin - x))
            .round()
            .clamp(MIN_WIDTH, drag.start.maximum);
        if drag.current == next {
            return false;
        }
        drag.current = next;
        true
    }

    pub(in crate::ui) fn finish(&mut self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        // A click or a round trip must not pin an automatic or temporarily clipped width.
        if drag.current.round() == drag.start.width.round() {
            return false;
        }
        let width = f32::from(drag.current.round()) as u16;
        self.preference(drag.start.content).replace(width) != Some(width)
    }

    fn reset(&mut self, content: Content) -> bool {
        self.drag = None;
        self.preference(content).take().is_some()
    }
}

impl DesktopView {
    pub(super) fn history_dock_sash(
        &self,
        dock: DockLayout,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let hint = match dock.content {
            Content::Details => tr!(LOG_RESIZE_DETAILS_WIDTH),
            Content::Preview => tr!(DIFF_PREVIEW_DRAG_RESIZE_PREVIEW_DOUBLE_CLICK_RESET),
        };
        // Center the hit target over the existing border without adding a gutter.
        vertical_splitter(
            "history-dock-sash",
            SASH_WIDTH,
            hint,
            self.history_dock.dragging(),
        )
        .absolute()
        .top_0()
        .right(dock.width - SASH_WIDTH * 0.5)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, ev: &MouseDownEvent, _, cx| {
                if ev.click_count >= 2 {
                    if view.history_dock.reset(dock.content) {
                        view.save_preferences();
                    }
                } else {
                    view.history_dock.start(dock, ev.position.x);
                }
                cx.notify();
                cx.stop_propagation();
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_and_preview_save_and_reset_independently() {
        let mut dock = HistoryDock::new(None, None);
        let details = dock.layout(false, px(1000.), 1.);
        assert_eq!(details.width, px(330.));
        dock.start(details, px(670.));
        assert!(dock.move_to(px(560.)));
        assert_eq!(dock.layout(false, px(1000.), 1.).width, px(440.));
        assert_eq!(dock.details_width, None);
        assert_eq!(dock.layout(true, px(1000.), 1.).width, px(330.));
        assert!(dock.finish());
        dock.start(dock.layout(true, px(1000.), 1.), px(670.));
        assert!(dock.move_to(px(460.)));
        assert!(dock.finish());
        assert_eq!(
            (dock.details_width, dock.preview_width),
            (Some(440), Some(540))
        );
        assert!(dock.reset(Content::Preview));
        assert_eq!(dock.layout(true, px(1000.), 1.).width, px(330.));
        assert_eq!(dock.details_width, Some(440));
        assert!(dock.reset(Content::Details));
        assert!(!dock.reset(Content::Details));
    }

    #[test]
    fn narrow_layout_and_clicks_preserve_wide_preferences() {
        let mut dock = HistoryDock::new(Some(600), Some(550));
        for preview in [false, true] {
            let narrow = dock.layout(preview, px(690.), 1.25);
            assert_eq!(narrow.width, px(240.));
            dock.start(narrow, px(450.));
            assert!(!dock.move_to(px(-200.)));
            assert!(!dock.finish());
        }
        assert_eq!(dock.layout(false, px(1000.), 1.).width, px(600.));
        assert_eq!(dock.layout(true, px(1000.), 1.).width, px(550.));
    }

    #[test]
    fn drag_stops_at_both_edges_and_returning_keeps_auto_width() {
        let mut dock = HistoryDock::new(None, None);
        dock.start(dock.layout(false, px(1000.), 1.), px(670.));
        assert!(dock.move_to(px(-200.)));
        assert!(!dock.move_to(px(-300.)));
        assert_eq!(dock.layout(false, px(1000.), 1.).width, px(640.));
        assert!(dock.move_to(px(1100.)));
        assert_eq!(dock.layout(false, px(1000.), 1.).width, MIN_WIDTH);
        assert!(dock.move_to(px(670.)));
        assert!(!dock.finish());
        assert_eq!(dock.details_width, None);
    }
}
