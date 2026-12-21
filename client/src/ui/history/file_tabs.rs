//! Project files have their own tab strip and empty state. History keeps
//! its selection, scroll handles and diff context while this view is shown.
use super::*;

impl DesktopView {
    pub(super) fn project_files_pane(&self, available: Pixels, cx: &mut Context<Self>) -> Div {
        let Some(open) = self.active_open_project_file() else {
            return workspace_empty(Icon::File, tr!(FILES_EMPTY_TITLE), tr!(FILES_EMPTY_HINT))
                .bg(rgb(theme().panel));
        };
        let strip = div()
            .id("project-file-tabs")
            .role(Role::TabList)
            .aria_label(tr!(FILES_OPEN_TABS))
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.main_tabs.scroll)
            .items_center()
            .gap(px(4.))
            .children(self.project_document_tabs(true, cx));
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(theme().panel))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(rems(2.1875))
                    .px(px(8.))
                    .flex_shrink_0()
                    .bg(rgb(theme().sidebar_bg))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(self.main_tabs.viewport(strip)),
            )
            .child(self.project_file_viewer(open, available, cx))
    }

    pub(super) fn project_document_tabs<'a>(
        &'a self,
        project_file_active: bool,
        cx: &'a Context<Self>,
    ) -> impl Iterator<Item = AnyElement> + 'a {
        self.workspace
            .open_project_files
            .iter()
            .enumerate()
            .map(move |(idx, open)| {
                let is_active = project_file_active
                    && self.workspace.active_project_file.as_ref() == Some(&open.path);
                let name = file_name(&open.path);
                let dirty = self.file_viewer_ui.is_dirty(&open.path, cx);
                let preview = open.preview && !dirty;
                let label = if dirty { format!("● {name}") } else { name };
                let label_path = SharedString::from(open.path.display().to_string());
                let p_open = open.path.clone();
                let p_close = open.path.clone();
                self.main_tabs.tab(
                    is_active.then(|| Tab::File(label_path.clone())),
                    div()
                        .id(("project-file-tab", idx))
                        .role(Role::Tab)
                        .aria_label(label_path.clone())
                        .tooltip(shared_tooltip(if preview {
                            format!("{}\n{}", label_path, tr!(NAV_PREVIEW_TIP)).into()
                        } else {
                            label_path
                        }))
                        .aria_selected(is_active)
                        .tab_index(0)
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(5.))
                        .h(rems(1.5625))
                        .pl(px(8.))
                        .pr(px(4.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(if is_active {
                            theme().border_strong
                        } else {
                            theme().sidebar_bg
                        }))
                        .bg(rgb(if is_active {
                            theme().panel
                        } else {
                            theme().sidebar_bg
                        }))
                        .hover(move |tab| {
                            tab.bg(rgb(if is_active {
                                theme().panel
                            } else {
                                theme().hover
                            }))
                        })
                        .child(file_type_icon(&open.path))
                        .child(
                            elide(label)
                                .text_ellipsis_middle()
                                .when(preview, |label| label.italic())
                                .max_w(px(150.))
                                .when(is_active, |t| t.font_weight(FontWeight::MEDIUM))
                                .text_color(rgb(if dirty {
                                    theme().warning
                                } else if is_active {
                                    theme().text
                                } else {
                                    theme().muted
                                })),
                        )
                        .child(
                            div()
                                .id(("close-project-file-tab", idx))
                                .role(Role::Button)
                                .aria_label(tr!(LOG_CLOSE_FILE_TAB))
                                .size(px(16.))
                                .rounded(px(3.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                                .child("×")
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    view.request_close_project_file(p_close.clone(), window, cx);
                                })),
                        )
                        .on_click(cx.listener(
                            move |view, event: &gpui::ClickEvent, window, cx| {
                                if preview && event.click_count() < 2 && !event.is_keyboard() {
                                    if view.workspace.panel != super::super::Panel::ProjectFiles {
                                        view.show_repo_view(super::super::Panel::ProjectFiles, cx);
                                    }
                                    view.preview_project_file(p_open.clone(), window, cx);
                                } else {
                                    view.open_project_file_tab(p_open.clone(), true, window, cx);
                                }
                            },
                        )),
                )
            })
    }
}
