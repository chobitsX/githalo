//! Search is a temporary flat list. Browsing, clearing or opening a result
//! never expands the directory tree. Only the explicit reveal action may do so.
use super::DesktopView;
use super::components::*;
use super::file_icons::file_type_icon;
use super::file_viewer::ProjectEntryMenuTarget;
use super::overlay::MenuKind;
use super::scrollbar::ListScrollbar;
use githalo::project_files::search::{FileHit, SearchError, SearchResults};
use githalo::workspace::{Action, FileGitStatus, Panel};
use githalo::{tr, tr_format};
use gpui::{
    AnyElement, Context, Div, Focusable, FontWeight, MouseButton, Role, ScrollStrategy, StyledText,
    Task, UniformListScrollHandle, Window, div, prelude::*, px, rems, rgb,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
pub(super) struct SearchUi {
    query: String,
    timer: Option<Task<()>>,
    reset_scroll: bool,
    scrollbar: ListScrollbar,
    scroll: UniformListScrollHandle,
    reveal: Option<PathBuf>,
    #[cfg(windows)]
    pending_path: Option<Arc<()>>,
}

impl SearchUi {
    pub(super) fn active(&self) -> bool {
        !self.query.is_empty()
    }
}

impl DesktopView {
    pub(super) fn sync_file_search(&mut self, cx: &mut Context<Self>) {
        if self.workspace.panel != Panel::ProjectFiles || self.workspace.active_target().is_none() {
            if self.file_search_ui.active() || self.file_search_ui.reveal.is_some() {
                self.file_search_ui = Default::default();
            }
            return;
        }
        let ui = &mut self.file_search_ui;
        if !self.workspace.tree_loading
            && let Some(path) = ui.reveal.take()
            && self.file_viewer_ui.selected_tree_path.as_ref() == Some(&path)
        {
            if let Some(row) = self.workspace.tree.iter().position(|e| e.path == path) {
                self.project_scroll
                    .scroll_to_item(row, ScrollStrategy::Center);
            } else {
                self.notice = Some(tr!(FILE_SEARCH_GONE).into());
            }
        }
        let query = self.file_viewer_ui.tree_filter.read(cx).text().trim();
        if query == ui.query && (ui.timer.is_some() || query == self.workspace.file_search.query())
        {
            return;
        }
        if query.is_empty() {
            self.file_search_ui = Default::default();
            self.workspace.set_file_search("", false);
            return;
        }
        ui.query = query.to_owned();
        ui.reveal = None;
        self.workspace.file_search.defer_query();
        let delay = if self.workspace.file_search.has_index() {
            25
        } else {
            75
        };
        let timer = cx.background_executor().timer(Duration::from_millis(delay));
        // Replacing the task cancels the timer but keeps a valid index read
        // alive across rapid edits. Never pass typed strings to Git.
        ui.timer = Some(cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |view, cx| {
                let include = view.workspace.file_search.includes_ignored();
                view.apply_file_query(include, cx);
            });
        }));
    }

    fn apply_file_query(&mut self, include: bool, cx: &mut Context<Self>) {
        let ui = &mut self.file_search_ui;
        ui.timer = None;
        ui.reset_scroll |= ui.query != self.workspace.file_search.query();
        self.workspace.set_file_search(&ui.query, include);
        cx.notify();
    }

    // Change the viewport only when its new rows are ready. While searching,
    // the previous rows stay at their previous scroll offset.
    pub(super) fn file_search_published(&mut self, previous_cursor: usize) {
        let ui = &mut self.file_search_ui;
        let cursor = self.workspace.file_search.cursor();
        if std::mem::take(&mut ui.reset_scroll) {
            ui.scrollbar = ListScrollbar::default();
            ui.scroll = UniformListScrollHandle::new();
        } else if cursor != previous_cursor {
            ui.scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
        }
    }

    fn file_results_current(&self) -> bool {
        let state = &self.workspace.file_search;
        self.workspace.panel == Panel::ProjectFiles
            && self.file_search_ui.timer.is_none()
            && state.ready()
            && state.query() == self.file_search_ui.query
    }

    fn accepts_file_row(&self, rows: &Arc<SearchResults>) -> bool {
        self.file_results_current()
            && self
                .workspace
                .file_search
                .results()
                .is_some_and(|active| Arc::ptr_eq(active, rows))
    }

    pub(super) fn step_file_search(&mut self, down: bool, cx: &mut Context<Self>) {
        if !self.file_results_current() || self.file_viewer_ui.tree_filter.read(cx).is_composing() {
            return;
        }
        let Some(last) = self
            .workspace
            .file_search
            .results()
            .and_then(|r| r.len().checked_sub(1))
        else {
            return;
        };
        let ui = &mut self.file_search_ui;
        let old = self.workspace.file_search.cursor();
        let cursor = if down {
            (old + 1).min(last)
        } else {
            old.saturating_sub(1).min(last)
        };
        self.workspace.file_search.select(cursor);
        ui.scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub(super) fn open_search_hit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.file_results_current() || self.file_viewer_ui.tree_filter.read(cx).is_composing() {
            return;
        }
        if let Some(rows) = self.workspace.file_search.results().cloned()
            && let Some(hit) = rows.get(self.workspace.file_search.cursor())
        {
            self.with_search_path(&rows, &hit.path, window, cx, |view, path, window, cx| {
                view.open_project_file_tab(path, true, window, cx);
            });
        }
    }

    pub(super) fn reveal_search_hit(
        &mut self,
        rows: &Arc<SearchResults>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.with_search_path(rows, path, window, cx, |view, path, window, cx| {
            view.reveal_project_path(&path, window, cx);
        });
    }

    // Resolve only the chosen result, before showing a loading tab. Resolving
    // the entire index would put filesystem I/O on every search.
    pub(super) fn with_search_path(
        &mut self,
        rows: &Arc<SearchResults>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        // A popup can outlive its query or worktree. Only act on the row
        // that originally opened it, never the current cursor or editor.
        if !self.accepts_file_row(rows) {
            return;
        }
        #[cfg(windows)]
        {
            let Some(target) = self.active_worktree().cloned() else {
                return;
            };
            let ticket = Arc::new(());
            let current = Arc::downgrade(&ticket);
            self.file_search_ui.pending_path = Some(ticket);
            let rows = rows.clone();
            let path = path.to_owned();
            cx.spawn_in(window, async move |weak, cx| {
                let root = target.root.clone();
                let path = cx
                    .background_executor()
                    .spawn(async move { githalo::project_files::disk_spelling(&root, &path) })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = weak.update(cx, |view, cx| {
                        if current.strong_count() != 0
                            && view.active_worktree() == Some(&target)
                            && view.accepts_file_row(&rows)
                        {
                            apply(view, path, window, cx);
                        }
                    });
                });
            })
            .detach();
        }
        #[cfg(not(windows))]
        apply(self, path.to_owned(), window, cx);
    }

    fn reveal_project_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.file_viewer_ui
            .tree_filter
            .update(cx, |field, cx| field.clear(window, cx));
        self.sync_file_search(cx);
        self.file_viewer_ui.selected_tree_path = Some(path.to_owned());
        let parent = path.parent().map(PathBuf::from).unwrap_or_default();
        self.file_search_ui.reveal = Some(path.to_owned());
        self.focus.focus(window, cx);
        self.dispatch(Action::ExpandProjectDir(parent), cx);
    }

    pub(super) fn file_search_panel(
        &self,
        tree: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        let ui = &self.file_search_ui;
        let state = &self.workspace.file_search;
        let include = state.includes_ignored();
        let ready = self.file_results_current();
        let busy = ui.timer.is_some() || state.busy();
        let rows = state.results();
        let count = rows.map_or(0, |r| r.len());
        let limited = rows.is_some_and(|r| r.limited());
        let summary = if state.searching_ignored() {
            tr!(FILE_SEARCH_IGNORED_LOADING).to_owned()
        } else if busy && (count == 0 || !state.has_index()) {
            tr!(FILE_SEARCH_LOADING).to_owned()
        } else if rows.is_some() {
            tr_format!(CommonFiles, count)
        } else {
            String::new()
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .min_w_0()
            .flex_shrink_0()
            .px(px(9.))
            .pb(px(5.))
            .gap(px(5.))
            .text_size(rems(0.69))
            .text_color(rgb(theme().muted))
            .child(elide(summary).flex_1())
            .child(
                div()
                    .id("include-ignored")
                    .role(Role::Button)
                    .tab_index(0)
                    .aria_label(tr!(FILE_SEARCH_INCLUDE_IGNORED))
                    .aria_selected(include)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(3.))
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if include {
                        theme().brand
                    } else {
                        theme().border
                    }))
                    .when(include, |el| {
                        el.bg(rgb(theme().active))
                            .text_color(rgb(theme().brand_text))
                    })
                    .hover(|s| s.border_color(rgb(theme().brand)))
                    .focus_visible(|s| s.border_color(rgb(theme().link)))
                    .tooltip(tooltip(tr!(FILE_SEARCH_INCLUDE_HINT).into()))
                    .child(icon_sized(
                        if include { Icon::Eye } else { Icon::EyeOff },
                        if include {
                            theme().brand_text
                        } else {
                            theme().muted
                        },
                        12.,
                    ))
                    .child(tr!(FILE_SEARCH_INCLUDE_IGNORED))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.apply_file_query(!include, cx);
                        view.file_viewer_ui
                            .tree_filter
                            .focus_handle(cx)
                            .focus(window, cx);
                    })),
            );
        let mut panel = div().flex().flex_col().flex_1().min_h_0().child(header);
        let warning = if ui.timer.is_some() {
            None
        } else if let Some(error) = state.error() {
            Some(if ready && include {
                tr!(FILE_SEARCH_EXTRA_FAILED)
            } else if error == SearchError::Timeout {
                tr!(FILE_SEARCH_TIMED_OUT)
            } else {
                tr!(FILE_SEARCH_FAILED)
            })
        } else if ready && limited {
            Some(tr!(FILE_SEARCH_LIMITED))
        } else {
            None
        };
        if let Some(message) = warning {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .pb(px(4.))
                    .gap(px(5.))
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().warning))
                    .child(div().flex_1().min_w_0().child(message))
                    .when(state.error().is_some(), |row| {
                        row.child(
                            icon_button("retry-file-search", Icon::Reload, tr!(COMMON_RETRY))
                                .size(px(22.))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.dispatch(Action::ReloadProjectTree, cx)
                                })),
                        )
                    }),
            );
        }
        if let Some(rows) = rows.filter(|r| !r.is_empty()) {
            // The matcher already holds the full order as compact IDs.
            // Only materialize the visible range, even when dragging to the end.
            let rows = Arc::clone(rows);
            let weak = cx.weak_entity();
            let list =
                gpui::uniform_list("file-search-results", count, move |range, window, cx| {
                    let Some(entity) = weak.upgrade() else {
                        return Vec::new();
                    };
                    let view = entity.read(cx);
                    range
                        .filter_map(|i| {
                            let hit = rows.get(i)?;
                            Some(view.file_result_row(i, hit, &rows, &entity, window))
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&ui.scroll)
                .flex_1()
                .min_w_0()
                .h_full()
                .when(!ready, |list| {
                    list.opacity(if state.has_index() { 1. } else { 0.75 })
                });
            let track = div()
                .id("file-search-scrollbar")
                .w(px(12.))
                .flex_shrink_0()
                .h_full();
            panel = panel.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(
                        ui.scrollbar
                            .render(track, ui.scroll.clone(), |_, _| {}, |_| None),
                    ),
            );
        } else if ready && !busy && warning.is_none() {
            panel = panel.child(empty(tr!(FILE_SEARCH_EMPTY)));
        } else if rows.is_none() && !self.workspace.tree.is_empty() {
            // On the initial read keep the previous tree, but block interaction
            // until we can show results for the current query.
            panel = panel.child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(tree.opacity(0.55))
                    .child(div().absolute().inset_0().occlude()),
            );
        }
        panel
    }

    fn file_result_row(
        &self,
        index: usize,
        hit: FileHit,
        rows: &Arc<SearchResults>,
        entity: &gpui::Entity<Self>,
        window: &Window,
    ) -> AnyElement {
        let FileHit {
            path,
            ignored,
            untracked,
        } = hit;
        let selected = self.workspace.file_search.cursor() == index;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let parent = path.parent().unwrap_or(Path::new("")).to_string_lossy();
        let marks = rows.highlights(index);
        let parent = if parent.is_empty() {
            tr!(EDITOR_REPOSITORY_ROOT).to_owned()
        } else {
            parent.into_owned()
        };
        let status = self
            .workspace
            .project_file_status(&path)
            .filter(|_| !ignored)
            .or(untracked.then_some(FileGitStatus::Untracked));
        let color = match status {
            Some(FileGitStatus::Modified) => theme().link,
            Some(FileGitStatus::Added | FileGitStatus::Untracked) => theme().success,
            Some(FileGitStatus::Conflicted) => theme().error,
            None if ignored => theme().subtle,
            None => theme().text,
        };
        let label = path.to_string_lossy().into_owned();
        let mut row = div()
            .id(("file-search-hit", index))
            .group("file-search-hit")
            .role(Role::ListItem)
            .aria_label(label.clone())
            .aria_selected(selected)
            .flex()
            .relative()
            .w_full()
            .min_w_0()
            .items_center()
            .px(px(8.))
            .gap(px(6.))
            .h(rems(2.65))
            .rounded(px(5.))
            .when(selected, |r| {
                r.bg(rgb(theme().active)).child(selection_bar())
            })
            .child(file_type_icon(&path))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(rems(0.80))
                            .line_height(rems(1.12))
                            .text_color(rgb(color))
                            .child(highlight(name.into_owned(), marks.name)),
                    )
                    .child(
                        div()
                            .id("hit-path")
                            .truncate()
                            .text_ellipsis_start()
                            .text_size(rems(0.68))
                            .line_height(rems(1.0))
                            .text_color(rgb(theme().muted))
                            .tooltip(tooltip(label))
                            .child(highlight(parent, marks.parent)),
                    ),
            )
            .when_some(status, |r, s| {
                r.child(
                    div()
                        .text_size(rems(0.68))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(color))
                        .child(s.badge()),
                )
            })
            .when(ignored, |r| {
                r.aria_description(tr!(EDITOR_GIT_IGNORED_FILE)).child(
                    div()
                        .id("ignored-hit")
                        .tooltip(tooltip(tr!(EDITOR_GIT_IGNORED_FILE).into()))
                        .child(icon_sized(
                            Icon::EyeOff,
                            theme().muted,
                            14. * self.ui_scale as f32 / 100.,
                        )),
                )
            });
        if self.accepts_file_row(rows) {
            let open_rows = Arc::clone(rows);
            let reveal_rows = Arc::clone(rows);
            let menu_rows = Arc::clone(rows);
            let target = path.clone();
            row = row
                .hover(move |s| {
                    s.bg(rgb(if selected {
                        theme().active
                    } else {
                        theme().hover
                    }))
                })
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        if !view.accepts_file_row(&open_rows) {
                            return;
                        }
                        view.workspace.file_search.select(index);
                        if event.click_count() >= 2 {
                            view.open_search_hit(window, cx)
                        } else {
                            view.file_viewer_ui
                                .tree_filter
                                .focus_handle(cx)
                                .focus(window, cx);
                            if let Some(hit) = open_rows.get(index) {
                                view.with_search_path(
                                    &open_rows,
                                    &hit.path,
                                    window,
                                    cx,
                                    |view, path, window, cx| {
                                        view.preview_project_file(path, window, cx);
                                    },
                                );
                            }
                            cx.notify();
                        }
                    },
                ))
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(
                        entity,
                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                            if !view.accepts_file_row(&menu_rows) {
                                return;
                            }
                            view.workspace.file_search.select(index);
                            view.open_menu(
                                MenuKind::ProjectEntry(ProjectEntryMenuTarget::SearchFile {
                                    path: path.clone(),
                                    results: Arc::downgrade(&menu_rows),
                                }),
                                event.position,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        },
                    ),
                )
                .child(
                    icon_button("reveal-file", Icon::Target, tr!(FILE_SEARCH_REVEAL))
                        .size(rems(1.35))
                        .when(!selected, |b| {
                            b.opacity(0.)
                                .group_hover("file-search-hit", |s| s.opacity(1.))
                                .focus_visible(|s| s.opacity(1.))
                        })
                        .on_click(window.listener_for(entity, move |view, _, window, cx| {
                            cx.stop_propagation();
                            view.reveal_search_hit(&reveal_rows, &target, window, cx);
                        })),
                );
        } else {
            row = row.child(div().size(rems(1.35)).flex_shrink_0());
        }
        row.into_any_element()
    }
}

fn highlight(label: String, ranges: Vec<std::ops::Range<usize>>) -> StyledText {
    let text = StyledText::new(label);
    if ranges.is_empty() {
        return text;
    }
    text.with_highlights(ranges.into_iter().map(|range| {
        (
            range,
            gpui::HighlightStyle {
                color: Some(rgb(theme().brand_text).into()),
                background_color: Some(rgb(theme().brand_bg).into()),
                ..Default::default()
            },
        )
    }))
}
