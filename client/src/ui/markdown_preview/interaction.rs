use super::super::{
    Dismiss,
    app_menu::{MenuCopy, MenuSelectAll},
    overlay::popup_shadow,
};
use super::*;
use gpui::{MouseButton, MouseDownEvent, Pixels, Point, Role, anchored, deferred};
use selection::Selection;

#[derive(Default)]
pub(super) struct Interaction {
    pub selection: Selection,
    press: Option<Press>,
    hover: Option<usize>,
    menu: Option<Menu>,
}

#[derive(Clone, Copy)]
struct Press {
    origin: Point<Pixels>,
    position: Point<Pixels>,
    link: Option<usize>,
    dragged: bool,
}

impl Press {
    fn moved(self, pos: Point<Pixels>) -> bool {
        self.dragged
            || (self.origin.x - pos.x).abs() > px(3.)
            || (self.origin.y - pos.y).abs() > px(3.)
    }
}

#[derive(Clone, Copy)]
struct Menu {
    at: Point<Pixels>,
    link: Option<usize>,
    heading: Option<usize>,
}

#[derive(Clone, Copy)]
enum Command {
    Copy,
    All,
    Open(usize),
    Address(usize),
    Anchor(usize),
}

impl MarkdownPreview {
    fn command(&mut self, action: Command, cx: &mut Context<Self>) {
        self.interaction.menu = None;
        match action {
            Command::Copy => {
                let range = self.interaction.selection.range();
                if !range.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.index.copy(range)));
                }
            }
            Command::All => {
                self.interaction.selection = Selection {
                    anchor: 0,
                    head: self.index.text.len(),
                }
            }
            Command::Open(i) => {
                if !self.parsing {
                    cx.emit(MarkdownPreviewEvent::OpenLink {
                        raw_url: self.index.url(i).to_owned(),
                    });
                }
            }
            Command::Address(i) => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.index.url(i).to_owned()))
            }
            Command::Anchor(block) => {
                if let Some(MarkdownBlock::Heading { anchor, .. }) = self.doc.blocks.get(block) {
                    cx.write_to_clipboard(ClipboardItem::new_string(format!("#{anchor}")));
                }
            }
        }
        cx.notify();
    }

    fn select_at(
        &mut self,
        frame: &Frame,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !frame.current(&self.index) {
            return;
        }
        self.focus.focus(window, cx);
        self.interaction.menu = None;
        self.interaction.press = None;
        let Some(hit) = frame.hit(event.position, false) else {
            self.interaction.selection = Selection::default();
            cx.notify();
            return;
        };
        let extend = event.modifiers.shift;
        if event.click_count >= 2 {
            let unit = self.index.unit(hit.glyph, event.click_count >= 3);
            self.interaction.selection = Selection {
                anchor: unit.start,
                head: unit.end,
            };
        } else {
            let anchor = if extend {
                self.interaction.selection.anchor
            } else {
                hit.caret
            };
            self.interaction.selection = Selection {
                anchor,
                head: hit.caret,
            };
            self.interaction.press = Some(Press {
                origin: event.position,
                position: event.position,
                link: if extend || !hit.inside {
                    None
                } else {
                    self.index.link_at(hit.glyph)
                },
                dragged: false,
            });
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag_to(&mut self, frame: &Frame, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(press) = &mut self.interaction.press
            && press.moved(pos)
        {
            press.dragged = true;
            let prev = press.position;
            press.position = pos;
            let viewport = self.list_state.viewport_bounds();
            if prev != pos
                && (pos.y <= viewport.top() + px(20.) || pos.y >= viewport.bottom() - px(20.))
            {
                cx.notify();
            }
            if let Some(hit) = frame.hit(pos, true)
                && self.interaction.selection.head != hit.caret
            {
                self.interaction.selection.head = hit.caret;
                cx.notify();
            }
        }
    }

    fn hover_link(&mut self, link: Option<usize>, cx: &mut Context<Self>) {
        if self.interaction.hover != link {
            self.interaction.hover = link;
            self.set_hover_hint(link.map(|i| self.index.url(i).to_owned()), cx);
            cx.notify();
        }
    }

    // Schedule only while the user is extending a selection at an edge.
    // Each tick uses the rows just painted, including newly mounted batches.
    fn scroll_selection(&self, frame: &Frame, window: &mut Window, cx: &mut Context<Self>) {
        let Some(press) = self.interaction.press.filter(|p| p.dragged) else {
            return;
        };
        let viewport = self.list_state.viewport_bounds();
        let pos = press.position;
        let dy = if pos.y < viewport.top() + px(20.) {
            pos.y - viewport.top() - px(20.)
        } else if pos.y > viewport.bottom() - px(20.) {
            pos.y - viewport.bottom() + px(20.)
        } else {
            return;
        };
        let top = self.list_state.logical_scroll_top();
        if dy < px(0.) && top.item_ix == 0 && top.offset_in_item == px(0.)
            || dy > px(0.)
                && self
                    .list_state
                    .bounds_for_item(self.layout.items.len().saturating_sub(1))
                    .is_some_and(|last| last.bottom() <= viewport.bottom() + px(1.))
        {
            return;
        }
        let weak = cx.weak_entity();
        let frame = frame.clone();
        window.on_next_frame(move |w, cx| {
            let _ = weak.update(cx, |v, cx| {
                if v.focus.is_focused(w)
                    && frame.current(&v.index)
                    && v.interaction
                        .press
                        .is_some_and(|p| p.dragged && p.position == pos)
                {
                    v.drag_to(&frame, pos, cx);
                    v.list_state.scroll_by(dy.clamp(px(-20.), px(20.)));
                    cx.notify();
                }
            });
        });
    }

    pub(super) fn interactive_body(
        &self,
        body: Div,
        frame: Frame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.scroll_selection(&frame, window, cx);
        let down = frame.clone();
        let right = frame.clone();
        let moved = frame.clone();
        body.id("md-document")
            .key_context("MarkdownPreview")
            .track_focus(&self.focus)
            .when(self.interaction.hover.is_some(), |d| d.cursor_pointer())
            .when(self.interaction.hover.is_none(), |d| {
                d.cursor(gpui::CursorStyle::IBeam)
            })
            .on_action(cx.listener(|v, _: &MenuCopy, _, cx| v.command(Command::Copy, cx)))
            .on_action(cx.listener(|v, _: &MenuSelectAll, _, cx| v.command(Command::All, cx)))
            .on_action(cx.listener(|v, _: &Dismiss, _, cx| {
                if v.interaction.menu.take().is_none() {
                    v.interaction.selection = Selection::default();
                    v.interaction.press = None;
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| v.select_at(&down, e, w, cx)),
            )
            .on_mouse_move(cx.listener(move |v, e: &gpui::MouseMoveEvent, _, cx| {
                if !moved.current(&v.index) {
                    return;
                }
                if e.dragging() {
                    v.hover_link(None, cx);
                    v.drag_to(&moved, e.position, cx);
                } else {
                    let link = moved.link_at(e.position, &v.index);
                    v.hover_link(link, cx);
                }
            }))
            .on_hover(cx.listener(|v, hovered: &bool, _, cx| {
                if !*hovered {
                    v.hover_link(None, cx)
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |v, e: &gpui::MouseUpEvent, _, cx| {
                    if !frame.current(&v.index) {
                        return;
                    }
                    v.drag_to(&frame, e.position, cx);
                    if let Some(press) = v.interaction.press.take()
                        && !press.moved(e.position)
                        && let Some(link) = press.link
                        && frame.link_at(e.position, &v.index) == Some(link)
                    {
                        v.hover_link(None, cx);
                        v.command(Command::Open(link), cx);
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, _| v.interaction.press = None),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                    if !right.current(&v.index) {
                        return;
                    }
                    v.focus.focus(w, cx);
                    let hit = right.hit(e.position, false);
                    let link = hit
                        .filter(|h| h.inside)
                        .and_then(|h| v.index.link_at(h.glyph));
                    let heading = hit
                        .map(|h| h.block)
                        .filter(|&i| matches!(v.doc.blocks[i], MarkdownBlock::Heading { .. }));
                    v.interaction.menu = Some(Menu {
                        at: e.position,
                        link,
                        heading,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .when_some(self.interaction.menu, |d, menu| {
                d.child(self.context_menu(menu, cx))
            })
            .into_any_element()
    }

    fn context_menu(&self, menu: Menu, cx: &mut Context<Self>) -> AnyElement {
        let t = theme();
        let mut items = Vec::new();
        if let Some(link) = menu.link {
            if !self.parsing {
                items.push((tr!(MARKDOWN_PREVIEW_OPEN_LINK), Command::Open(link)));
            }
            items.push((tr!(MARKDOWN_PREVIEW_COPY_LINK), Command::Address(link)));
        }
        if let Some(block) = menu.heading {
            items.push((tr!(MARKDOWN_PREVIEW_COPY_ANCHOR), Command::Anchor(block)));
        }
        if !self.interaction.selection.range().is_empty() {
            items.push((tr!(COMMON_COPY), Command::Copy));
        }
        items.push((tr!(COMMON_SELECT_ALL), Command::All));
        let popup = div()
            .id("md-context")
            .role(Role::Menu)
            .occlude()
            .w(rems(12.))
            .p(px(4.))
            .rounded(px(8.))
            .shadow(popup_shadow())
            .border_1()
            .border_color(rgb(t.border_strong))
            .bg(rgb(t.popup))
            .cursor(gpui::CursorStyle::Arrow)
            .on_mouse_down_out(cx.listener(|v, _, _, cx| {
                v.interaction.menu = None;
                cx.notify();
            }))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(items.into_iter().enumerate().map(|(i, (label, action))| {
                div()
                    .id(("md-command", i))
                    .role(Role::MenuItem)
                    .rounded(px(4.))
                    .px(px(9.))
                    .py(px(5.))
                    .text_size(rems(0.84))
                    .text_color(rgb(t.text))
                    .hover(|s| s.bg(rgb(t.hover)))
                    .child(label)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if v.interaction.menu.is_some() {
                            v.command(action, cx);
                        }
                    }))
            }));
        deferred(
            anchored()
                .position(menu.at)
                .snap_to_window_with_margin(px(8.))
                .child(popup),
        )
        .with_priority(2)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn returning_to_a_link_after_dragging_does_not_count_as_a_click() {
        let mut press = Press {
            origin: point(px(11.), px(11.)),
            position: point(px(11.), px(11.)),
            link: Some(0),
            dragged: false,
        };
        assert!(!press.moved(point(px(12.), px(10.))));
        press.dragged = press.moved(point(px(11.), px(42.)));
        assert!(press.moved(press.origin));
    }
}
