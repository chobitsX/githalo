//! In the right dock a file preview temporarily takes priority over the commit
//! summary. The overview keeps its own splitter and file tree scroll position.

use super::*;
use githalo::tr;
use githalo::tr_format;
use gpui::{Animation, AnimationExt, UniformListScrollHandle};
use std::time::Duration;

#[derive(Default)]
pub(in crate::ui) struct PreviewState {
    commit_index: Option<usize>,
    pub(super) located: bool,
    details_open: bool,
    files_open: Option<bool>,
    scroll: UniformListScrollHandle,
}

impl PreviewState {
    pub(super) fn select(&mut self, workspace: &Workspace, changes: &ChangeTree) {
        if let Some(oid) = &workspace.selected_commit
            && self
                .commit_index
                .and_then(|i| workspace.commits.get(i))
                .map(|c| &c.oid)
                != Some(oid)
        {
            self.commit_index = workspace.commit_position(oid);
        }
        let (order, _) = changes.file_order(workspace);
        if let Some(row) = workspace
            .selected_file
            .as_ref()
            .and_then(|path| order.positions.get(path))
            .and_then(|pos| order.visible_row(*pos))
        {
            if self.scroll.0.borrow().last_item_size.is_none() {
                self.scroll
                    .scroll_to_item_strict(row, ScrollStrategy::Center);
            } else {
                self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
    }

    pub(super) fn reveal(&mut self, row: usize) {
        self.located = true;
        self.details_open = false;
        self.files_open = Some(true);
        self.scroll
            .scroll_to_item_strict(row, ScrollStrategy::Center);
    }

    fn show_files(&self, can_switch: bool, height: Pixels, scale: f32) -> bool {
        can_switch && !self.details_open && self.files_open.unwrap_or(height >= px(600. * scale))
    }
}

fn preview_tree_height(rows: usize, scale: f32) -> Pixels {
    // Include the list's two 4px insets, but never reserve space for empty rows.
    px(8. + rows.min(5) as f32 * 26. * scale)
}

impl DesktopView {
    pub(super) fn right_diff_preview(
        &self,
        path: &Path,
        width: Pixels,
        height: Pixels,
        place: DiffPlace,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.history_details.preview;
        let scale = self.ui_scale as f32 / 100.;
        let commit = state
            .commit_index
            .and_then(|i| self.workspace.commits.get(i))
            .filter(|c| self.workspace.selected_commit.as_ref() == Some(&c.oid));
        let multi = self.workspace.selected_commits.len() > 1;
        let can_switch = state.located
            || self.workspace.changes.len() > 1
            || !self.workspace.parent_changes.is_empty();
        let show_files = state.show_files(can_switch, height, scale);
        let expanded = state.details_open;
        let title = if expanded {
            tr!(DIFF_PREVIEW_COMMIT_DETAILS).to_owned()
        } else if multi {
            let count = self.workspace.selected_commits.len();
            tr_format!(DiffPreviewSelectedCommits, count)
        } else {
            commit.map_or_else(
                || tr!(DIFF_PREVIEW_COMMIT_DETAILS).to_owned(),
                |c| subject(c).to_owned(),
            )
        };
        let hint = if expanded {
            tr!(DIFF_PREVIEW_COLLAPSE_COMMIT_DETAILS)
        } else {
            tr!(DIFF_PREVIEW_EXPAND_COMMIT_DETAILS)
        };
        let header = div()
            .id("preview-commit-summary")
            .role(Role::Button)
            .aria_label(hint)
            .aria_expanded(expanded)
            .h(rems(2.125))
            .tooltip(tooltip(if expanded {
                hint.to_owned()
            } else {
                format!("{title}\n{hint}")
            }))
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(6.))
            .px(px(9.))
            .bg(rgb(theme().sidebar_bg))
            .border_b_1()
            .border_color(rgb(theme().border))
            .hover(|s| s.bg(rgb(theme().hover)))
            .focus_visible(|s| s.bg(rgb(theme().active)))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().muted,
            ))
            .child(
                elide(title)
                    .flex_1()
                    .text_size(rems(0.78))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when_some(commit.filter(|_| !multi), |row, c| {
                row.child(
                    div()
                        .font_family(mono_font())
                        .text_size(rems(0.68))
                        .text_color(rgb(theme().muted))
                        .flex_shrink_0()
                        .child(short(&c.oid)),
                )
            })
            .on_click(cx.listener(|view, _, _, cx| {
                let state = &mut view.history_details.preview;
                state.details_open = !state.details_open;
                cx.notify();
            }));

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .bg(rgb(theme().panel))
            // Reopening the right preview must not move the file list or toolbar.
            .child(if self.repo_tabs.reduce_motion {
                header.into_any_element()
            } else {
                header
                    .with_animation(
                        "preview-summary-enter",
                        Animation::new(Duration::from_millis(120)),
                        |bar, p| bar.opacity(0.75 + 0.25 * p),
                    )
                    .into_any_element()
            })
            .when(expanded, |pane| {
                if multi {
                    let selected = self.resolve_selected_commits();
                    pane.child(self.multi_commit_header(&selected, cx))
                } else if let Some(commit) = commit {
                    pane.child(self.commit_summary(commit, SummaryMode::Preview, width, cx))
                } else {
                    pane
                }
            })
            .when(can_switch, |pane| {
                pane.child(self.preview_files_header(path, show_files, cx))
            })
            .when(show_files, |pane| {
                pane.child(
                    div()
                        .h(preview_tree_height(
                            self.history_details.changes.rows.len(),
                            scale,
                        ))
                        .max_h(relative(0.25))
                        .flex_shrink_0()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(self.changed_files_with_scroll(&state.scroll, cx)),
                )
            })
            .child(
                self.main_commit_patch(path, width, place, cx)
                    .when(show_files, |pane| {
                        pane.border_t_1().border_color(rgb(theme().border))
                    }),
            )
    }

