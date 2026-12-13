//! Only draw controls when the compositor has delegated the frame to us.
//! The compositor still owns all movement, resizing, snapping and maximizing.
use super::{DesktopView, components::*, toolbar, tr};
use githalo::tr;
use gpui::{
    App, Context, CursorStyle, Decorations, Div, MouseButton, MouseMoveEvent, Pixels, Point,
    ResizeEdge, Stateful, Tiling, Window, WindowButton, WindowButtonLayout, div, prelude::*, px,
    rgb,
};
use std::{cell::Cell, rc::Rc};

const BUTTON: f32 = 26.;
const GAP: f32 = 6.;

#[derive(Default)]
pub(super) struct WindowFrame {
    buttons: Option<WindowButtonLayout>,
    maximized: bool,
    resize: Option<Tiling>,
    drag_origin: Rc<Cell<Option<Point<Pixels>>>>,
}

impl WindowFrame {
    pub(super) fn update(&mut self, window: &Window, cx: &App) {
        self.buttons = None;
        self.resize = None;
        let Decorations::Client { tiling } = window.window_decorations() else {
            return;
        };
        if window.is_fullscreen() {
            return;
        }
        self.maximized = window.is_maximized();
        let controls = window.window_controls();
        let mut buttons = cx
            .button_layout()
            .unwrap_or_else(WindowButtonLayout::linux_default);
        for slot in buttons.left.iter_mut().chain(&mut buttons.right) {
            match slot {
                Some(WindowButton::Minimize) if !controls.minimize || !window.is_minimizable() => {
                    *slot = None
                }
                Some(WindowButton::Maximize) if !controls.maximize || !window.is_resizable() => {
                    *slot = None
                }
                _ => {}
            }
        }
        self.buttons = Some(buttons);
        if !self.maximized && window.is_resizable() {
            self.resize = Some(tiling);
        }
    }

    pub(super) fn titlebar(&self, mut bar: Div, cx: &Context<DesktopView>) -> Div {
        let Some(buttons) = self.buttons else {
            return bar;
        };
        bar = bar.relative();
        for (left, side) in [(true, buttons.left), (false, buttons.right)] {
            let count = side.iter().flatten().count();
            if count == 0 {
                continue;
            }
            let space = (BUTTON + GAP) * count as f32 + GAP;
            let group = div()
                .absolute()
                .top_0()
                .h_full()
                .flex()
                .items_center()
                .gap(px(GAP));
            let group = if left {
                bar = bar.pl(px(toolbar::TITLEBAR_LEFT + space));
                group.left(px(toolbar::TITLEBAR_LEFT))
            } else {
                bar = bar.pr(px(toolbar::TITLEBAR_RIGHT + space));
                group.right(px(toolbar::TITLEBAR_RIGHT))
            };
            bar = bar.child(group.children(side.into_iter().flatten().map(|button| {
                let (icon, label) = match button {
                    WindowButton::Minimize => (Icon::Minus, tr!(COMMON_MINIMIZE)),
                    WindowButton::Maximize if self.maximized => {
                        (Icon::WindowRestore, tr!(UI_LINUX_WINDOW_RESTORE))
                    }
                    WindowButton::Maximize => (Icon::WindowMaximize, tr!(UI_LINUX_WINDOW_MAXIMIZE)),
                    WindowButton::Close => (Icon::Close, tr!(UI_LINUX_WINDOW_CLOSE_WINDOW)),
                };
                icon_button(button.id(), icon, label)
                    .size(px(BUTTON))
                    .rounded_full()
                    .bg(rgb(theme().border))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |view, _, window, cx| match button {
                        WindowButton::Minimize => window.minimize_window(),
                        WindowButton::Maximize => window.zoom_window(),
                        WindowButton::Close => {
                            if view.should_close_window(window, cx) {
                                window.remove_window();
                            }
                        }
                    }))
            })));
        }
        bar
    }

    pub(super) fn drag_region(&self, area: Div) -> Div {
        if self.buttons.is_none() {
            return area;
        }
        let press = self.drag_origin.clone();
        let release = press.clone();
        let outside = press.clone();
        // Keep a usable drag target even with long repository/branch names.
        area.min_w(px(64.))
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                if event.click_count == 2 {
                    press.set(None);
                    if window.window_controls().maximize && window.is_resizable() {
                        window.zoom_window();
                    }
                } else {
                    press.set(Some(event.position));
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, _, _| release.set(None))
            .on_mouse_down_out(move |_, _, _| outside.set(None))
            .on_mouse_down(MouseButton::Right, |event, window, _| {
                if window.window_controls().window_menu {
                    window.show_window_menu(event.position);
                }
            })
    }

    pub(super) fn handle_drag(&self, event: &MouseMoveEvent, window: &Window) {
        // A compositor grab on the first press can swallow the second click.
        let Some(origin) = self.drag_origin.get() else {
            return;
        };
        if self.buttons.is_none() || event.pressed_button != Some(MouseButton::Left) {
            self.drag_origin.set(None);
        } else if moved_past_threshold(origin, event.position) {
            self.drag_origin.set(None);
            window.start_window_move();
        }
    }

    pub(super) fn with_resize_handles(&self, root: Stateful<Div>) -> Stateful<Div> {
        let Some(tiling) = self.resize else {
            return root;
        };
        // Fixed hit regions give GPUI the correct cursor without mouse-move
        // invalidations. Paint corners last so they win over adjacent edges.
        root.children(resize_edges(tiling).map(resize_handle))
    }
}

