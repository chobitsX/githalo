//! Window-level library, repository selector, and per-worktree controls.
use super::*;
use gpui::{Bounds, canvas, fill, point, size};
use sidebar::SidebarBadgeCounts;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Placement {
    Below,
    Beside,
    Hidden,
}
impl Placement {
    fn next(self, reverse: bool) -> Self {
        match (self, reverse) {
            (Self::Below, false) | (Self::Hidden, true) => Self::Beside,
            (Self::Beside, false) | (Self::Below, true) => Self::Hidden,
            _ => Self::Below,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Below => tr!(NAV_BELOW),
            Self::Beside => tr!(NAV_BESIDE),
            Self::Hidden => tr!(NAV_OFF),
        }
    }
}

fn placement_icon(mode: Placement) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let u = bounds.size.width / 20.;
            let line = |x: f32, y: f32, w: f32, h: f32, c: u32, window: &mut Window| {
                window.paint_quad(fill(
                    Bounds::new(bounds.origin + point(u * x, u * y), size(u * w, u * h)),
                    rgb(c),
                ));
            };
            let gray = theme().muted;
            for (x, y, w, h) in [
                (2., 3., 16., 1.4),
                (2., 15.6, 16., 1.4),
                (1.5, 3.5, 1.4, 13.),
                (17., 3.5, 1.4, 13.),
                (7.5, 4., 1.3, 12.),
            ] {
                line(x, y, w, h, gray, window);
            }
            match mode {
                Placement::Below => line(2.8, 10., 4.8, 5.6, theme().brand, window),
                Placement::Beside => line(9., 4.5, 3.6, 11., theme().brand, window),
                Placement::Hidden => {}
            }
        },
    )
    .size(rems(1.25))
}