    fn preview_files_header(&self, path: &Path, expanded: bool, cx: &mut Context<Self>) -> Div {
        let (order, files) = self.commit_file_order();
        let pos = order.positions.get(path).copied();
        let count = files.len();
        let hint = if expanded {
            tr!(DIFF_PREVIEW_COLLAPSE_CHANGED_FILES)
        } else {
            tr!(DIFF_PREVIEW_EXPAND_CHANGED_FILES)
        };
        let mut bar = div()
            .h(rems(1.875))
            .px(px(6.))
            .gap(px(3.))
            .flex()
            .items_center()
            .flex_shrink_0()
            .min_w_0()
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                div()
                    .id("preview-files-toggle")
                    .role(Role::Button)
                    .aria_label(hint)
                    .aria_expanded(expanded)
                    .tooltip(tooltip(hint.to_owned()))
                    .tab_index(0)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(3.))
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .focus_visible(|s| s.bg(rgb(theme().active)))
                    .child(icon(
                        if expanded {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        theme().muted,
                    ))
                    .child(
                        elide(tr!(COMMON_CHANGED_FILES))
                            .text_size(rems(0.74))
                            .text_color(rgb(theme().muted))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let state = &mut view.history_details.preview;
                        state.details_open = false;
                        state.files_open = Some(!expanded);
                        cx.notify();
                    })),
            );
        if let Some(pos) = pos {
            bar = bar.child(
                elide(format!("{} / {count}", pos + 1))
                    .text_size(px(11.))
                    .text_color(rgb(theme().subtle))
                    .mr(px(3.)),
            );
            for (id, symbol, label, next, enabled) in [
                (
                    "preview-previous-file",
                    Icon::ChevronUp,
                    tr!(COMMON_PREVIOUS_CHANGED_FILE),
                    false,
                    pos > 0,
                ),
                (
                    "preview-next-file",
                    Icon::ChevronDown,
                    tr!(COMMON_NEXT_CHANGED_FILE),
                    true,
                    pos + 1 < count,
                ),
            ] {
                bar = bar.child(
                    icon_button(id, symbol, label)
                        .size(px(22.))
                        .when(!enabled, |b| b.opacity(0.35))
                        .when(enabled, |b| {
                            b.cursor_pointer()
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.focus.focus(window, cx);
                                    view.navigate_commit_file(next, cx);
                                }))
                        }),
                );
            }
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_reserves_space_only_for_useful_rows() {
        let mut state = PreviewState::default();
        assert!(!state.show_files(false, px(810.), 1.));
        assert!(state.show_files(true, px(810.), 1.));
        assert!(!state.show_files(true, px(518.), 1.));
        assert!(!state.show_files(true, px(650.), 1.25));
        state.files_open = Some(true);
        assert!(state.show_files(true, px(518.), 1.));
        state.details_open = true;
        assert!(!state.show_files(true, px(810.), 1.));
        assert_eq!(preview_tree_height(2, 1.), px(60.));
        assert_eq!(preview_tree_height(10_000, 1.), px(138.));
        assert_eq!(
            preview_tree_height(10_000, 1.25),
            preview_tree_height(5, 1.25)
        );
    }

    #[test]
    fn preview_state_follows_files_but_not_other_commits_or_a_reopened_preview() {
        let mut details = HistoryDetails::default();
        let selection = |commit: &str, file: Option<&str>| DetailSelection {
            commits: vec![commit.to_owned()],
            file: file.map(PathBuf::from),
            ..Default::default()
        };
        details.update_details(selection("a", Some("one")), &[], None);
        details.preview.files_open = Some(false);
        details.update_details(selection("a", Some("two")), &[], None);
        assert_eq!(details.preview.files_open, Some(false));
        details.update_details(selection("a", None), &[], None);
        details.update_details(selection("a", Some("two")), &[], None);
        assert!(details.preview.files_open.is_none());
        details.preview.details_open = true;
        details.update_details(selection("b", Some("two")), &[], None);
        assert!(!details.preview.details_open);
    }

    #[test]
    fn compact_gutter_uses_deletion_source_and_resulting_context_numbers() {
        let gutter = UnifiedGutter::Compact;
        assert_eq!(gutter.first_number(Some(20), None), Some(20));
        assert_eq!(gutter.first_number(None, Some(22)), Some(22));
        assert_eq!(gutter.first_number(Some(20), Some(22)), Some(22));
        assert_eq!(gutter.first_number(None, None), None);
        assert_eq!(
            UnifiedGutter::Both.first_number(Some(20), Some(22)),
            Some(20)
        );
    }
}