fn moved_past_threshold(origin: Point<Pixels>, position: Point<Pixels>) -> bool {
    (position.x - origin.x)
        .abs()
        .max((position.y - origin.y).abs())
        >= px(3.)
}

fn resize_edges(t: Tiling) -> impl Iterator<Item = ResizeEdge> {
    use ResizeEdge::*;
    [
        (Top, t.top),
        (Right, t.right),
        (Bottom, t.bottom),
        (Left, t.left),
        (TopLeft, t.top || t.left),
        (TopRight, t.top || t.right),
        (BottomLeft, t.bottom || t.left),
        (BottomRight, t.bottom || t.right),
    ]
    .into_iter()
    .filter_map(|(edge, tiled)| (!tiled).then_some(edge))
}

fn resize_handle(edge: ResizeEdge) -> Div {
    use ResizeEdge::*;
    let handle =
        div()
            .absolute()
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            });
    let border = px(4.);
    let corner = px(11.);
    match edge {
        Top => handle
            .top_0()
            .left_0()
            .w_full()
            .h(border)
            .cursor(CursorStyle::ResizeUpDown),
        Bottom => handle
            .bottom_0()
            .left_0()
            .w_full()
            .h(border)
            .cursor(CursorStyle::ResizeUpDown),
        Left => handle
            .top_0()
            .left_0()
            .h_full()
            .w(border)
            .cursor(CursorStyle::ResizeLeftRight),
        Right => handle
            .top_0()
            .right_0()
            .h_full()
            .w(border)
            .cursor(CursorStyle::ResizeLeftRight),
        TopLeft => handle
            .top_0()
            .left_0()
            .size(corner)
            .cursor(CursorStyle::ResizeUpLeftDownRight),
        BottomRight => handle
            .bottom_0()
            .right_0()
            .size(corner)
            .cursor(CursorStyle::ResizeUpLeftDownRight),
        TopRight => handle
            .top_0()
            .right_0()
            .size(corner)
            .cursor(CursorStyle::ResizeUpRightDownLeft),
        BottomLeft => handle
            .bottom_0()
            .left_0()
            .size(corner)
            .cursor(CursorStyle::ResizeUpRightDownLeft),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titlebar_motion_allows_click_jitter_before_handing_off_to_the_compositor() {
        let origin = gpui::point(px(50.), px(16.));
        assert!(!moved_past_threshold(origin, gpui::point(px(52.), px(14.))));
        assert!(moved_past_threshold(origin, gpui::point(px(47.), px(16.))));
        assert!(moved_past_threshold(origin, gpui::point(px(50.), px(19.))));
    }

    #[test]
    fn tiled_edges_and_their_corners_never_intercept_clicks() {
        use ResizeEdge::*;
        assert_eq!(resize_edges(Tiling::default()).count(), 8);
        assert_eq!(resize_edges(Tiling::tiled()).count(), 0);
        let tiled = Tiling {
            left: true,
            top: true,
            ..Default::default()
        };
        assert_eq!(
            resize_edges(tiled).collect::<Vec<_>>(),
            [Right, Bottom, BottomRight]
        );
    }
}
