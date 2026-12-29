//! Press and keyboard feedback for compact controls. GPUI owns the hitbox,
//! focus, click gesture and element identity. Use that same div for painting:
//! there is no extra layout node, per-control timer or mouse-move listener.
use super::theme;
use gpui::{
    A11ySubtreeBuilder, AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, Hsla,
    InspectorElementId, Interactivity, LayoutId, Pixels, Stateful, StyleRefinement, Window,
    accesskit, prelude::*, rgb,
};

#[derive(Clone, Copy)]
pub(in crate::ui) enum Tone {
    Tool,
    Selected,
    Primary,
    Danger,
}

impl Tone {
    pub(in crate::ui) fn choice(selected: bool) -> Self {
        if selected { Self::Selected } else { Self::Tool }
    }

    fn colors(self, t: &super::ThemePalette) -> (u32, u32) {
        match self {
            Self::Tool => (t.control_hover, t.control_pressed),
            Self::Selected => (t.active, t.selected_pressed),
            Self::Primary => (t.primary_hover, t.primary_pressed),
            Self::Danger => (t.danger_hover, t.danger_pressed),
        }
    }
}

#[derive(Clone, Copy)]
enum Feedback {
    Standard(Tone),
    Custom(Hsla),
}

pub(in crate::ui) struct Control {
    button: Stateful<Div>,
    feedback: Option<Feedback>,
}

impl Control {
    pub(in crate::ui) fn menu_trigger(self, open: bool) -> Self {
        self.aria_expanded(open)
            .when(open, |b| b.bg(rgb(theme().control_hover)))
    }

    pub(in crate::ui) fn tool(button: Stateful<Div>) -> Self {
        Self::new(button, true, Tone::Tool)
    }

    pub(in crate::ui) fn menu(button: Stateful<Div>) -> Self {
        Self::row(button, false, true)
    }

    /// Keep row selection, drag cursors and the existing keyboard order. Rows
    /// cover much more area than toolbar buttons, so use a lighter fill.
    pub(in crate::ui) fn row(button: Stateful<Div>, selected: bool, enabled: bool) -> Self {
        let t = theme();
        let button = button.when(enabled, |b| {
            b.hover(move |s| if selected { s } else { s.bg(rgb(t.row_hover)) })
        });
        Self::custom(
            button,
            enabled,
            rgb(if selected {
                t.selected_pressed
            } else {
                t.control_hover
            })
            .into(),
        )
    }

    pub(in crate::ui) fn tab(button: Stateful<Div>, selected: bool) -> Self {
        if selected {
            Self::custom(
                button.hover(|s| s.text_color(rgb(theme().text))),
                true,
                rgb(theme().selected_pressed).into(),
            )
        } else {
            Self::tool(button)
        }
    }

    pub(in crate::ui) fn new(button: Stateful<Div>, enabled: bool, tone: Tone) -> Self {
        Self {
            button: button.when(enabled, |b| b.tab_index(0).cursor_pointer()),
            feedback: enabled.then_some(Feedback::Standard(tone)),
        }
    }

    pub(in crate::ui) fn selected(mut self, selected: bool) -> Self {
        if selected && self.feedback.is_some() {
            self.feedback = Some(Feedback::Standard(Tone::Selected));
            self.button = self
                .button
                .bg(rgb(theme().active))
                .text_color(rgb(theme().brand_text));
        }
        self.aria_selected(selected)
    }

    /// Controls with their own hover treatment (e.g. sync progress) keep it.
    pub(in crate::ui) fn custom(button: Stateful<Div>, enabled: bool, down: Hsla) -> Self {
        Self {
            button,
            feedback: enabled.then_some(Feedback::Custom(down)),
        }
    }
}

impl Styled for Control {
    fn style(&mut self) -> &mut StyleRefinement {
        self.button.style()
    }
}

impl ParentElement for Control {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.button.extend(elements);
    }
}

impl InteractiveElement for Control {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.button.interactivity()
    }
}
impl StatefulInteractiveElement for Control {}

// Refine the existing div in place during layout and paint.
impl InteractiveElement for &mut Control {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.button.interactivity()
    }
}
impl StatefulInteractiveElement for &mut Control {}