impl DesktopView {
    fn placement(&self) -> Placement {
        if self.show_branches_drawer && !self.show_branches_panel && self.board_visible() {
            Placement::Below
        } else if self.branch_column_visible() {
            Placement::Beside
        } else {
            Placement::Hidden
        }
    }
    pub(super) fn board_visible(&self) -> bool {
        if self.repo_tabs.narrow {
            self.repo_tabs.drawer
        } else {
            self.sidebar_visible
        }
    }
    pub(super) fn branch_column_visible(&self) -> bool {
        (self.show_branches_panel || self.show_branches_drawer && !self.board_visible())
            && self.workspace.panel == Panel::Repositories
    }
    pub(super) fn set_branch_preference(&mut self, placement: Placement, cx: &mut Context<Self>) {
        // Settings must not redirect a user editing a file or a commit draft.
        self.apply_placement(placement, false, cx);
    }
    fn set_placement(&mut self, placement: Placement, cx: &mut Context<Self>) {
        self.apply_placement(placement, true, cx);
    }
    fn apply_placement(&mut self, placement: Placement, reveal: bool, cx: &mut Context<Self>) {
        if placement != Placement::Hidden {
            self.repo_tabs.prefer_column = placement == Placement::Beside;
        }
        self.show_branches_drawer = placement == Placement::Below;
        self.show_branches_panel = placement == Placement::Beside;
        self.repo_tabs.drawer = reveal && placement == Placement::Below && self.repo_tabs.narrow;
        if placement == Placement::Below {
            self.sidebar_visible = true;
        }
        if reveal && placement == Placement::Beside && self.workspace.panel != Panel::Repositories {
            self.show_repo_view(Panel::Repositories, cx);
        }
        self.ensure_branches_loaded_if_visible(cx);
        self.save_preferences();
        self.refresh_app_menus(cx);
        cx.notify();
    }
    pub(super) fn dock_branch_tree(&mut self, cx: &mut Context<Self>) {
        self.set_placement(Placement::Below, cx)
    }
    pub(super) fn swap_branch_position(&mut self, cx: &mut Context<Self>) {
        let placement = match self.placement() {
            Placement::Below => Placement::Beside,
            Placement::Beside => Placement::Below,
            Placement::Hidden if self.repo_tabs.prefer_column => Placement::Beside,
            Placement::Hidden => Placement::Below,
        };
        self.set_placement(placement, cx);
    }
    pub(super) fn branch_placement_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.placement();
        let position = state.label();
        let label = tr_format!(NavLayout, position);
        div()
            .id("branch-location")
            .role(Role::Button)
            .tab_index(0)
            .aria_label(label.clone())
            .tooltip(tooltip(label))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(rems(1.75))
            .rounded(px(5.))
            .hover(|s| s.bg(rgb(theme().hover)))
            .focus_visible(|s| s.bg(rgb(theme().hover)))
            .child(placement_icon(state))
            .on_key_down(cx.listener(|v, key: &gpui::KeyDownEvent, w, cx| {
                if key.keystroke.key == "down" {
                    let x = if v.board_visible() && !v.repo_tabs.narrow {
                        v.sidebar_width_for(w.viewport_size().width)
                    } else {
                        px(0.)
                    };
                    v.open_menu(
                        MenuKind::BranchPlacement,
                        point(x + px(10.), w.rem_size() * 7.6),
                        w,
                        cx,
                    );
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(move |v, event: &gpui::ClickEvent, _, cx| {
                v.set_placement(state.next(event.modifiers().shift), cx)
            }))
            .on_aux_click(cx.listener(|v, event: &gpui::ClickEvent, w, cx| {
                if event.is_right_click() {
                    v.open_menu(MenuKind::BranchPlacement, event.position(), w, cx);
                }
            }))
    }
    pub(super) fn placement_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        [Placement::Below, Placement::Beside, Placement::Hidden]
            .into_iter()
            .enumerate()
            .map(|(n, placement)| {
                overlay::menu_item(
                    ("branch-placement", n),
                    checked_option(self.placement() == placement, placement.label()),
                    None,
                    cx,
                    move |v, _, w, cx| {
                        v.close_overlay(w, cx);
                        v.set_placement(placement, cx);
                    },
                )
            })
            .collect()
    }
    pub(super) fn toggle_library(&mut self, cx: &mut Context<Self>) {
        if self.repo_tabs.narrow {
            self.repo_tabs.drawer = !self.repo_tabs.drawer;
        } else {
            self.sidebar_visible = !self.sidebar_visible;
        }
        self.refresh_app_menus(cx);
        cx.notify();
    }
    pub(super) fn show_repo_view(&mut self, panel: Panel, cx: &mut Context<Self>) {
        self.repo_tabs.drawer = false;
        self.commit_diff_expanded = false;
        self.custom_tabs.active_id = None;
        if panel != Panel::ProjectFiles && self.workspace.active_project_file.is_some() {
            self.workspace.dispatch(Action::ActivateProjectFile(None));
        }
        if panel == Panel::Stash {
            self.open_stash_panel(None, cx);
        } else {
            self.dispatch(Action::ShowPanel(panel), cx);
        }
        self.refresh_app_menus(cx);
    }
    pub(super) fn task_width(&self, available: Pixels) -> Pixels {
        if self.workspace.panel == Panel::Repositories {
            return px(0.);
        }
        let scale = self.ui_scale as f32 / 100.;
        (available * 0.265)
            .clamp(px(224. * scale), px(312. * scale))
            .min(available * 0.44)
    }
    pub(super) fn navigation(
        &mut self,
        viewport: Pixels,
        height: Pixels,
        counts: SidebarBadgeCounts,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let narrow = viewport < px(1080. * scale);
        if narrow != self.repo_tabs.narrow {
            self.repo_tabs.drawer = false;
            self.repo_tabs.narrow = narrow;
        }
        let side = if narrow {
            px(340. * scale).min(viewport * 0.75)
        } else {
            self.sidebar_width_for(viewport)
        };
        let project = self.main_content_width(viewport);
        let task = self.task_width(project);
        let available = project - task;
        let h = height - px(82. * scale);
        let picked = self.workspace.selected.is_some();
        let mut center = div()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .overflow_hidden()
            .child(self.repo_tab_strip(project, cx));
        if picked {
            center = center.child(self.local_bar(project, counts, cx));
            if self.can_restore_location() {
                center = center.child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(9.))
                        .gap(px(8.))
                        .h(rems(2.))
                        .flex_shrink_0()
                        .bg(rgb(theme().brand_bg))
                        .text_color(rgb(theme().muted))
                        .child(icon(Icon::Target, theme().brand))
                        .child(elide(tr_format!(
                            CrossLocated,
                            commit = self
                                .workspace
                                .selected_commit
                                .as_deref()
                                .unwrap_or_default()
                                .chars()
                                .take(8)
                                .collect::<String>()
                        )))
                        .child(div().flex_1())
                        .child(
                            text_button("back-to-cross", tr!(CROSS_BACK), false)
                                .on_click(cx.listener(|v, _, w, cx| v.reopen_cross(w, cx))),
                        )
                        .child(
                            text_button("back-to-repo", tr!(CROSS_RESTORE), false)
                                .on_click(cx.listener(|v, _, w, cx| v.restore_location(w, cx))),
                        ),
                );
            }
            center = center.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(task > px(0.), |row| row.child(self.task_sidebar(task, cx)))
                    .child(self.history(available, h, cx)),
            );
        } else {
            center = center.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .child(tr!(NAV_EMPTY))
                    .child(text_button("tab-open-empty", tr!(NAV_OPEN), true).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.open_toolbar_picker(PickerKind::Repositories, w, cx)
                        }),
                    )),
            );
        }
        let mut body = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .border_t_1()
            .border_color(rgb(theme().border));
        if self.sidebar_visible && !narrow {
            body = body
                .child(self.repository_board(side, height, cx))
                .child(self.sash(side, cx));
        }
        body = body.child(center);
        if narrow && self.repo_tabs.drawer {
            let top = if !picked { px(0.) } else { px(82. * scale) };
            body = body
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .top(top)
                        .id("dismiss-library")
                        .occlude()
                        .bg(gpui::rgba(theme().backdrop_rgba))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _, _, cx| {
                                v.repo_tabs.drawer = false;
                                cx.stop_propagation();
                                cx.notify()
                            }),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(top)
                        .bottom_0()
                        .left_0()
                        .w(side)
                        .flex()
                        .occlude()
                        .border_r_1()
                        .border_color(rgb(theme().border))
                        .child(self.repository_board(side, height - top, cx)),
                );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placements_cycle_and_reverse() {
        for p in [Placement::Below, Placement::Beside, Placement::Hidden] {
            assert_eq!(p.next(false).next(false).next(false), p);
            assert_eq!(p.next(false).next(true), p)
        }
    }
}
