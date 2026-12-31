//! Window-level library, repository selector, and per-worktree controls.
use super::*;
use githalo::workspace::RecoveryPhase;
use gpui::{Bounds, canvas, fill, point, size};
use sidebar::SidebarBadgeCounts;

const FILE_SASH_WIDTH: Pixels = px(6.);
const RECOVERY_DELAYS_SECS: [u64; 7] = [1, 2, 4, 8, 15, 30, 60];

// A partial clone can alternate between a missing directory and an unreadable
// HEAD. Only forward progress can arm a new budget within the same outage.
fn recovery_timer_covers(armed: RecoveryPhase, current: RecoveryPhase) -> bool {
    use RecoveryPhase::*;
    matches!(
        (armed, current),
        (Missing, Missing) | (AwaitingHead, Missing | AwaitingHead) | (FollowUp, _)
    )
}

pub(super) fn uses_drawer(viewport: Pixels, scale: f32) -> bool {
    viewport < px(1080. * scale)
}

pub(super) fn repository_width(viewport: Pixels, scale: f32, preferred: Option<Pixels>) -> Pixels {
    if uses_drawer(viewport, scale) {
        return px(340. * scale).min(viewport * 0.75);
    }
    let Some(width) = preferred else {
        return (viewport * 0.225).clamp(
            px(sidebar::DEFAULT_SIDEBAR_MIN_WIDTH * scale),
            px(352. * scale),
        );
    };
    // Never borrow the space that keeps History in its side-by-side layout.
    // Clamp only the displayed width, so a larger window restores the user's choice.
    let limit =
        (viewport - DesktopView::SIDEBAR_SASH_WIDTH - px(history::SIDE_BY_SIDE_MIN_WIDTH * scale))
            .min(viewport * (2. / 3.))
            .floor();
    width.clamp(px(216. * scale), limit)
}

pub(super) struct FileColumnDrag {
    panel: Panel,
    drag: ColumnDrag,
    editor: Option<Entity<code_editor::CodeEditor>>,
}

pub(super) struct ColumnDrag {
    origin: Pixels,
    initial: Pixels,
    pub(super) current: Pixels,
}

impl ColumnDrag {
    pub(super) fn new(origin: Pixels, initial: Pixels) -> Self {
        Self {
            origin,
            initial,
            current: initial,
        }
    }

    pub(super) fn requested(&self, x: Pixels) -> Pixels {
        (self.initial + (x - self.origin)).round()
    }

    pub(super) fn changed_width(&self) -> Option<u16> {
        (self.current.round() != self.initial.round())
            .then(|| f32::from(self.current.round()) as u16)
    }
}