impl IntoElement for Control {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Control {
    type RequestLayoutState = <Stateful<Div> as Element>::RequestLayoutState;
    type PrepaintState = <Stateful<Div> as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.button)
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.button.source_location()
    }
    fn a11y_role(&self) -> Option<accesskit::Role> {
        self.button.a11y_role()
    }
    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.button.write_a11y_info(node);
        if self.feedback.is_none() {
            node.set_disabled();
        }
    }
    fn a11y_synthetic_children(
        &mut self,
        state: &mut Self::PrepaintState,
        builder: &mut A11ySubtreeBuilder,
    ) {
        Element::a11y_synthetic_children(&mut self.button, state, builder);
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        if let Some(Feedback::Standard(tone)) = self.feedback {
            let (over, _) = tone.colors(theme());
            self.hover(|s| {
                let s = s.bg(rgb(over));
                if matches!(tone, Tone::Tool) {
                    s.text_color(rgb(theme().text))
                } else {
                    s
                }
            });
        }
        if self.feedback.is_none() {
            self.tab_stop(false);
        }
        self.button.request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.button
            .prepaint(id, inspector, bounds, layout, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(feedback) = self.feedback {
            // GPUI keeps active until mouse-up. Restrict its fill to the
            // original hitbox, including when the pointer leaves and returns.
            if self.button.interactivity().active == Some(true)
                && !cx.has_active_drag()
                && hitbox.as_ref().is_some_and(|h| h.is_hovered(window))
            {
                let down = match feedback {
                    Feedback::Standard(tone) => rgb(tone.colors(theme()).1).into(),
                    Feedback::Custom(color) => color,
                };
                self.active(|s| s.bg(down));
            }
            if window.last_input_was_keyboard() {
                let color = match feedback {
                    Feedback::Standard(Tone::Primary) => theme().primary_text,
                    Feedback::Standard(Tone::Danger) => theme().error,
                    _ => theme().brand,
                };
                self.focus_visible(|s| s.opacity(1.).border_1().border_color(rgb(color)));
            }
        }
        self.button
            .paint(id, inspector, bounds, layout, hitbox, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        ButtonAvailability, DARK_PALETTE, Icon, LIGHT_PALETTE, available_icon_button,
        command_button, diff_toggle_option,
    };
    use super::*;

    #[test]
    fn control_feedback_stays_distinct_on_all_toolbar_surfaces() {
        for t in [&LIGHT_PALETTE, &DARK_PALETTE] {
            let (over, pressed) = Tone::Tool.colors(t);
            assert_ne!(over, t.active);
            for surface in [t.chrome, t.rail_bg, t.sidebar_bg, t.panel, pressed] {
                // A single RGB step on the light title bar was imperceptible.
                let distance: u32 = [0, 8, 16]
                    .into_iter()
                    .map(|shift| ((surface >> shift) & 255u32).abs_diff((over >> shift) & 255u32))
                    .sum();
                assert!(distance >= 30);
            }
            for tone in [Tone::Primary, Tone::Danger, Tone::Selected] {
                let (hover, down) = tone.colors(t);
                assert_ne!(hover, down);
                assert_ne!(down, pressed);
            }
        }
    }

    #[test]
    fn disabled_and_checking_controls_keep_their_role_without_feedback() {
        for control in [
            command_button("checking", "Check", true, ButtonAvailability::Checking),
            available_icon_button("unavailable", Icon::Fetch, "Fetch", false),
            diff_toggle_option("unavailable-mode", true, false),
        ] {
            assert!(control.feedback.is_none());
            let mut node = accesskit::Node::new(control.a11y_role().unwrap());
            control.write_a11y_info(&mut node);
            assert_eq!(node.role(), accesskit::Role::Button);
            assert!(node.is_disabled());
        }
    }

    #[test]
    fn toolbar_glyph_does_not_pick_the_hover_color() {
        for icon in [
            Icon::Add,
            Icon::Fetch,
            Icon::MovePanelLeft,
            Icon::MovePanelRight,
        ] {
            let control = available_icon_button("action", icon, "Action", true);
            assert!(matches!(
                control.feedback,
                Some(Feedback::Standard(Tone::Tool))
            ));
        }
        let mode = diff_toggle_option("mode", true, true);
        assert!(matches!(
            mode.feedback,
            Some(Feedback::Standard(Tone::Selected))
        ));
    }
}
