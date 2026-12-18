//! Reveal the active workspace tab using this frame's layout. GPUI's
//! ScrollHandle::scroll_to_item compares against the *previous* viewport,
//! which can change when switching panes or toggling the sidebar.
use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, ScrollHandle, SharedString, Window, px,
};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, PartialEq, Eq)]
pub(in crate::ui) enum Tab {
    History,
    File(SharedString),
    CommitDiff,
    Task,
    Custom(u64),
}

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    viewport: Pixels,
    left: Pixels,
    width: Pixels,
}

impl Layout {
    fn reveal(self, offset: Pixels) -> Pixels {
        let width = self.width.min(self.viewport);
        offset.clamp(-self.left, self.viewport - width - self.left)
    }
}

struct Selection {
    tab: Tab,
    layout: Layout,
    visible: bool,
}

#[derive(Default)]
struct State {
    active: Cell<Option<(Tab, LayoutId)>>,
    previous: Cell<Option<Selection>>,
}

#[derive(Default, Clone)]
pub(in crate::ui) struct MainTabs {
    pub(super) scroll: ScrollHandle,
    state: Rc<State>,
}

impl MainTabs {
    /// Reopening the same file is an explicit request, even after a manual pan.
    pub(in crate::ui) fn reveal(&self) {
        self.state.previous.set(None);
    }

    pub(in crate::ui) fn tab(&self, selected: Option<Tab>, tab: impl IntoElement) -> AnyElement {
        let child = tab.into_any_element();
        if selected.is_some() {
            Measured {
                child,
                tabs: self.clone(),
                selected,
            }
            .into_any_element()
        } else {
            child
        }
    }

    pub(super) fn viewport(&self, strip: impl IntoElement) -> impl IntoElement {
        Measured {
            child: strip.into_any_element(),
            tabs: self.clone(),
            selected: None,
        }
    }

    fn position(&self, tab: Tab, layout: Layout) {
        let mut offset = self.scroll.offset();
        let next = layout.reveal(offset.x);
        // A wheel gesture alone must never scroll the user back to the active
        // tab, including on later frames when a file finishes loading.
        let follow = self
            .state
            .previous
            .take()
            .is_none_or(|old| tab != old.tab || (old.visible && old.layout != layout));
        if follow && next != offset.x {
            offset.x = next;
            self.scroll.set_offset(offset);
        }
        self.state.previous.set(Some(Selection {
            tab,
            layout,
            visible: offset.x == next,
        }));
    }
}

/// Only the viewport and the selected tab need a measurement. Delegate each
/// element unchanged, including hit testing, keyboard focus and accessibility.
struct Measured {
    child: AnyElement,
    tabs: MainTabs,
    selected: Option<Tab>,
}

impl IntoElement for Measured {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Measured {
    type RequestLayoutState = Option<(Tab, LayoutId)>;
    type PrepaintState = ();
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
    ) -> (LayoutId, Self::RequestLayoutState) {
        // A LayoutId is valid only for the layout pass that produced it.
        if self.selected.is_none() {
            self.tabs.state.active.take();
        }
        let id = self.child.request_layout(window, cx);
        if let Some(tab) = &self.selected {
            self.tabs.state.active.set(Some((tab.clone(), id)));
            (id, None)
        } else {
            (id, self.tabs.state.active.take())
        }
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        target: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some((tab, id)) = target.take()
            && bounds.size.width > px(0.)
        {
            let item = window.layout_bounds(id);
            self.tabs.position(
                tab,
                Layout {
                    viewport: bounds.size.width,
                    left: item.left() - bounds.left(),
                    width: item.size.width,
                },
            );
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(left: f32, width: f32, viewport: f32) -> Layout {
        Layout {
            left: px(left),
            width: px(width),
            viewport: px(viewport),
        }
    }

    #[test]
    fn document_tab_moves_only_as_far_as_the_hidden_edge() {
        let item = layout(500., 150., 400.);
        assert_eq!(item.reveal(px(-225.)), px(-250.));
        assert_eq!(item.reveal(px(-300.)), px(-300.));
        assert_eq!(item.reveal(px(-511.)), px(-500.));
        assert_eq!(layout(80., 210., 180.).reveal(px(0.)), px(-80.));
        assert_eq!(layout(0., 90., 400.).reveal(px(-700.)), px(0.));
    }

    #[test]
    fn document_tab_manual_pan_survives_loading_until_explicit_reopen() {
        let tabs = MainTabs::default();
        let file = Tab::File("README.md".into());
        let item = layout(900., 130., 400.);
        tabs.position(file.clone(), item);
        assert_eq!(tabs.scroll.offset().x, px(-630.));
        tabs.scroll.set_offset(gpui::point(px(-90.), px(0.)));
        tabs.position(file.clone(), item);
        tabs.position(file.clone(), layout(910., 130., 400.));
        assert_eq!(tabs.scroll.offset().x, px(-90.));
        tabs.reveal();
        tabs.position(file, item);
        assert_eq!(tabs.scroll.offset().x, px(-630.));
    }

    #[test]
    fn document_tab_follows_resize_and_dirty_marker_in_the_same_frame() {
        let tabs = MainTabs::default();
        let file = Tab::File("notes.txt".into());
        tabs.position(file.clone(), layout(784., 208., 992.));
        tabs.position(file.clone(), layout(784., 208., 657.));
        assert_eq!(tabs.scroll.offset().x, px(-335.));
        tabs.position(file, layout(784., 222., 657.));
        assert_eq!(tabs.scroll.offset().x, px(-349.));
    }

    #[test]
    fn document_tab_follows_new_identity_even_when_the_slot_is_reused() {
        let tabs = MainTabs::default();
        let item = layout(920., 150., 500.);
        tabs.position(Tab::Custom(4), item);
        tabs.scroll.set_offset(Default::default());
        tabs.position(Tab::Custom(4), item);
        tabs.position(Tab::Custom(5), item);
        assert_eq!(tabs.scroll.offset().x, px(-570.));
        tabs.position(Tab::History, layout(0., 93., 250.));
        assert_eq!(tabs.scroll.offset().x, px(0.));
    }
}