pub(super) fn task_width(
    panel: Panel,
    available: Pixels,
    scale: f32,
    preferred: Option<Pixels>,
) -> Pixels {
    if panel == Panel::Repositories {
        return px(0.);
    }
    if panel == Panel::ProjectFiles
        && let Some(width) = preferred
    {
        // Leave room for a split preview when possible. A small window still
        // needs some travel on both sides of the automatic width.
        let minimum = px(180. * scale).min(available * 0.44);
        let maximum = (available - px(500. * scale))
            .max(px(240. * scale))
            .min(available * 0.5);
        return width.clamp(minimum, maximum);
    }
    let minimum = px(224. * scale).min(available * 0.44);
    if panel == Panel::Commit
        && let Some(width) = preferred
    {
        // Constrain only the displayed width. A wider window can restore the preference.
        // Keep the sash movable even at 130% UI scale in a narrow window.
        let preview = px(360. * scale).min(available * 0.5);
        let maximum = (available - FILE_SASH_WIDTH - preview).max(minimum);
        return width.clamp(minimum, maximum);
    }
    (available * 0.265).clamp(minimum, px(312. * scale))
}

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
            .map(|b| Control::new(b, true, Tone::Tool))
            .menu_trigger(self.menu_open(&MenuKind::BranchPlacement))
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
    // Clicking a selected tab should not restart its Git reads. A hidden
    // pane, an unavailable repository or a previous failure still needs the
    // full activation path. Explicit refresh commands never come through here.
    fn showing_panel(&self, panel: Panel) -> bool {
        let ws = &self.workspace;
        if ws.panel != panel
            || self.repo_tabs.drawer
            || self.commit_diff_expanded
            || self.custom_tabs.active_id.is_some()
            || ws.active_repo_unavailable()
            || ws.active_project_file.is_some() && panel != Panel::ProjectFiles
        {
            return false;
        }
        match panel {
            Panel::Commit => {
                self.task_workspace_active
                    && !self.daily_ui.compact_composer_open
                    && ws.daily.error.is_none()
                    && (ws.daily.changes_loading || ws.daily.changes.is_some())
            }
            Panel::Stash => {
                self.task_workspace_active
                    && ws.shelves.error.is_none()
                    && ws.stashes.error.is_none()
                    && (ws.stashes.loading || ws.stashes.snapshot.is_some())
                    && (ws.shelves.loading || ws.shelves.snapshot.is_some())
            }
            Panel::Worktrees => {
                ws.repo_ops.error.is_none()
                    && (ws.repo_ops.worktrees_loading || ws.repo_ops.worktrees.is_some())
            }
            Panel::ProjectFiles => ws.tree_loading,
            Panel::Repositories => false,
        }
    }

    pub(super) fn show_repo_view(&mut self, panel: Panel, cx: &mut Context<Self>) {
        if self.showing_panel(panel) {
            return;
        }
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
        if panel == Panel::ProjectFiles {
            self.file_viewer_ui
                .selected_tree_path
                .clone_from(&self.workspace.active_project_file);
        } else {
            self.file_viewer_ui.pending_focus_path = None;
        }
        self.refresh_app_menus(cx);
    }

    pub(super) fn task_layout(&self, project: Pixels) -> (Pixels, Pixels) {
        let panel = self.workspace.panel;
        let saved = match panel {
            Panel::ProjectFiles => self.project_files_width,
            Panel::Commit => self.commit_files_width,
            _ => None,
        };
        let preferred = self
            .file_column_drag
            .as_ref()
            .filter(|resize| resize.panel == panel)
            .map(|resize| resize.drag.current)
            .or_else(|| saved.map(|width| px(f32::from(width))));
        let task = task_width(panel, project, self.ui_scale as f32 / 100., preferred);
        let sash = if panel == Panel::Commit {
            FILE_SASH_WIDTH
        } else {
            px(0.)
        };
        (task, project - task - sash)
    }

    fn set_file_column_width(&mut self, panel: Panel, width: Option<u16>) {
        let saved = match panel {
            Panel::ProjectFiles => &mut self.project_files_width,
            Panel::Commit => &mut self.commit_files_width,
            _ => return,
        };
        if *saved != width {
            *saved = width;
            self.save_preferences();
        }
    }

    fn file_column_sash(&self, width: Pixels, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let panel = self.workspace.panel;
        let files = panel == Panel::ProjectFiles;
        let (id, hint) = if files {
            ("project-files-sash", tr!(FILES_RESIZE_TREE))
        } else {
            ("commit-files-sash", tr!(COMMIT_RESIZE_FILES))
        };
        let dragging = self
            .file_column_drag
            .as_ref()
            .is_some_and(|r| r.panel == panel);
        vertical_splitter(id, FILE_SASH_WIDTH, hint, dragging)
            .when(!files, |sash| sash.bg(rgb(theme().sidebar_bg)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                    view.finish_file_column_drag(cx);
                    if event.click_count >= 2 {
                        view.set_file_column_width(panel, None);
                    } else {
                        let editor = if files {
                            view.active_code_editor()
                        } else {
                            None
                        };
                        if let Some(editor) = &editor {
                            editor.update(cx, |ed, _| ed.set_column_resizing(true));
                        }
                        view.file_column_drag = Some(FileColumnDrag {
                            panel,
                            drag: ColumnDrag::new(event.position.x, width),
                            editor,
                        });
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
    }

    /// The revision dialog has 16px padding and a 1px border on both sides.
    pub(super) fn revision_width(viewport: Pixels) -> Pixels {
        (viewport - px(48.)).min(px(1080.))
    }

    pub(super) fn comparison_widths(&self, available: Pixels) -> (Pixels, Pixels) {
        comparison_panes(available, self.comparison_file_column_width)
    }

    pub(super) fn move_column_resize(
        &mut self,
        event: &gpui::MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A release outside the window can arrive only as an unpressed move.
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_panel_resize(cx);
            return;
        }
        if self.reader.move_drag(event.position.x, cx) {
            return;
        }
        if self.comparison_file_column_drag.is_some() {
            let viewport = window.viewport_size().width;
            let available = if matches!(
                self.overlay,
                Some(super::Overlay::Dialog(super::Dialog::CompareRevisions(_)))
            ) {
                Self::revision_width(viewport) - px(34.)
            } else {
                viewport
            };
            let max = comparison_panes(available, available).0;
            let next = self
                .comparison_file_column_drag
                .as_ref()
                .map(|drag| drag.requested(event.position.x).clamp(px(160.), max));
            if let Some(next) = next
                && self.comparison_file_column_width != next
            {
                self.comparison_file_column_width = next;
                if let Some(drag) = &mut self.comparison_file_column_drag {
                    drag.current = next;
                }
                cx.notify();
            }
            return;
        }
        if self.history_dock.dragging() {
            if self.history_dock.move_to(event.position.x) {
                cx.notify();
            }
            return;
        }
        let viewport = window.viewport_size().width;
        let scale = self.ui_scale as f32 / 100.;
        if let Some(drag) = &mut self.sidebar_drag {
            if !self.sidebar_visible || uses_drawer(viewport, scale) {
                self.sidebar_drag = None;
                cx.notify();
                return;
            }
            let next = repository_width(viewport, scale, Some(drag.requested(event.position.x)));
            if drag.current != next {
                drag.current = next;
                cx.notify();
            }
            return;
        }
        let available = self.main_content_width(viewport);
        let Some(resize) = &mut self.file_column_drag else {
            return;
        };
        if self.workspace.panel != resize.panel {
            self.finish_file_column_drag(cx);
            return;
        }
        let drag = &mut resize.drag;
        let next = task_width(
            resize.panel,
            available,
            scale,
            Some(drag.requested(event.position.x)),
        );
        if drag.current != next {
            drag.current = next;
            cx.notify();
        }
    }

    pub(super) fn finish_file_column_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(resize) = self.file_column_drag.take() {
            if let Some(editor) = resize.editor {
                editor.update(cx, |ed, cx| {
                    ed.set_column_resizing(false);
                    cx.notify();
                });
            }
            if let Some(width) = resize.drag.changed_width() {
                self.set_file_column_width(resize.panel, Some(width));
            }
            cx.notify();
        }
    }

    // Rebuilds often finish while the user is still looking at this tab.
    // Keep the finished task too, so redraws cannot restart an exhausted timer.
    pub(super) fn sync_recovery_check(&mut self, cx: &mut Context<Self>) {
        let (Some(target), Some(phase)) = (self.active_worktree(), self.workspace.recovery_phase())
        else {
            self.recovery_check = None;
            return;
        };
        if self
            .recovery_check
            .as_ref()
            .is_some_and(|(key, step, _)| key == target && recovery_timer_covers(*step, phase))
        {
            return;
        }
        let target = target.clone();
        self.recovery_check = Some((
            target.clone(),
            phase,
            cx.spawn(async move |weak, cx| {
                for delay in RECOVERY_DELAYS_SECS {
                    cx.background_executor()
                        .timer(Duration::from_secs(delay))
                        .await;
                    let keep = weak.update(cx, |view, _| {
                        if view.active_worktree() != Some(&target)
                            || !view
                                .workspace
                                .recovery_phase()
                                .is_some_and(|current| recovery_timer_covers(phase, current))
                        {
                            return false;
                        }
                        if view.window_active && !view.data_switching() {
                            view.workspace.recheck_recovery();
                        }
                        true
                    });
                    if !keep.unwrap_or(false) {
                        break;
                    }
                }
            }),
        ));
    }

    fn unavailable_repository(
        &self,
        repo: &githalo::workspace::RepoRow,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = repo.target.id;
        let path = repo.target.root.to_string_lossy().into_owned();
        let t = theme();
        let (title, hint) = match repo.read_limit_issue() {
            Some(reason) => (tr!(NAV_REPOSITORY_READ_FAILED), reason.to_owned()),
            None => (
                tr!(NAV_REPOSITORY_UNAVAILABLE),
                tr!(NAV_REPOSITORY_UNAVAILABLE_HINT).to_owned(),
            ),
        };
        workspace_empty(Icon::Folder, title, hint)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .max_w_full()
                    .child(
                        elide(abbreviate_home_path(&path))
                            .text_ellipsis_middle()
                            .text_size(rems(0.78))
                            .text_color(rgb(t.muted))
                            .id("unavailable-root")
                            .tooltip(tooltip(path.clone())),
                    )
                    .child(
                        icon_button(
                            "copy-unavailable-root",
                            Icon::Copy,
                            tr!(COMMON_COPY_REPOSITORY_PATH),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.copy_with_feedback(
                                path.clone(),
                                tr!(COMMON_COPIED_REPOSITORY_PATH).into(),
                                cx,
                            );
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.))
                    .child(
                        text_button(
                            "relocate-root",
                            tr!(DIALOG_RELOCATE_REPOSITORY_PATH_ACTION),
                            false,
                        )
                        .on_click(cx.listener(move |view, _, w, cx| {
                            view.select_path(overlay::PathOperation::Repair(id), w, cx);
                        })),
                    )
                    .child(
                        command_button("recheck-root", tr!(PATCH_RECHECK), true, !repo.loading)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.workspace.recheck_unavailable(id);
                                cx.notify();
                            })),
                    ),
            )
    }

    pub(super) fn navigation(
        &mut self,
        viewport: Pixels,
        height: Pixels,
        counts: SidebarBadgeCounts,
        cx: &mut Context<Self>,
    ) -> Div {
        let scale = self.ui_scale as f32 / 100.;
        let narrow = uses_drawer(viewport, scale);
        if narrow != self.repo_tabs.narrow {
            self.repo_tabs.drawer = false;
            self.repo_tabs.narrow = narrow;
        }
        let side = self.sidebar_width_for(viewport);
        let project = self.main_content_width(viewport);
        let commit = self.workspace.panel == Panel::Commit;
        let files = self.workspace.panel == Panel::ProjectFiles;
        let (task, available) = self.task_layout(project);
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
        if self.workspace.active_repo_unavailable()
            && let Some(repo) = self
                .workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
        {
            center = center
                .child(self.local_bar(project, counts, cx))
                .child(self.unavailable_repository(repo, cx));
        } else if picked {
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
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .when(task > px(0.), |row| row.child(self.task_sidebar(task, cx)))
                    .when(commit, |row| row.child(self.file_column_sash(task, cx)))
                    .child(self.history(available, h, cx))
                    // Extend the hit area across the existing one-pixel border.
                    .when(files, |row| {
                        row.child(
                            self.file_column_sash(task, cx)
                                .absolute()
                                .top_0()
                                .left(task - FILE_SASH_WIDTH * 0.5)
                                .occlude(),
                        )
                    }),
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
    fn recovery_budget_cannot_restart_when_checkout_errors_alternate() {
        use RecoveryPhase::*;
        let mut armed = None;
        let mut schedules = Vec::new();
        for phase in [Missing, AwaitingHead].into_iter().cycle().take(100).chain(
            [FollowUp, Missing, AwaitingHead]
                .into_iter()
                .cycle()
                .take(100),
        ) {
            if !armed.is_some_and(|old| recovery_timer_covers(old, phase)) {
                armed = Some(phase);
                schedules.push(phase);
            }
        }
        assert_eq!(schedules, [Missing, AwaitingHead, FollowUp]);
        assert_eq!(RECOVERY_DELAYS_SECS.iter().sum::<u64>(), 120);
        assert!(RECOVERY_DELAYS_SECS.windows(2).all(|d| d[0] < d[1]));
    }

    #[test]
    fn repository_sidebar_keeps_automatic_width_and_reserves_the_main_pane() {
        for (window, automatic, maximum) in [
            (1080., 336., 396.),
            (1320., 336., 636.),
            (1440., 336., 756.),
            (1920., 352., 1236.),
            (2560., 352., 1706.),
        ] {
            assert_eq!(repository_width(px(window), 1., None), px(automatic));
            assert_eq!(
                repository_width(px(window), 1., Some(px(9000.))),
                px(maximum)
            );
        }
        for scale in [0.9, 1., 1.1, 1.25, 1.3] {
            let viewport = px(1080. * scale);
            assert!(!uses_drawer(viewport, scale));
            let wide = repository_width(viewport, scale, Some(px(9000.)));
            assert!(
                viewport - wide - DesktopView::SIDEBAR_SASH_WIDTH
                    >= px(history::SIDE_BY_SIDE_MIN_WIDTH * scale)
            );
            assert_eq!(
                repository_width(viewport, scale, Some(px(-10.))),
                px(216. * scale)
            );
        }
    }

    #[test]
    fn repository_sidebar_restores_a_preference_after_clipping_or_drawer_mode() {
        let preferred = Some(px(700.));
        assert_eq!(repository_width(px(1440.), 1., preferred), px(700.));
        let clipped = repository_width(px(1080.), 1., preferred);
        assert_eq!(clipped, px(396.));
        let mut drag = ColumnDrag::new(px(398.), clipped);
        drag.current = repository_width(px(1080.), 1., Some(drag.requested(px(600.))));
        assert_eq!(drag.changed_width(), None);
        drag.current = repository_width(px(1080.), 1., Some(drag.requested(px(366.))));
        assert_eq!(drag.changed_width(), Some(364));
        assert_eq!(repository_width(px(960.), 1., preferred), px(340.));
        assert_eq!(repository_width(px(1320.), 1.25, preferred), px(425.));
        assert_eq!(repository_width(px(1440.), 1., preferred), px(700.));
    }

    #[test]
    fn only_resizable_file_columns_use_the_saved_width() {
        let width = |panel, preferred| task_width(panel, px(1000.), 1., preferred);
        assert_eq!(width(Panel::Commit, None), px(265.));
        assert_eq!(width(Panel::Commit, Some(px(490.))), px(490.));
        assert_eq!(width(Panel::Repositories, Some(px(490.))), px(0.));
        assert_eq!(width(Panel::ProjectFiles, None), px(265.));
        assert_eq!(width(Panel::ProjectFiles, Some(px(490.))), px(490.));
        for panel in [Panel::Stash, Panel::Worktrees] {
            assert_eq!(width(panel, Some(px(490.))), width(panel, None));
        }
    }

    #[test]
    fn project_files_keep_space_for_the_editor_and_recover_the_saved_width() {
        let width = |available, scale, preferred| {
            task_width(
                Panel::ProjectFiles,
                px(available),
                scale,
                Some(px(preferred)),
            )
        };
        assert_eq!(width(1200., 1., 560.), px(560.));
        assert_eq!(width(920., 1., 560.), px(420.));
        assert_eq!(width(740., 1.3, 560.), px(312.));
        assert_eq!(width(740., 1.3, 120.).round(), px(234.));
        assert_eq!(width(1200., 1., 560.), px(560.));
        for scale in [0.8, 1., 1.25, 1.3] {
            for available in [360., 740., 960., 1320., 1920.] {
                let auto = task_width(Panel::ProjectFiles, px(available), scale, None);
                assert!(width(available, scale, 0.) <= auto);
                assert!(width(available, scale, 9999.) >= auto);
                assert!(width(available, scale, 9999.) <= px(available * 0.5));
            }
        }
    }

    #[test]
    fn commit_files_preserve_the_preview_and_recover_after_a_narrow_window() {
        let width =
            |available, scale| task_width(Panel::Commit, px(available), scale, Some(px(560.)));
        assert_eq!(width(1200., 1.), px(560.));
        assert_eq!(width(740., 1.), px(740. - 360.) - FILE_SASH_WIDTH);
        let scaled = width(740., 1.30);
        assert!(scaled > task_width(Panel::Commit, px(740.), 1.30, None));
        assert_eq!(scaled + FILE_SASH_WIDTH, px(370.));
        assert_eq!(width(1200., 1.), px(560.));
        assert_eq!(
            task_width(Panel::Commit, px(900.), 1., Some(px(-10.))),
            px(224.)
        );
    }

    #[test]
    fn file_column_click_or_drag_back_keeps_the_original_preference() {
        let mut drag = ColumnDrag::new(px(503.), px(264.8));
        assert_eq!(drag.changed_width(), None);
        drag.current = drag.requested(px(653.));
        assert_eq!(drag.changed_width(), Some(415));
        drag.current = drag.requested(drag.origin);
        assert_eq!(drag.changed_width(), None);
    }

    #[test]
    fn placements_cycle_and_reverse() {
        for p in [Placement::Below, Placement::Beside, Placement::Hidden] {
            assert_eq!(p.next(false).next(false).next(false), p);
            assert_eq!(p.next(false).next(true), p)
        }
    }
}

fn comparison_panes(available: Pixels, preferred: Pixels) -> (Pixels, Pixels) {
    let files = preferred.clamp(px(160.), (available - px(360.)).max(px(160.)));
    (files, (available - files - px(8.)).max(px(0.)))
}
#[cfg(test)]
mod comparison_tests {
    use super::*;
    #[test]
    fn automatic_diff_uses_the_inner_width_and_keeps_room_for_the_preview() {
        let inner = DesktopView::revision_width(px(1310.)) - px(34.);
        assert_eq!(comparison_panes(inner, px(240.)), (px(240.), px(798.)));
        assert_eq!(comparison_panes(inner, px(900.)), (px(686.), px(352.)));
        assert_eq!(comparison_panes(px(800.), px(390.)), (px(390.), px(402.)));
        assert_eq!(comparison_panes(px(800.), px(160.)), (px(160.), px(632.)));
    }
}
