use githalo::i18n::is_zh;
use githalo::tr;
use githalo::tr_format;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Weak};

use githalo::code_style;
use githalo::history::{
    format_commit_detail_time, format_commit_exact_datetime, format_commit_time,
};
use githalo::i18n::{
    COMMIT_DETAILS_SPLIT_SCALE, CommitDetailsPosition, CommitTimeFormat,
    DEFAULT_COMMIT_DETAILS_BOTTOM_HEIGHT,
};
use githalo::syntax::{self, SyntaxSpan};
use githalo::workspace::{
    Action, ChangedFile, Commit, CommitRef, CommitRefKind, ParentChangesGroup, Workspace,
    WorktreeId,
};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Div,
    Font, FontStyle, FontWeight, HighlightStyle, Hitbox, HitboxBehavior, Hsla,
    ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, Role, ScrollStrategy, ScrollWheelEvent, SharedString, Stateful,
    StyledText, TextAlign, TextLayout, TextRun, TextSystem, Window, WindowTextSystem, canvas, div,
    fill, point, prelude::*, px, relative, rems, rgb, rgba, size, uniform_list,
};

use super::branches::short_branch_display;
use super::change_menu::{CommitChangeDirTarget, CommitChangeFileTarget};
use super::components::*;
use super::file_icons::{file_type_icon, folder_type_icon};
use super::graph;
use super::overlay::MenuKind;
use super::scrollbar::{ListScrollbar, read_vscroll_metrics};
use super::{
    DesktopView, LogExtendNext, LogExtendPrev, LogSelectAll, LogSelectNext, LogSelectPrev, MainPane,
};

mod columns;
pub(super) mod context;
mod dock;
mod file_change;
mod file_tabs;
mod hosted;
mod portraits;
mod preview;
mod read_only;
pub(super) use read_only::ReadOnlyDiff;
mod ref_overflow;
mod snapshot;
mod tabs;
pub(super) use columns::{HashTarget, RefDrag};
pub(super) use dock::HistoryDock;
pub(super) use portraits::Portraits;
pub(super) use ref_overflow::RefPopup;
pub(super) use snapshot::Snapshot;
pub(super) use tabs::{MainTabs, Tab};

#[derive(Clone, Copy, Eq, PartialEq)]
enum SummaryMode {
    Compact,
    Right { split: Option<u16> },
    Preview,
    Fill,
}

const COMMIT_SUMMARY_MIN_REMS: f32 = 5.5;
const CHANGED_FILES_MIN_REMS: f32 = 6.;

#[derive(Clone, Copy)]
struct CommitDetailsSplitGeometry {
    summary_height: Pixels,
    panel_height: Pixels,
}

pub(super) struct CommitDetailsSplitDrag {
    origin_y: Pixels,
    geometry: CommitDetailsSplitGeometry,
    split: Option<u16>,
}

impl CommitDetailsSplitDrag {
    fn split_at(&self, mouse_y: Pixels, rem_size: Pixels) -> Option<u16> {
        let max = (self.geometry.panel_height
            - HORIZONTAL_SPLITTER_HEIGHT
            - rem_size * CHANGED_FILES_MIN_REMS)
            .max(px(0.));
        let min = (rem_size * COMMIT_SUMMARY_MIN_REMS).min(max);
        let height = (self.geometry.summary_height + mouse_y - self.origin_y).clamp(min, max);
        if (height - self.geometry.summary_height).abs() < px(1.) {
            return None;
        }
        let ratio = (height / self.geometry.panel_height * f32::from(COMMIT_DETAILS_SPLIT_SCALE))
            .round() as u16;
        Some(ratio.clamp(1, COMMIT_DETAILS_SPLIT_SCALE - 1))
    }
}

pub(super) const SIDE_BY_SIDE_MIN_WIDTH: f32 = 680.;
const MAX_WRAPPED_COMMIT_REFS: usize = 8;
const COMMIT_SUMMARY_INSET: Pixels = px(13.);
const COMMIT_REF_GAP: Pixels = px(4.);
const COMMIT_REF_ROW_REMS: f32 = 1.4;
const COMMIT_REF_VIEWPORT_REMS: f32 = 6.3;

impl DesktopView {
    pub(super) fn history(
        &self,
        available: Pixels,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.workspace.panel == super::Panel::ProjectFiles {
            self.history_details.visible_diff.set(None);
            return self.project_files_pane(available, cx);
        }
        let pane = self.main_pane();
        let working_diff = pane == MainPane::Working;
        let stash_diff = pane == MainPane::Stash;
        let shelf_diff = pane == MainPane::Shelf;
        let task_active = working_diff || stash_diff || shelf_diff;
        let custom_tab = self.custom_tabs.active();
        let custom_tab_active = matches!(pane, MainPane::Custom(_));
        // Only a file opened from this commit's tree shares its navigation.
        // Independent comparisons and snapshots of other revisions stay standalone.
        let tree_tab =
            custom_tab.filter(|tab| custom_tab_active && self.current_snapshot_path(tab).is_some());
        let has_commit_file = self.workspace.selected_file.is_some();
        let commit_diff = pane == MainPane::Expanded;
        let active_project_file = self.active_open_project_file();
        let project_file_active = pane == MainPane::Files;
        let log_active = pane == MainPane::History;
        let branches_panel_width = self.branches_ui.panel_width(available);
        let scale = self.ui_scale as f32 / 100.;
        let show_branch_column = self.branch_column_visible() && available >= px(490. * scale);
        let branches_occupied = if show_branch_column {
            branches_panel_width + px(4.)
        } else {
            px(0.)
        };
        let log_and_details_width = (available - branches_occupied).max(px(280.));
        let place = DiffPlace::docked(
            self.commit_details_position,
            log_and_details_width,
            scale,
            show_branch_column,
            self.commit_diff_in_history && has_commit_file,
        );
        let details_bottom =
            place == DiffPlace::Bottom || (place == DiffPlace::Compact && tree_tab.is_some());
        let compact_history = place == DiffPlace::Compact && tree_tab.is_none();
        // A requested file preview may temporarily reveal a hidden dock.
        // Do not change the user's saved layout preference.
        let details_visible = (has_commit_file && self.history_details.preview.located)
            || if compact_history {
                self.compact_history_details || (has_commit_file && self.show_commit_details)
            } else {
                self.show_commit_details
            };
        let visible_diff = if commit_diff {
            Some(DiffPlace::Expanded)
        } else if log_active && details_visible && has_commit_file {
            place.visible_unless_parked(self.history_details.diff_parked)
        } else {
            None
        };
        self.history_details.visible_diff.set(visible_diff);
        let reviewing = visible_diff == Some(DiffPlace::Review);
        let log_selected = log_active && !reviewing;
        let inline_path = self
            .workspace
            .selected_file
            .as_deref()
            .filter(|_| visible_diff.is_some_and(DiffPlace::inline));
        let log_tab_title = tr!(LOG_HISTORY);
        // Other task panels may explicitly open a source file alongside a diff.
        // Switching back to History should not carry over the Files tab strip.
        let show_files = project_file_active
            || (self.workspace.panel != super::Panel::Repositories
                && !self.workspace.open_project_files.is_empty());
        let has_documents = !log_active
            || show_files
            || !self.custom_tabs.tabs.is_empty()
            || has_commit_file
            || self.workspace.panel != super::Panel::Repositories;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(theme().panel))
            .overflow_hidden()
            // The second press may now hit the newly rendered preview, e.g. for a
            // file at the bottom of the tree. Use the OS double-click sequence
            // and the first press location, without a delayed single-click timer.
            .capture_any_mouse_down(cx.listener(move |view, ev: &MouseDownEvent, window, cx| {
                let first = view.history_details.file_click.take();
                if log_active
                    && details_visible
                    && view.overlay.is_none()
                    && view.workspace.selected_file.is_some()
                    && is_file_double_click(first, ev)
                {
                    cx.stop_propagation();
                    view.expand_commit_diff(window, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(rems(2.1875))
                    .px(px(8.))
                    .flex_shrink_0()
                    .bg(rgb(theme().sidebar_bg))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .when(!has_documents, |row| {
                        row.child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!(LOG_HISTORY)),
                        )
                        .child(self.log_meta(cx))
                    })
                    .when(has_documents, |row| {
                        let strip = div()
                            .id("main-tab-strip")
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .track_scroll(&self.main_tabs.scroll)
                            .items_center()
                            .gap(px(4.))
                            .child(
                                self.main_tabs.tab(
                                    log_selected.then_some(Tab::History),
                                    workspace_tab("log-tab", log_tab_title, log_selected)
                                        .child(icon(
                                            Icon::Branch,
                                            if log_selected {
                                                theme().brand_text
                                            } else {
                                                theme().muted
                                            },
                                        ))
                                        .child(elide(log_tab_title).max_w(px(240.)))
                                        .when(!log_selected, |tab| {
                                            tab.on_click(cx.listener(|view, _, window, cx| {
                                                view.activate_history_tab(window, cx);
                                            }))
                                        }),
                                ),
                            )
                            .when(show_files, |tabs| {
                                tabs.children(self.project_document_tabs(project_file_active, cx))
                            })
                            .when_some(self.workspace.selected_file.as_deref(), |tabs, path| {
                                let active = commit_diff || reviewing;
                                let return_to_dock =
                                    place == DiffPlace::Review || tree_tab.is_some();
                                let tab =
                                    workspace_tab("commit-diff-tab", tr!(LOG_COMMIT_DIFF), active)
                                        .pr(px(3.))
                                        .tooltip(tooltip(path.display().to_string()))
                                        .child(icon(
                                            Icon::Compare,
                                            if active {
                                                theme().brand_text
                                            } else {
                                                theme().muted
                                            },
                                        ))
                                        .child(
                                            elide(file_name(path))
                                                .text_ellipsis_middle()
                                                .max_w(px(180.)),
                                        )
                                        .child(
                                            workspace_tab_close(
                                                "close-commit-diff-tab",
                                                tr!(LOG_CLOSE_COMMIT_DIFF),
                                            )
                                            .on_click(
                                                cx.listener(|view, _, window, cx| {
                                                    cx.stop_propagation();
                                                    view.close_diff(cx);
                                                    view.focus.focus(window, cx);
                                                }),
                                            ),
                                        )
                                        .when(!active, |tab| {
                                            tab.on_click(cx.listener(move |view, _, window, cx| {
                                                view.deactivate_other_main_panes(cx);
                                                view.custom_tabs.active_id = None;
                                                view.history_details.diff_parked = false;
                                                view.toggle_snapshot(false, cx);
                                                if return_to_dock
                                                    && (view.show_commit_details
                                                        || view.history_details.preview.located)
                                                {
                                                    view.focus.focus(window, cx);
                                                    cx.notify();
                                                } else {
                                                    view.expand_commit_diff(window, cx);
                                                }
                                            }))
                                        });
                                tabs.child(
                                    self.main_tabs.tab(active.then_some(Tab::CommitDiff), tab),
                                )
                            })
                            .when_some(
                                match self.workspace.panel {
                                    githalo::workspace::Panel::Commit => Some(tr!(LOG_CHANGES)),
                                    githalo::workspace::Panel::Stash => {
                                        Some(match self.stash_sub_tab {
                                            super::StashSubTab::Stash => "Stash",
                                            super::StashSubTab::Shelf => "Shelf",
                                        })
                                    }
                                    _ => None,
                                },
                                |tabs, label| {
                                    tabs.child(
                                        self.main_tabs.tab(
                                            task_active.then_some(Tab::Task),
                                            workspace_tab("task-workspace-tab", label, task_active)
                                                .child(icon(
                                                    Icon::File,
                                                    if task_active {
                                                        theme().brand_text
                                                    } else {
                                                        theme().muted
                                                    },
                                                ))
                                                .child(label)
                                                .on_click(cx.listener(|view, _, _, cx| {
                                                    view.task_workspace_active = true;
                                                    view.preview_first_task_file();
                                                    cx.notify();
                                                })),
                                        ),
                                    )
                                },
                            )
                            .children(self.render_custom_main_tab_strip(custom_tab_active, cx));
                        row.child(self.main_tabs.viewport(strip))
                            .when(log_selected, |row| {
                                row.child(self.log_meta(cx).max_w(rems(16.)))
                            })
                    })
                    .when(log_active || tree_tab.is_some(), |tabs| {
                        let details_shown = details_visible;
                        tabs.when(!compact_history || !details_shown, |tabs| {
                            tabs.child(self.history_display_button(cx))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    text_button(
                                        "toggle-commit-details",
                                        if compact_history && details_shown {
                                            tr!(LOG_BACK_HISTORY)
                                        } else {
                                            tr!(LOG_DETAILS)
                                        },
                                        false,
                                    )
                                    .aria_expanded(details_shown)
                                    .h(rems(1.55))
                                    .when(details_shown, |b| {
                                        b.bg(rgb(theme().brand_bg))
                                            .text_color(rgb(theme().brand_text))
                                    })
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            view.history_details.preview.located = false;
                                            if compact_history {
                                                view.compact_history_details = !details_shown;
                                                if details_shown && has_commit_file {
                                                    view.close_diff(cx);
                                                    return;
                                                }
                                            } else {
                                                view.show_commit_details = !details_shown;
                                                view.save_preferences();
                                                view.refresh_app_menus(cx);
                                            }
                                            cx.notify();
                                        },
                                    )),
                                )
                                .when(place != DiffPlace::Compact && details_shown, |bar| {
                                    let t = theme();
                                    bar.child(
                                        div()
                                            .h(rems(1.55))
                                            .p(px(2.))
                                            .rounded(px(6.))
                                            .bg(rgb(t.sidebar_bg))
                                            .border_1()
                                            .border_color(rgb(t.border))
                                            .flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap(px(2.))
                                            .children(
                                                [
                                                    (
                                                        CommitDetailsPosition::Right,
                                                        "commit-details-dock-right",
                                                        Icon::PanelRight,
                                                        tr!(LOG_DOCK_COMMIT_DETAILS_RIGHT),
                                                    ),
                                                    (
                                                        CommitDetailsPosition::Bottom,
                                                        "commit-details-dock-bottom",
                                                        Icon::PanelBottom,
                                                        tr!(LOG_DOCK_COMMIT_DETAILS_BOTTOM),
                                                    ),
                                                ]
                                                .into_iter()
                                                .map(|(pos, id, kind, tip)| {
                                                    let active =
                                                        self.commit_details_position == pos;
                                                    div()
                                                        .id(id)
                                                        .role(Role::Button)
                                                        .aria_label(tip)
                                                        .aria_selected(active)
                                                        .tab_index(0)
                                                        .tooltip(tooltip(tip.to_owned()))
                                                        .h_full()
                                                        .w(px(22.))
                                                        .rounded(px(4.))
                                                        .border_1()
                                                        .border_color(rgb(if active {
                                                            t.brand_border
                                                        } else {
                                                            t.sidebar_bg
                                                        }))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .when(active, |b| b.bg(rgb(t.brand_bg)))
                                                        .hover(move |s| {
                                                            s.bg(rgb(if active {
                                                                t.brand_bg
                                                            } else {
                                                                t.hover
                                                            }))
                                                        })
                                                        .focus_visible(move |s| {
                                                            s.border_color(rgb(t.brand))
                                                        })
                                                        .child(icon(
                                                            kind,
                                                            if active {
                                                                t.brand_text
                                                            } else {
                                                                t.muted
                                                            },
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |view, _, _, cx| {
                                                                view.set_commit_details_position(
                                                                    pos, cx,
                                                                );
                                                            },
                                                        ))
                                                }),
                                            ),
                                    )
                                }),
                        )
                    }),
            )
            .child(if working_diff {
                self.changes_workspace(available, viewport_height, cx)
            } else if stash_diff {
                self.stash_patch(available, cx)
            } else if shelf_diff {
                self.shelf_patch(available, cx)
            } else if let Some(tab) = custom_tab.filter(|_| tree_tab.is_none()) {
                self.render_active_custom_tab(tab, cx)
            } else if commit_diff && let Some(path) = self.workspace.selected_file.as_deref() {
                self.main_commit_patch(path, available, DiffPlace::Expanded, cx)
            } else if let Some(open) = active_project_file.filter(|_| project_file_active) {
                self.project_file_viewer(open, available, cx)
            } else {
                let mut row = div().flex().flex_1().min_h_0().min_w_0();
                if show_branch_column {
                    row = row.child(self.branches_panel(branches_panel_width, cx));
                }
                // Build exactly one main document. The file tree retains its
                // own scroll handle and never depends on the rendered document.
                let main = |width, cx: &mut Context<Self>| {
                    if let Some(tab) = tree_tab {
                        self.render_active_custom_tab(tab, cx)
                    } else if reviewing && let Some(path) = self.workspace.selected_file.as_deref()
                    {
                        self.main_commit_patch(path, width, DiffPlace::Review, cx)
                    } else {
                        self.log(width, cx)
                    }
                };
                if compact_history && details_visible {
                    row.child(self.details(
                        log_and_details_width,
                        viewport_height,
                        place,
                        inline_path,
                        cx,
                    ))
                } else if details_visible && details_bottom {
                    let max_bottom_h =
                        (viewport_height - px(268. * scale)).clamp(px(134.), px(640.));
                    let bottom_h = self
                        .commit_details_bottom_height
                        .min(max_bottom_h)
                        .max(px(134.));
                    let resize_handle = div()
                        .id("commit-details-bottom-resize")
                        .h(px(4.))
                        .flex_shrink_0()
                        .cursor(CursorStyle::ResizeUpDown)
                        .border_t_1()
                        .border_color(rgb(theme().border))
                        .hover(|s| s.bg(rgb(theme().brand_border)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                                if event.click_count >= 2 {
                                    view.commit_details_bottom_height =
                                        px(f32::from(DEFAULT_COMMIT_DETAILS_BOTTOM_HEIGHT));
                                    view.commit_details_bottom_drag = None;
                                    view.save_preferences();
                                    cx.notify();
                                } else {
                                    view.commit_details_bottom_drag =
                                        Some((event.position.y, view.commit_details_bottom_height));
                                }
                                cx.stop_propagation();
                            }),
                        );
                    row.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(main(log_and_details_width, cx))
                            .child(resize_handle)
                            .child(self.details_bottom(
                                log_and_details_width,
                                bottom_h,
                                inline_path,
                                cx,
                            )),
                    )
                } else if details_visible {
                    let dock = self.history_dock.layout(
                        inline_path.is_some(),
                        log_and_details_width,
                        scale,
                    );
                    row.relative()
                        .child(main(log_and_details_width - dock.width, cx))
                        .child(self.details(dock.width, viewport_height, place, inline_path, cx))
                        .child(self.history_dock_sash(dock, cx))
                } else {
                    row.child(main(log_and_details_width, cx))
                }
            })
    }

    /// Reveal the log without closing editors. A path requests the inline
    /// change preview; no path leaves the whole commit summary visible.
    pub(super) fn locate_file_commit(
        &mut self,
        target: &githalo::worktree::WorktreeTarget,
        oid: &str,
        path: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        if self.active_worktree() != Some(target) {
            self.notice = Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE).to_owned());
            return;
        }
        self.notice = None;
        self.show_repo_view(super::Panel::Repositories, cx);
        self.history_details.file_location = Some(FileLocation {
            target: target.clone(),
            oid: oid.to_owned(),
            path: path.map(Path::to_owned),
        });
        self.workspace.locate_commit(oid);
        self.sync_history_view(cx);
        self.log_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn reveal_file_commit(&mut self, cx: &mut Context<Self>) {
        if self.workspace.locating_commit().is_some() {
            return;
        }
        let Some(FileLocation { target, oid, path }) = self.history_details.file_location.take()
        else {
            return;
        };
        if self.active_worktree() != Some(&target)
            || self.workspace.selected_commit.as_deref() != Some(oid.as_str())
        {
            return;
        }
        let Some(source) = self.workspace.commit_position(&oid) else {
            return;
        };
        let index = if self.search.read(cx).text().trim().is_empty() {
            source
        } else if let Ok(i) = self.visible_commit_indices(cx).binary_search(&source) {
            i
        } else {
            // A normal Changed event would enqueue a second scroll to row 0.
            self.search
                .update(cx, |s, cx| s.restore_text(String::new(), cx));
            source
        };
        self.log_scroll
            .scroll_to_item_strict(index, ScrollStrategy::Center);
        if let Some(path) = path {
            self.history_details
                .request_file_reveal(&self.workspace, path);
        }
    }

    fn visible_commit_indices(&self, cx: &App) -> Rc<Vec<usize>> {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let commits = &self.workspace.commits;
        {
            let cache = self.history_details.log_cache.borrow();
            if cache.query == query
                && let Some(indices) = &cache.visible_indices
            {
                return indices.clone();
            }
        }
        let query_parts = query.split_whitespace().collect::<Vec<_>>();
        let indices: Vec<usize> = commits
            .iter()
            .enumerate()
            .filter_map(|(index, commit)| {
                if query_parts.is_empty() {
                    return Some(index);
                }
                let subject = commit.subject.to_lowercase();
                let author = commit.author.to_lowercase();
                let refs_lower: Vec<String> =
                    commit.refs.iter().map(|r| r.name.to_lowercase()).collect();
                query_parts
                    .iter()
                    .all(|token| {
                        if let Some(val) = token.strip_prefix("author:") {
                            author.contains(val)
                        } else if let Some(val) = token.strip_prefix("branch:") {
                            refs_lower.iter().any(|r| r.contains(val))
                        } else if let Some(val) = token.strip_prefix("after:") {
                            commit.date.as_str() >= val
                        } else if let Some(val) = token.strip_prefix("before:") {
                            commit.date.as_str() <= val
                        } else {
                            subject.contains(token)
                                || author.contains(token)
                                || commit.oid.contains(token)
                                || refs_lower.iter().any(|r| r.contains(token))
                        }
                    })
                    .then_some(index)
            })
            .collect();
        let indices = Rc::new(indices);
        let mut cache = self.history_details.log_cache.borrow_mut();
        cache.query = query;
        cache.visible_indices = Some(indices.clone());
        indices
    }

    fn cached_commit_graph(&self) -> Option<Rc<graph::Graph>> {
        let commits = &self.workspace.commits;
        if commits.is_empty() {
            return None;
        }
        let mut cache = self.history_details.log_cache.borrow_mut();
        Some(
            cache
                .graph
                .get_or_insert_with(|| {
                    Rc::new(graph::Graph::from_commits(
                        commits,
                        self.workspace.displayed_first_parent,
                    ))
                })
                .clone(),
        )
    }

    fn handle_commit_click(
        &mut self,
        oid: &str,
        shift: bool,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.log_focus.focus(window, cx);
        if shift {
            let visible = self.visible_commit_indices(cx);
            let anchor = self
                .workspace
                .selection_anchor
                .as_deref()
                .or(self.workspace.selected_commit.as_deref())
                .unwrap_or(oid)
                .to_owned();
            let pos_of = |target: &str| {
                visible
                    .binary_search(&self.workspace.commit_position(target)?)
                    .ok()
            };
            if let (Some(a), Some(b)) = (pos_of(&anchor), pos_of(oid)) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                let oids: Vec<String> = visible[lo..=hi]
                    .iter()
                    .filter_map(|&idx| self.workspace.commits.get(idx).map(|c| c.oid.clone()))
                    .collect();
                self.dispatch(
                    Action::SelectCommits {
                        oids,
                        primary: Some(oid.to_owned()),
                        anchor: Some(anchor),
                    },
                    cx,
                );
                return;
            }
        }
        if toggle {
            let mut oids = if !self.workspace.selected_commits.is_empty() {
                self.workspace.selected_commits.clone()
            } else if let Some(cur) = self.workspace.selected_commit.clone() {
                vec![cur]
            } else {
                Vec::new()
            };
            if let Some(pos) = oids.iter().position(|existing| existing == oid) {
                if oids.len() > 1 {
                    oids.remove(pos);
                    let next_primary = if self.workspace.selected_commit.as_deref() == Some(oid) {
                        oids.first().cloned()
                    } else {
                        self.workspace.selected_commit.clone()
                    };
                    let next_anchor = next_primary.clone();
                    self.dispatch(
                        Action::SelectCommits {
                            oids,
                            primary: next_primary,
                            anchor: next_anchor,
                        },
                        cx,
                    );
                }
            } else {
                oids.push(oid.to_owned());
                self.dispatch(
                    Action::SelectCommits {
                        oids,
                        primary: Some(oid.to_owned()),
                        anchor: Some(oid.to_owned()),
                    },
                    cx,
                );
            }
            return;
        }
        self.dispatch(Action::SelectCommit(oid.to_owned()), cx);
    }

    fn move_commit_selection(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let visible = self.visible_commit_indices(cx);
        if visible.is_empty() {
            return;
        }
        let cur_pos = self
            .workspace
            .selected_commit
            .as_deref()
            .and_then(|oid| self.workspace.commit_position(oid))
            .and_then(|index| visible.binary_search(&index).ok())
            .unwrap_or(0);
        let next_pos = if delta < 0 {
            cur_pos.saturating_sub(delta.unsigned_abs())
        } else {
            (cur_pos + delta as usize).min(visible.len() - 1)
        };
        let Some(next_oid) = self
            .workspace
            .commits
            .get(visible[next_pos])
            .map(|c| c.oid.clone())
        else {
            return;
        };
        if extend {
            let anchor_oid = self
                .workspace
                .selection_anchor
                .clone()
                .or_else(|| self.workspace.selected_commit.clone())
                .unwrap_or_else(|| next_oid.clone());
            let anchor_pos = self
                .workspace
                .commit_position(&anchor_oid)
                .and_then(|index| visible.binary_search(&index).ok())
                .unwrap_or(cur_pos);
            let (lo, hi) = if anchor_pos <= next_pos {
                (anchor_pos, next_pos)
            } else {
                (next_pos, anchor_pos)
            };
            let oids: Vec<String> = visible[lo..=hi]
                .iter()
                .filter_map(|&idx| self.workspace.commits.get(idx).map(|c| c.oid.clone()))
                .collect();
            self.dispatch(
                Action::SelectCommits {
                    oids,
                    primary: Some(next_oid),
                    anchor: Some(anchor_oid),
                },
                cx,
            );
        } else {
            self.dispatch(Action::SelectCommit(next_oid), cx);
        }
        self.log_scroll
            .scroll_to_item(next_pos, ScrollStrategy::Nearest);
    }

    fn select_all_visible_commits(&mut self, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let visible = self.visible_commit_indices(cx);
        if visible.is_empty() {
            return;
        }
        let oids: Vec<String> = visible
            .iter()
            .filter_map(|&idx| self.workspace.commits.get(idx).map(|c| c.oid.clone()))
            .collect();
        let primary = self
            .workspace
            .selected_commit
            .clone()
            .filter(|p| oids.iter().any(|o| o == p))
            .or_else(|| oids.first().cloned());
        let anchor = primary.clone();
        self.dispatch(
            Action::SelectCommits {
                oids,
                primary,
                anchor,
            },
            cx,
        );
    }

    pub(super) fn toggle_first_parent(&mut self, cx: &mut Context<Self>) {
        self.tooltip_scope.invalidate();
        self.dispatch(Action::SetFirstParent(!self.workspace.first_parent), cx);
        self.save_preferences();
    }

    pub(super) fn history_filters(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let scope = match self.workspace.branch_filter.as_deref() {
            Some("HEAD") => tr!(COMMON_CURRENT_BRANCH).to_owned(),
            None => tr!(COMMON_ALL_BRANCHES).to_owned(),
            Some(reference) => middle_truncate_branch(short_branch_display(reference), 20),
        };
        let scale = self.ui_scale as f32 / 100.;
        let compact = width < px(945. * scale);
        let t = theme();
        let scope = if self.workspace.branch_filter.as_deref() == Some("HEAD")
            || self.workspace.branch_filter.is_none()
        {
            scope
        } else {
            middle_truncate_branch(&scope, if compact { 12 } else { 20 })
        };
        let scope_origin = self.history_details.scope_origin.clone();
        let open = matches!(
            self.overlay,
            Some(super::Overlay::Menu {
                kind: MenuKind::HistoryScope,
                ..
            })
        );
        let go = if compact {
            icon_button("cross-history", Icon::Search, tr!(CROSS_TITLE))
                .on_click(cx.listener(|v, _, w, cx| v.open_cross(None, w, cx)))
                .into_any_element()
        } else {
            text_button("cross-history", tr!(CROSS_TITLE), false)
                .child(icon(Icon::Search, t.brand))
                .on_click(cx.listener(|v, _, w, cx| v.open_cross(None, w, cx)))
                .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w_0()
            .flex_1()
            .justify_end()
            .on_children_prepainted(move |children, _, _| {
                scope_origin.set(children.first().map(|button| button.bottom_left()));
            })
            .child(
                text_button("history-scope", scope, false)
                    .aria_description(tr!(LOG_FILTER_HISTORY))
                    .aria_expanded(open)
                    .when(open, |b| {
                        b.bg(rgb(t.brand_bg))
                            .border_color(rgb(t.brand_border))
                            .text_color(rgb(t.brand_text))
                    })
                    .child(icon(
                        if open {
                            Icon::ChevronUp
                        } else {
                            Icon::ChevronDown
                        },
                        if open { t.brand_text } else { t.subtle },
                    ))
                    .on_click(cx.listener(|view, event: &gpui::ClickEvent, window, cx| {
                        let origin = view
                            .history_details
                            .scope_origin
                            .get()
                            .unwrap_or_else(|| event.position());
                        view.open_menu(MenuKind::HistoryScope, origin, window, cx)
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(rems(20.))
                    .id("history-search-help")
                    .tooltip(tooltip(
                        tr!(LOG_FILTERS_AUTHOR_BRANCH_AFTER_BEFORE).to_owned(),
                    ))
                    .child(self.search.clone()),
            )
            .child(go)
    }
    fn log_meta(&self, cx: &mut Context<Self>) -> Div {
        let filtered = !self.search.read(cx).text().trim().is_empty();
        let commits = &self.workspace.commits;
        let count = if filtered {
            self.visible_commit_indices(cx).len()
        } else {
            commits.len()
        };
        let selected_count = self.workspace.selected_commits.len();
        let mismatch = self.workspace.first_parent != self.workspace.displayed_first_parent;
        let failed = mismatch && self.workspace.history_failed;
        let can_load_more = !mismatch && commits.len() >= self.workspace.history_limit;
        let badge = if failed {
            tr!(LOG_WALK_FAILED)
        } else if mismatch && self.workspace.first_parent {
            tr!(LOG_WALK_APPLYING)
        } else if mismatch {
            tr!(LOG_WALK_RESTORING)
        } else {
            tr!(LOG_FIRST_PARENT_BADGE)
        };
        let dismiss = if mismatch {
            tr!(LOG_WALK_CANCEL)
        } else {
            tr!(LOG_FIRST_PARENT_CLEAR)
        };

        let total = commits.len();
        let meta = match (filtered, selected_count > 1) {
            _ if total == 0 && self.workspace.history_loading => {
                if self.history_details.delay.elapsed {
                    tr!(LOG_LOADING_RECENT_COMMITS_ACTION).to_owned()
                } else {
                    String::new()
                }
            }
            _ if total == 0 && self.workspace.history_failed => String::new(),
            (_, true) => tr_format!(LogSelectedLoaded, selected_count, total),
            (true, _) => tr_format!(LogMatchesLoaded, count, total),
            (_, _) => tr_format!(LogCommitsLoaded, total),
        };
        div()
            .h(rems(1.75))
            .px(px(10.))
            .flex()
            .min_w_0()
            .flex_1()
            .items_center()
            .gap(px(7.))
            .border_color(rgb(theme().border))
            .when(self.workspace.first_parent || mismatch, |bar| {
                bar.child(
                    div()
                        .id("first-parent-filter")
                        .role(Role::Button)
                        .aria_label(dismiss)
                        .tab_index(0)
                        .tooltip(tooltip(dismiss.into()))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .rounded(px(5.))
                        .px(px(6.))
                        .py(px(2.))
                        .cursor_pointer()
                        .bg(rgb(if failed {
                            theme().danger_bg
                        } else if mismatch {
                            theme().chrome
                        } else {
                            theme().active
                        }))
                        .text_color(rgb(if failed {
                            theme().error
                        } else if mismatch {
                            theme().muted
                        } else {
                            theme().brand_text
                        }))
                        .hover(|s| s.bg(rgb(theme().hover)))
                        .focus_visible(|s| s.bg(rgb(theme().hover)))
                        .text_size(rems(0.72))
                        .child(elide(badge))
                        .child(icon_sized(
                            Icon::Close,
                            if failed { theme().error } else { theme().muted },
                            11.,
                        ))
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_first_parent(cx))),
                )
            })
            .when(total > 0 && self.workspace.history_failed, |bar| {
                bar.child(
                    text_button("history-retry-loaded", tr!(COMMON_RETRY), false)
                        .on_click(cx.listener(|v, _, _, cx| v.dispatch(Action::RetryHistory, cx))),
                )
            })
            .child(
                elide(meta.clone())
                    .id("history-count")
                    .tooltip(tooltip(meta))
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(0.73))
                    .text_color(rgb(theme().muted)),
            )
            .when_some(
                self.workspace
                    .locating_commit()
                    .filter(|_| self.history_details.delay.elapsed),
                |row, oid| {
                    row.child(
                        elide(tr_format!(LogLocatingCommit, oid = short_oid(oid)))
                            .text_size(rems(0.73))
                            .text_color(rgb(theme().muted)),
                    )
                },
            )
            .when(self.workspace.history_offset() > 0 && !mismatch, |row| {
                row.child(
                    command_button(
                        "load-newer-history",
                        tr!(LOG_LOAD_NEWER),
                        false,
                        !self.workspace.history_loading,
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.dispatch(Action::LoadNewerHistory, cx))),
                )
            })
            .when(can_load_more, |row| {
                row.child(
                    text_button("load-more-history", tr!(LOG_LOAD_EARLIER), false).on_click(
                        cx.listener(|view, _, _, cx| {
                            if !view.workspace.history_loading {
                                view.dispatch(Action::LoadMoreHistory, cx);
                            }
                        }),
                    ),
                )
            })
            .when(selected_count > 1, |row| {
                row.child(
                    icon_button(
                        "clear-multi-log",
                        Icon::Close,
                        tr!(LOG_CLEAR_MULTI_SELECTION),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(oid) = view.workspace.selected_commit.clone() {
                            view.dispatch(Action::SelectCommit(oid), cx);
                        }
                    })),
                )
            })
    }
    fn log(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let total = self.workspace.commits.len();
        let filtered = !self.search.read(cx).text().trim().is_empty();
        // Unfiltered history is already in row order. A single first-parent
        // walk has one lane, so only visible rows need graph geometry.
        if !filtered && !self.history_details.log_cache.borrow().query.is_empty() {
            let mut cache = self.history_details.log_cache.borrow_mut();
            cache.query.clear();
            cache.visible_indices = None;
        }
        let visible = filtered.then(|| self.visible_commit_indices(cx));
        let count = visible.as_ref().map_or(total, |rows| rows.len());
        let linear = !filtered && self.workspace.linear_history();
        let graph = (!filtered && !linear && count > 0)
            .then(|| self.cached_commit_graph())
            .flatten();
        let natural_width = graph
            .as_ref()
            .map_or(if linear { 16. } else { 18. }, |g| g.width);
        let columns = columns::Layout::new(width, natural_width, self.ui_scale, self.log_display());
        self.history_details.columns.set(columns);
        // Filtering can unmount the hovered cell without sending a mouse-leave.
        if let Some(key @ ("log-hash", source)) = self.hovered_hint_bar.read(cx).row_owner
            && (columns.hash.is_none()
                || source >= total
                || visible
                    .as_ref()
                    .is_some_and(|rows| rows.binary_search(&source).is_err()))
        {
            self.hover_status_row(key, None, cx);
        }
        let graph_width = columns.graph;

        let header_row = (count > 0).then(|| {
            div()
                .id("history-columns")
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|view, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.open_history_display(ev.position, window, cx);
                    }),
                )
                .h(px(25.))
                .px(px(10.))
                .gap(px(8.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .border_b_1()
                .border_color(rgb(theme().border))
                .text_size(rems(0.6875))
                .text_color(rgb(theme().subtle))
                .child(
                    div()
                        .w(px(graph_width))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(tr!(LOG_GRAPH)),
                )
                .child(elide(tr!(LOG_SUBJECT)).flex_1())
                .when_some(columns.ref_column, |r, w| {
                    r.child(self.ref_header(columns, w, cx))
                })
                .when_some(columns.author, |r, width| {
                    r.child(div().w(width).flex_shrink_0().child(tr!(COMMON_AUTHOR)))
                })
                .when_some(columns.time, |r, width| {
                    let (symbol, label, next) = commit_time_toggle(self.commit_time_format);
                    r.child(
                        div()
                            .w(width)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(1.))
                            .whitespace_nowrap()
                            .child(
                                icon_button("log-time-format", symbol, label)
                                    .size(px(22.))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.set_commit_time_format(next, cx);
                                    })),
                            )
                            .child(tr!(LOG_WHEN)),
                    )
                })
                .when_some(columns.hash, |row, width| {
                    row.child(
                        div()
                            .w(width)
                            .flex_shrink_0()
                            .text_right()
                            .pr(px(3.))
                            .child(tr!(LOG_HASH)),
                    )
                })
        });

        // Keep the same neutral rows while a cold history read is pending.
        // Only the compact status in the toolbar changes after the delay.
        let content = if count == 0 && self.workspace.history_loading {
            pending_rows(16).into_any_element()
        } else if count == 0 && self.workspace.history_failed {
            workspace_empty(
                Icon::Reload,
                tr!(LOG_CANNOT_DISPLAY_COMMITS_REPOSITORY),
                tr!(LOG_RETRY_HINT),
            )
            .child(
                text_button("history-retry", tr!(COMMON_RETRY), true)
                    .on_click(cx.listener(|v, _, _, cx| v.dispatch(Action::RetryHistory, cx))),
            )
            .into_any_element()
        } else if count == 0 {
            let message = if !self.workspace.ready {
                tr!(LOG_OPENING_WORKSPACE_ACTION)
            } else if self.workspace.selected.is_none() {
                tr!(LOG_ADD_OR_SELECT_REPOSITORY_VIEW_COMMIT_HISTORY)
            } else if filtered {
                tr!(LOG_NO_MATCHING_COMMITS)
            } else {
                tr!(LOG_NO_COMMITS_YET_REPOSITORY)
            };
            if filtered && !self.workspace.history_loading {
                workspace_empty(
                    Icon::Search,
                    tr!(LOG_NO_MATCHING_COMMITS),
                    tr_format!(LogSearchedLoadedCommitsClearSearchOrChange, total),
                )
                .into_any_element()
            } else {
                empty(message).into_any_element()
            }
        } else {
            let view = cx.weak_entity();
            let now = chrono::Local::now();
            uniform_list("commit-list", count, move |range, window, cx| {
                let Some(entity) = view.upgrade() else {
                    return Vec::new();
                };
                let view = entity.read(cx);
                range
                    .filter_map(|index| {
                        let source = visible.as_ref().map_or(index, |rows| rows[index]);
                        let commit = view.workspace.commits.get(source)?;
                        let selected = if view.workspace.selected_commits.len() > 1 {
                            view.history_details
                                .log_cache
                                .borrow()
                                .multi_rows
                                .contains(&source)
                        } else {
                            view.workspace.selected_commit.as_deref() == Some(commit.oid.as_str())
                        };
                        let oid = commit.oid.clone();
                        let context_oid = commit.oid.clone();
                        let exact_time = format_commit_exact_datetime(commit);
                        let refs = ref_overflow::decorations(
                            &view.workspace.commits,
                            source,
                            columns,
                            &entity,
                            window,
                            cx,
                        );
                        Some(
                            log_entry()
                                .id(("commit", source))
                                .role(Role::ListItem)
                                .aria_label(tr_format!(
                                    LogValueAuthorExactTime,
                                    value = subject(commit),
                                    author = commit.author,
                                    exact_time
                                ))
                                .aria_selected(selected)
                                .aria_description(commit.oid.clone())
                                .tab_index(0)
                                .relative()
                                .when(selected, |row| {
                                    row.bg(rgb(theme().active)).child(selection_bar())
                                })
                                .hover(move |s| {
                                    s.bg(rgb(if selected {
                                        theme().active
                                    } else {
                                        theme().hover
                                    }))
                                })
                                .focus_visible(|s| s.bg(rgb(theme().active)))
                                .child(graph::cell(
                                    graph.clone(),
                                    source,
                                    graph_width,
                                    linear.then_some(commit),
                                ))
                                .child(commit_columns(
                                    commit,
                                    source,
                                    columns,
                                    (&now, view.commit_time_format, exact_time),
                                    || view.portraits.picture(commit, 17., &entity, window),
                                    refs,
                                ))
                                .when_some(columns.hash, |row, width| {
                                    row.child(columns::hash_cell(
                                        &view.workspace.commits,
                                        source,
                                        width,
                                        &entity,
                                        window,
                                    ))
                                })
                                .on_click(window.listener_for(
                                    &entity,
                                    move |view, event: &gpui::ClickEvent, window, cx| {
                                        let mods = event.modifiers();
                                        let toggle = mods.secondary();
                                        view.handle_commit_click(
                                            &oid, mods.shift, toggle, window, cx,
                                        );
                                    },
                                ))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    window.listener_for(
                                        &entity,
                                        move |view, event: &gpui::MouseDownEvent, window, cx| {
                                            view.log_focus.focus(window, cx);
                                            let in_multi = view.workspace.selected_commits.len()
                                                > 1
                                                && view
                                                    .workspace
                                                    .selected_commits
                                                    .iter()
                                                    .any(|o| o == &context_oid);
                                            if in_multi {
                                                view.open_menu(
                                                    MenuKind::Commits(
                                                        view.workspace.selected_commits.clone(),
                                                    ),
                                                    event.position,
                                                    window,
                                                    cx,
                                                );
                                            } else {
                                                view.dispatch(
                                                    Action::SelectCommit(context_oid.clone()),
                                                    cx,
                                                );
                                                view.open_menu(
                                                    MenuKind::Commit(context_oid.clone()),
                                                    event.position,
                                                    window,
                                                    cx,
                                                );
                                            }
                                            cx.stop_propagation();
                                        },
                                    ),
                                ),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(&self.log_scroll)
            .flex_1()
            .min_h_0()
            .into_any_element()
        };
        div()
            .key_context("CommitLog")
            .on_scroll_wheel(cx.listener(|v, _, _, _| v.tooltip_scope.invalidate()))
            .track_focus(&self.log_focus)
            .on_action(cx.listener(|view, _: &LogSelectPrev, _, cx| {
                view.move_commit_selection(-1, false, cx);
            }))
            .on_action(cx.listener(|view, _: &LogSelectNext, _, cx| {
                view.move_commit_selection(1, false, cx);
            }))
            .on_action(cx.listener(|view, _: &LogExtendPrev, _, cx| {
                view.move_commit_selection(-1, true, cx);
            }))
            .on_action(cx.listener(|view, _: &LogExtendNext, _, cx| {
                view.move_commit_selection(1, true, cx);
            }))
            .on_action(cx.listener(|view, _: &LogSelectAll, _, cx| {
                view.select_all_visible_commits(cx);
            }))
            .on_action(cx.listener(|view, _: &super::LogCopyHashes, _, cx| {
                view.copy_log_selection(false, cx);
            }))
            .on_action(cx.listener(|view, _: &super::LogCopyShortHashes, _, cx| {
                view.copy_log_selection(true, cx);
            }))
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .children(self.ongoing_operation_banner(cx))
            .children(header_row)
            .child(content)
    }

    fn resolve_selected_commits(&self) -> Vec<&Commit> {
        let frame = &self.history_details.frame;
        if self.history_details.holding
            && let Some(commit) = frame.primary()
        {
            return vec![commit];
        }
        self.workspace
            .selected_commits
            .iter()
            .filter_map(|oid| self.workspace.commit_position(oid))
            .filter_map(|i| self.workspace.commits.get(i))
            .collect()
    }

    fn build_changes_header(
        &self,
        width: Pixels,
        multi_commit: bool,
        file_count: usize,
        patch_open: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        if !multi_commit {
            return self.file_scope_header(width, file_count, cx);
        }
        let file_count_label = (!self.history_details.selection.changes_loading
            || self.history_details.holding)
            .then(|| super::daily::commit_file_count_suffix(file_count));
        div()
            .h(rems(1.9375))
            .px(px(12.))
            .gap(px(6.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                div()
                    .text_size(rems(0.74))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().muted))
                    .child(tr!(LOG_COMBINED_CHANGES)),
            )
            .children(file_count_label.map(|lbl| {
                div()
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().subtle))
                    .child(lbl)
            }))
            .child(div().flex_1())
            .when(
                !patch_open
                    && file_count > 0
                    && width >= px(if is_zh() { 260. } else { 310. } * self.ui_scale as f32 / 100.),
                |h| {
                    h.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.5))
                            .text_color(rgb(theme().subtle))
                            .child(tr!(LOG_CLICK_PREVIEW_DBL_CLICK)),
                    )
                },
            )
    }

    fn details(
        &self,
        width: Pixels,
        height: Pixels,
        place: DiffPlace,
        inline_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Div {
        let panel = div()
            .w(width)
            .h_full()
            .min_w_0()
            .min_h_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(theme().border));
        if let Some(path) = inline_path {
            return panel.child(self.right_diff_preview(path, width - px(1.), height, place, cx));
        }
        let selected_commits = self.resolve_selected_commits();
        if selected_commits.is_empty() && self.workspace.history_loading {
            return panel.child(pending_rows(7));
        }
        if selected_commits.is_empty() {
            return panel
                .child(pane_heading(tr!(LOG_COMMIT_DETAILS), None))
                .child(empty(tr!(LOG_SELECT_COMMIT_VIEW_DETAILS_CHANGED_FILES)));
        }

        let file_count = self.history_details.frame.files.len();
        let changes_header =
            self.build_changes_header(width, selected_commits.len() > 1, file_count, false, cx);

        if selected_commits.len() == 1 {
            let geometry = Rc::new(Cell::new(None));
            let measured = geometry.clone();
            let split = self
                .commit_details_right_drag
                .as_ref()
                .and_then(|drag| drag.split)
                .or(self.commit_details_right_split);
            return panel
                .on_children_prepainted(move |bounds, _, _| {
                    if let [summary, _, changes] = bounds.as_slice() {
                        measured.set(Some(CommitDetailsSplitGeometry {
                            summary_height: summary.size.height,
                            panel_height: changes.bottom_right().y - summary.origin.y,
                        }));
                    }
                })
                .child(self.commit_summary(
                    selected_commits[0],
                    SummaryMode::Right { split },
                    width - px(1.),
                    cx,
                ))
                .child(self.commit_details_splitter(geometry, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h(rems(CHANGED_FILES_MIN_REMS))
                        // Leave room below the directory chain to select a file
                        // in short windows, unless the user set a split explicitly.
                        .when(split.is_none(), |pane| pane.min_h(relative(0.48)))
                        .child(changes_header)
                        .child(self.changed_files(cx)),
                );
        }

        panel
            .child(self.multi_commit_header(&selected_commits, cx))
            .child(changes_header)
            .child(self.changed_files(cx))
            .child(self.multi_commit_list(&selected_commits, cx))
    }

    fn commit_details_splitter(
        &self,
        geometry: Rc<Cell<Option<CommitDetailsSplitGeometry>>>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        horizontal_splitter("commit-details-right-splitter")
            .role(Role::Splitter)
            .aria_label(tr!(LOG_RESIZE_COMMIT_DETAILS))
            .tooltip(tooltip(tr!(LOG_DRAG_RESIZE_DOUBLE_CLICK_RESET).to_owned()))
            .when(self.commit_details_right_drag.is_some(), |grip| {
                grip.bg(rgb(theme().accent_bg))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        view.commit_details_right_drag = None;
                        if view.commit_details_right_split.take().is_some() {
                            view.save_preferences();
                        }
                    } else if let Some(geometry) = geometry.get()
                        && geometry.panel_height > px(0.)
                    {
                        view.commit_details_right_drag = Some(CommitDetailsSplitDrag {
                            origin_y: event.position.y,
                            geometry,
                            split: None,
                        });
                    }
                    cx.notify();
                    cx.stop_propagation();
                }),
            )
    }

    pub(super) fn move_commit_details_split(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_commit_details_split(cx);
        } else if let Some(drag) = &mut self.commit_details_right_drag {
            let next = drag.split_at(event.position.y, window.rem_size());
            if drag.split != next {
                drag.split = next;
                cx.notify();
            }
        }
    }

    pub(super) fn finish_commit_details_split(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.commit_details_right_drag.take() {
            if let Some(split) = drag.split
                && self.commit_details_right_split != Some(split)
            {
                self.commit_details_right_split = Some(split);
                self.save_preferences();
            }
            cx.notify();
        }
    }

    /// 底部停靠模式下的提交详情：宽屏左侧展示完整虚拟化变更文件树、右侧平铺元信息/多选列表或全幅内联 Diff，窄屏自动退回单栏。
    fn details_bottom(
        &self,
        width: Pixels,
        height: Pixels,
        inline_path: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected_commits = self.resolve_selected_commits();
        if selected_commits.is_empty() && self.workspace.history_loading {
            return div()
                .w(width)
                .h(height)
                .flex_shrink_0()
                .child(pending_rows(5));
        }
        if selected_commits.is_empty() {
            return div()
                .w(width)
                .h(height)
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(rgb(theme().panel))
                .child(empty(tr!(LOG_SELECT_COMMIT_VIEW_DETAILS_CHANGED_FILES)));
        }

        let scale = self.ui_scale as f32 / 100.;
        if width < px(560. * scale) {
            if let Some(path) = inline_path {
                return div()
                    .w(width)
                    .h(height)
                    .min_h_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .bg(rgb(theme().panel))
                    .child(self.main_commit_patch(path, width, DiffPlace::Bottom, cx));
            }
            let file_count = self.history_details.frame.files.len();
            let changes_header =
                self.build_changes_header(width, selected_commits.len() > 1, file_count, false, cx);
            return div()
                .w(width)
                .h(height)
                .min_h_0()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(rgb(theme().panel))
                .child(if selected_commits.len() == 1 {
                    self.commit_summary(selected_commits[0], SummaryMode::Compact, width, cx)
                        .into_any_element()
                } else {
                    self.multi_commit_header(&selected_commits, cx)
                        .into_any_element()
                })
                .child(changes_header)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_h_0()
                        .flex_1()
                        .child(self.changed_files(cx)),
                );
        }

        let left_w = (width * 0.34).clamp(px(250.), px(420.));
        let patch_open = inline_path.is_some();
        let file_count = self.history_details.frame.files.len();
        let changes_header = self.build_changes_header(
            left_w,
            selected_commits.len() > 1,
            file_count,
            patch_open,
            cx,
        );

        let context_strip = patch_open.then(|| {
            let summary_title = if selected_commits.len() == 1 {
                let commit = selected_commits[0];
                format!("{} · {}", short_oid(&commit.oid), subject(commit))
            } else {
                tr_format!(LogCommitsSelected, count = selected_commits.len())
            };
            div()
                .h(px(32.))
                .px(px(10.))
                .gap(px(6.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .bg(rgb(theme().sidebar_bg))
                .border_b_1()
                .border_color(rgb(theme().border))
                .child(elide(summary_title).flex_1().min_w_0().text_size(px(11.5)))
                .child(
                    text_button(
                        "bottom-details-back-summary",
                        if selected_commits.len() == 1 {
                            tr!(LOG_SUMMARY)
                        } else {
                            tr!(LOG_COMMITS)
                        },
                        false,
                    )
                    .h(px(22.))
                    .px(px(7.))
                    .text_size(px(11.))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.commit_diff_expanded = false;
                        view.dispatch(Action::CloseDiff, cx);
                    })),
                )
        });

        let left_pane = div()
            .w(left_w)
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(rgb(theme().panel))
            .children(context_strip)
            .child(changes_header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.changed_files(cx)),
            );

        let right_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(rgb(theme().border))
            .child(if let Some(path) = inline_path {
                self.main_commit_patch(path, width - left_w - px(1.), DiffPlace::Bottom, cx)
                    .into_any_element()
            } else if selected_commits.len() == 1 {
                self.commit_summary(
                    selected_commits[0],
                    SummaryMode::Fill,
                    width - left_w - px(1.),
                    cx,
                )
                .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(self.multi_commit_header(&selected_commits, cx))
                    .child(self.multi_commit_scroll_list(
                        "bottom-multi-commit-scroll",
                        &selected_commits,
                        cx,
                    ))
                    .into_any_element()
            });

        div()
            .w(width)
            .h(height)
            .min_h_0()
            .flex_shrink_0()
            .flex()
            .bg(rgb(theme().panel))
            .child(left_pane)
            .child(right_pane)
    }

    fn multi_commit_header(&self, commits: &[&Commit], cx: &mut Context<Self>) -> Div {
        let count = commits.len();
        let oids: Vec<String> = commits.iter().map(|c| c.oid.clone()).collect();
        let pick_oids = oids.clone();
        let menu_oids = oids.clone();
        let pick_state = self.cherry_pick_button_state();
        let can_pick = pick_state.enabled();
        let contiguous = self.workspace.changes_contiguous;
        let mode_badge = if contiguous {
            tr!(LOG_NET_DIFF)
        } else {
            tr!(LOG_COMBINED)
        };

        div()
            .flex_shrink_0()
            .px(px(12.))
            .py(px(8.))
            .gap(px(6.))
            .flex()
            .flex_wrap()
            .items_center()
            .bg(rgb(theme().sidebar_bg))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(
                pill(
                    tr_format!(LogCommitsSelected, count),
                    theme().brand_bg,
                    theme().brand_border,
                    theme().brand_text,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(pill(
                mode_badge,
                theme().card,
                theme().border_strong,
                theme().muted,
            ))
            .child(div().flex_1())
            .when(count == 2, |bar| {
                let from_oid = commits[1].oid.clone();
                let to_oid = commits[0].oid.clone();
                bar.child(
                    icon_text_button(
                        "multi-detail-compare-two",
                        Icon::Compare,
                        tr!(LOG_COMPARE),
                        false,
                        true,
                    )
                    .h(px(23.))
                    .text_size(px(11.))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_compare_revisions_dialog(
                            from_oid.clone(),
                            to_oid.clone(),
                            window,
                            cx,
                        );
                    })),
                )
            })
            .child(
                icon_text_button(
                    "multi-detail-cherry-pick",
                    Icon::CherryPick,
                    "Cherry-pick",
                    false,
                    pick_state,
                )
                .h(px(23.))
                .text_size(px(11.))
                .when(can_pick, |btn| {
                    btn.on_click(cx.listener(move |view, _, window, cx| {
                        view.open_batch_cherry_pick_dialog(pick_oids.clone(), window, cx);
                    }))
                }),
            )
            .child(
                icon_button(
                    "multi-detail-more-ops",
                    Icon::More,
                    tr!(LOG_MORE_BATCH_COMMIT_ACTIONS_ACTION),
                )
                .size(px(23.))
                .border_1()
                .border_color(rgb(theme().border_strong))
                .bg(rgb(theme().card))
                .on_click(cx.listener(
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        view.open_menu(
                            MenuKind::Commits(menu_oids.clone()),
                            event.position(),
                            window,
                            cx,
                        );
                    },
                )),
            )
    }

    fn multi_commit_list(&self, commits: &[&Commit], cx: &mut Context<Self>) -> Div {
        let count = commits.len();
        let expanded = self.multi_commit_details_expanded;
        let header = div()
            .id("toggle-multi-commit-details")
            .role(Role::Button)
            .aria_expanded(expanded)
            .aria_label(if expanded {
                tr!(LOG_COLLAPSE_SELECTED_COMMITS)
            } else {
                tr!(LOG_EXPAND_SELECTED_COMMITS)
            })
            .tab_index(0)
            .h(rems(1.95))
            .px(px(10.))
            .gap(px(5.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .when(expanded, |h| {
                h.border_b_1().border_color(rgb(theme().border))
            })
            .hover(|s| s.bg(rgb(theme().hover)))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ))
            .child(
                div()
                    .text_size(rems(0.74))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().muted))
                    .child(tr!(LOG_SELECTED_COMMITS)),
            )
            .child(
                div()
                    .text_size(rems(0.7))
                    .text_color(rgb(theme().subtle))
                    .child(tr_format!(LogCount, count)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(theme().subtle))
                    .child(if expanded {
                        tr!(LOG_HIDE)
                    } else {
                        tr!(LOG_SHOW)
                    }),
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.multi_commit_details_expanded = !view.multi_commit_details_expanded;
                cx.notify();
            }));

        if !expanded {
            return div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(rgb(theme().border))
                .bg(rgb(theme().sidebar_bg))
                .child(header);
        }

        let resize_handle = div()
            .id("multi-commit-details-resize")
            .h(px(4.))
            .flex_shrink_0()
            .cursor(CursorStyle::ResizeUpDown)
            .border_t_1()
            .border_color(rgb(theme().border))
            .hover(|s| s.bg(rgb(theme().brand_border)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui::MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        view.multi_commit_details_height = px(220.);
                        view.multi_commit_details_drag = None;
                        cx.notify();
                    } else {
                        view.multi_commit_details_drag =
                            Some((event.position.y, view.multi_commit_details_height));
                    }
                    cx.stop_propagation();
                }),
            );

        div()
            .flex_shrink_0()
            .h(self.multi_commit_details_height)
            .flex()
            .flex_col()
            .bg(rgb(theme().sidebar_bg))
            .child(resize_handle)
            .child(header)
            .child(self.multi_commit_scroll_list("multi-commit-details-scroll", commits, cx))
    }

    fn multi_commit_scroll_list(
        &self,
        list_id: &'static str,
        commits: &[&Commit],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = commits.len();
        let now = chrono::Local::now();
        let time_format = self.commit_time_format;
        let owned_commits: Rc<Vec<Commit>> =
            Rc::new(commits.iter().map(|c| (*c).clone()).collect());
        let weak_view = cx.weak_entity();
        uniform_list(list_id, count, move |range, window, cx| {
            let Some(entity) = weak_view.upgrade() else {
                return Vec::new();
            };
            range
                .filter_map(|idx| {
                    let commit = owned_commits.get(idx)?;
                    let oid = commit.oid.clone();
                    let copy_oid = commit.oid.clone();
                    let focus_oid = commit.oid.clone();
                    let short = short_oid(&oid).to_owned();
                    let date_display = format_commit_time(commit, &now, time_format);
                    Some(
                        div()
                            .id(("multi-commit-card", idx))
                            .w_full()
                            .min_w_0()
                            .h(px(54.))
                            .px(px(12.))
                            .py(px(6.))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .gap(px(4.))
                            .when(idx > 0, |c| {
                                c.border_t_1().border_color(rgb(theme().border))
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .children(commit.refs.iter().take(2).map(|reference| {
                                        ref_pill_compact(reference).max_w(relative(0.28))
                                    }))
                                    .child(
                                        elide(subject(commit).to_owned())
                                            .flex_1()
                                            .text_size(rems(0.8))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme().text)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .text_size(rems(0.71))
                                    .child(
                                        entity
                                            .read(cx)
                                            .portraits
                                            .picture(commit, 15., &entity, window),
                                    )
                                    .child(
                                        elide(commit.author.clone())
                                            .flex_1()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(theme().text)),
                                    )
                                    .child(
                                        elide(date_display)
                                            .id(("multi-commit-time", idx))
                                            .tooltip(tooltip(format_commit_exact_datetime(commit)))
                                            .text_color(rgb(theme().subtle)),
                                    )
                                    .child(
                                        div()
                                            .id(("multi-copy-oid", idx))
                                            .flex_shrink_0()
                                            .role(Role::Button)
                                            .aria_label(tr!(LOG_COPY_COMMIT_HASH))
                                            .tab_index(0)
                                            .tooltip(tooltip(format!(
                                                "{}\n{copy_oid}",
                                                tr!(LOG_CLICK_COPY_FULL_COMMIT_HASH)
                                            )))
                                            .px(px(5.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(rgb(theme().accent_bg))
                                            .font_family(mono_font())
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme().link))
                                            .hover(|s| s.bg(rgb(theme().hover)))
                                            .child(short)
                                            .on_click(window.listener_for(
                                                &entity,
                                                move |view, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(copy_oid.clone()),
                                                    );
                                                    view.notice = Some(
                                                        tr!(LOG_COPIED_COMMIT_HASH).to_owned(),
                                                    );
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(("multi-focus-single", idx))
                                            .flex_shrink_0()
                                            .role(Role::Button)
                                            .aria_label(tr!(LOG_INSPECT_COMMIT_ONLY))
                                            .tab_index(0)
                                            .tooltip(tooltip(tr!(LOG_FOCUS_ONLY_COMMIT).to_owned()))
                                            .px(px(4.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .text_size(px(10.5))
                                            .text_color(rgb(theme().subtle))
                                            .hover(|s| {
                                                s.bg(rgb(theme().hover))
                                                    .text_color(rgb(theme().text))
                                            })
                                            .child(tr!(LOG_ONLY))
                                            .on_click(window.listener_for(
                                                &entity,
                                                move |view, _, _, cx| {
                                                    view.dispatch(
                                                        Action::SelectCommit(focus_oid.clone()),
                                                        cx,
                                                    );
                                                },
                                            )),
                                    ),
                            ),
                    )
                })
                .collect()
        })
        .track_scroll(&self.history_details.multi_commit_scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    }

    fn changed_files(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.show_snapshot() {
            return self.snapshot_tree(cx);
        }
        self.changed_files_with_scroll(&self.change_scroll, cx)
    }

    fn changed_files_with_scroll(
        &self,
        scroll: &gpui::UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let frame = &self.history_details.frame;
        if frame.files.is_empty() && frame.parents.is_empty() {
            let is_multi = self.workspace.selected_commits.len() > 1;
            if self.history_details.selection.changes_loading
                && !self.history_details.holding
                && !self.history_details.delay.elapsed
            {
                return pending_rows(5).into_any_element();
            }
            return empty(
                if self.history_details.selection.changes_loading && !self.history_details.holding {
                    tr!(COMMON_LOADING_CHANGED_FILES_ACTION)
                } else if self.workspace.message.is_some() {
                    tr!(LOG_FAILED_LOAD_CHANGED_FILES)
                } else if is_multi {
                    tr!(LOG_NO_NET_FILE_CHANGES_ACROSS_SELECTED_COMMITS)
                } else {
                    tr!(LOG_NO_FILE_CHANGES_COMMIT)
                },
            )
            .into_any_element();
        }
        let count = self.history_details.changes.rows.len();
        div()
            .id("changes")
            .role(Role::Tree)
            .aria_label(tr!(LOG_CHANGED_FILES_SELECTED_COMMIT))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(
                    "change-rows",
                    count,
                    cx.processor(|view, range: Range<usize>, _, cx| view.change_items(range, cx)),
                )
                .track_scroll(scroll)
                .flex_1()
                .min_h_0()
                .px(px(4.))
                .py(px(4.)),
            )
            .into_any_element()
    }

    fn change_items(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        range
            .filter_map(|visible_index| {
                match self.history_details.changes.rows.get(visible_index)? {
                    ChangeRow::Directory {
                        path,
                        depth,
                        expanded,
                    } => Some(self.change_directory(path, *depth, *expanded, cx)),
                    ChangeRow::File {
                        source_index,
                        depth,
                    } => {
                        let file = self.history_details.frame.files.get(*source_index)?;
                        Some(self.change_file(file, *source_index, visible_index, *depth, None, cx))
                    }
                    ChangeRow::ParentHeader {
                        group_index,
                        parent_index,
                        parent_oid,
                        file_count,
                        expanded,
                    } => Some(self.change_parent_header(
                        *group_index,
                        *parent_index,
                        parent_oid,
                        *file_count,
                        *expanded,
                        cx,
                    )),
                    ChangeRow::ParentFile {
                        group_index,
                        file_index,
                        depth,
                    } => {
                        let group = self.history_details.frame.parents.get(*group_index)?;
                        let file = group.files.get(*file_index)?;
                        Some(self.change_file(
                            file,
                            1_000_000 + group_index * 10_000 + file_index,
                            visible_index,
                            *depth,
                            Some(group.parent_oid.clone()),
                            cx,
                        ))
                    }
                }
            })
            .collect()
    }

    fn active_selected_commit_oids(&self) -> Vec<String> {
        if !self.workspace.selected_commits.is_empty() {
            self.workspace.selected_commits.clone()
        } else {
            self.workspace.selected_commit.iter().cloned().collect()
        }
    }

    fn change_parent_header(
        &self,
        group_index: usize,
        parent_index: usize,
        parent_oid: &str,
        file_count: usize,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let short = short_oid(parent_oid);
        let label = tr_format!(LogChangesParent, parent_index, short, file_count);
        let key = parent_oid.to_owned();
        file_row(0)
            .id(("change-parent-group", group_index))
            .role(Role::TreeItem)
            .aria_label(label.clone())
            .aria_expanded(expanded)
            .tab_index(0)
            .tab_stop(!self.history_details.holding)
            .mt(px(4.))
            .bg(rgb(theme().card))
            .hover(|style| style.bg(rgb(theme().hover)))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ))
            .child(icon(Icon::Branch, theme().brand_text))
            .child(
                elide(label)
                    .flex_1()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().muted)),
            )
            .when(!self.history_details.holding, |row| {
                row.on_click(cx.listener(move |view, _, _, cx| {
                    view.history_details.changes.toggle_parent(&key);
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    fn change_directory(
        &self,
        path: &Path,
        depth: usize,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path: Arc<Path> = Arc::from(path);
        let ctx_path = path.to_path_buf();
        let name = file_name(&path);
        file_row(depth)
            .id(path.clone())
            .role(Role::TreeItem)
            .aria_label(name.clone())
            .aria_level(depth + 1)
            .aria_expanded(expanded)
            .tab_index(0)
            .tab_stop(!self.history_details.holding)
            .hover(|style| style.bg(rgb(theme().hover)))
            .focus_visible(|s| s.bg(rgb(theme().hover)))
            .child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ))
            .child(folder_type_icon(&name, expanded))
            .child(elide(name))
            .when(!self.history_details.holding, |row| {
                row.on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                    if event.click_count() == 1 {
                        view.history_details.changes.toggle(&path);
                        cx.notify();
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let files: Vec<ChangedFile> = view
                            .workspace
                            .changes
                            .iter()
                            .filter(|f| f.path.starts_with(&ctx_path))
                            .cloned()
                            .collect();
                        let target = CommitChangeDirTarget {
                            exists: Default::default(),
                            oids: view.active_selected_commit_oids(),
                            dir_path: ctx_path.clone(),
                            files,
                            parent_oid: None,
                            total_commit_files: view.workspace.changes.len(),
                        };
                        view.open_menu(
                            MenuKind::CommitChangedDir(target),
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
            })
            .into_any_element()
    }

    fn change_file(
        &self,
        file: &ChangedFile,
        source_index: usize,
        visible_index: usize,
        depth: usize,
        parent_oid: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = file.path.clone();
        let selected = self.workspace.selected_file.as_ref() == Some(&path)
            && self.workspace.selected_file_parent == parent_oid;
        let name = file_change::row_name(file);
        let transfer = file_change::Transfer::from_file(file);
        let location = file.previous_path.as_ref().map_or_else(
            || path.display().to_string(),
            |old| format!("{} → {}", old.display(), path.display()),
        );
        let location = if let Some(t) = transfer {
            format!("{}  ·  {}  ·  {}", location, t.similarity(), file.status)
        } else {
            location
        };
        let location = SharedString::from(location);
        let hover_loc = location.clone();
        let click_path = path.clone();
        let click_parent = parent_oid.clone();
        let ctx_file = file.clone();
        let ctx_parent = parent_oid;
        file_row(depth)
            .id(("change-file", source_index))
            .role(Role::TreeItem)
            .aria_label(name.clone())
            .aria_level(depth + 1)
            .aria_description(location)
            .aria_selected(selected)
            .tab_index(0)
            .tab_stop(!self.history_details.holding)
            .when(transfer.is_some(), |row| {
                row.tooltip(shared_tooltip(hover_loc.clone()))
            })
            .relative()
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                view.set_hovered_hint(hovered.then(|| hover_loc.to_string()), cx);
            }))
            .when(selected, |row| {
                row.bg(rgb(theme().active)).child(selection_bar())
            })
            .hover(move |s| {
                s.bg(rgb(if selected {
                    theme().active
                } else {
                    theme().hover
                }))
            })
            .focus_visible(|s| s.bg(rgb(theme().active)))
            .child(optional_icon(None, theme().subtle))
            .child(file_type_icon(&path))
            .child(
                elide(name)
                    .text_ellipsis_middle()
                    .flex_1()
                    .text_color(rgb(theme().text)),
            )
            .child(change_badge(file))
            .when(!self.history_details.holding, |row| {
                row.on_click(
                    cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                        view.snapshot.cancel_reveal();
                        let file_changed = view.workspace.selected_file.as_ref()
                            != Some(&click_path)
                            || view.workspace.selected_file_parent != click_parent;
                        if file_changed {
                            if let Some(parent) = click_parent.clone() {
                                view.dispatch(
                                    Action::SelectParentFile {
                                        parent_oid: parent,
                                        path: click_path.clone(),
                                    },
                                    cx,
                                );
                            } else {
                                view.dispatch(Action::SelectFile(click_path.clone()), cx);
                            }
                            if view.workspace.selected_file.as_ref() != Some(&click_path)
                                || view.workspace.selected_file_parent != click_parent
                            {
                                return;
                            }
                            view.change_scroll
                                .scroll_to_item(visible_index, ScrollStrategy::Nearest);
                        }
                        // Re-selecting the same row from a snapshot must reveal
                        // the existing diff without issuing another patch read.
                        if view.custom_tabs.active_id.take().is_some()
                            || view.history_details.diff_parked
                        {
                            view.history_details.diff_parked = false;
                            view.main_tabs.reveal();
                            cx.notify();
                        }
                        if event.click_count() >= 2 && !file_changed {
                            view.expand_commit_diff(window, cx);
                        } else {
                            view.focus.focus(window, cx);
                            view.history_details.file_click = event.mouse_position();
                        }
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let Some(worktree) = view.active_worktree().cloned() else {
                            return;
                        };
                        view.snapshot.cancel_reveal();
                        let target = CommitChangeFileTarget {
                            worktree,
                            local: Default::default(),
                            oids: view.active_selected_commit_oids(),
                            file: ctx_file.clone(),
                            parent_oid: ctx_parent.clone(),
                            total_commit_files: view.workspace.changes.len(),
                        };
                        view.open_menu(
                            MenuKind::CommitChangedFile(target),
                            event.position,
                            window,
                            cx,
                        );
                    }),
                )
            })
            .into_any_element()
    }

    fn commit_summary(
        &self,
        commit: &Commit,
        mode: SummaryMode,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let compact = mode == SummaryMode::Compact;
        let fill = mode == SummaryMode::Fill;
        let oid = commit.oid.clone();
        let pick_oid = commit.oid.clone();
        let branch_oid = commit.oid.clone();
        let branch_subject = commit.subject.clone();
        let menu_oid = commit.oid.clone();
        let short_oid = short_oid(&oid).to_owned();
        let parents = commit
            .parents
            .iter()
            .map(|oid| short(oid))
            .collect::<Vec<_>>()
            .join("  ");
        let pick_state = self.cherry_pick_button_state();
        let can_pick = pick_state.enabled();
        let writable = self.daily_can_write();
        // Reserve room for More when the right dock is dragged to its minimum.
        let detail_action =
            |id: &'static str, icon, label: &'static str, state: ButtonAvailability| {
                if width < px(300.) {
                    command_button(id, label, false, state).px(px(3.))
                } else {
                    icon_text_button(id, icon, label, false, state).px(px(7.))
                }
                .h(px(25.))
                .text_size(px(11.5))
            };
        let meta = |name: &'static str, value: AnyElement| {
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(7.))
                .text_size(rems(0.76))
                .child(
                    div()
                        .w(rems(3.5))
                        .flex_shrink_0()
                        .text_color(rgb(theme().muted))
                        .child(name),
                )
                .child(value)
        };
        let pane = div()
            .id("commit-details")
            .overflow_y_scroll()
            .when(!fill, |d| d.border_b_1().border_color(rgb(theme().border)));
        let pane = match mode {
            // In a short window this pane shares the bottom dock with the
            // changed-file tree. Let the summary scroll before it consumes
            // the only remaining file row.
            SummaryMode::Compact => pane.flex_shrink_0().max_h(relative(0.38)),
            SummaryMode::Right { split } => pane
                .min_h(rems(COMMIT_SUMMARY_MIN_REMS))
                .when_some(split, |pane, split| {
                    pane.h(relative(
                        f32::from(split) / f32::from(COMMIT_DETAILS_SPLIT_SCALE),
                    ))
                })
                .when(split.is_none(), |pane| {
                    // Keep the file tree anchored when a commit wraps to more lines
                    // or the asynchronous containing-branch badges arrive.
                    pane.h(rems(17.)).max_h(relative(0.50))
                }),
            SummaryMode::Preview => pane.flex_shrink_0().max_h(relative(0.38)),
            SummaryMode::Fill => pane.flex_1().min_h_0(),
        };
        pane.bg(rgb(theme().sidebar_bg))
            .px(COMMIT_SUMMARY_INSET)
            .py(px(if compact { 9. } else { 12. }))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .text_size(rems(0.97))
                    .line_height(rems(1.32))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme().text))
                    .child(subject(commit).to_owned()),
            )
            .when_some(
                self.history_details
                    .frame
                    .bodies
                    .get(&commit.oid)
                    .filter(|body| !compact && !body.is_empty()),
                |pane, body| {
                    let expanded = self.history_details.body_expanded;
                    let long = body.len() > 32 || body.contains('\n');
                    let preview = if long && !expanded {
                        body.chars()
                            .take(160)
                            .map(|c| if c.is_whitespace() { ' ' } else { c })
                            .collect()
                    } else {
                        body.clone()
                    };
                    pane.child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(4.))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(rems(0.75))
                                    .line_height(rems(1.16))
                                    .text_color(rgb(theme().muted))
                                    .when(long && !expanded, |d| {
                                        d.line_clamp(2).max_h(rems(2.32)).text_ellipsis()
                                    })
                                    .child(preview),
                            )
                            .when(long, |row| {
                                row.child(
                                    icon_button(
                                        "commit-body-toggle",
                                        if expanded {
                                            Icon::ChevronDown
                                        } else {
                                            Icon::ChevronRight
                                        },
                                        if expanded {
                                            tr!(LOG_COLLAPSE_MESSAGE)
                                        } else {
                                            tr!(LOG_EXPAND_MESSAGE)
                                        },
                                    )
                                    .aria_expanded(expanded)
                                    .size(px(19.))
                                    .when(
                                        !self.history_details.holding,
                                        |b| {
                                            b.on_click(cx.listener(|view, _, _, cx| {
                                                view.history_details.body_expanded =
                                                    !view.history_details.body_expanded;
                                                cx.notify();
                                            }))
                                        },
                                    ),
                                )
                            }),
                    )
                },
            )
            .child(meta(
                tr!(COMMON_AUTHOR),
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap(px(6.))
                    .child(self.portrait_button(commit, cx))
                    .child(elide(commit.author.clone()))
                    .into_any_element(),
            ))
            .when(!compact, |d| {
                let date_display = format_commit_detail_time(
                    commit,
                    &chrono::Local::now(),
                    self.commit_time_format,
                );
                d.child(meta(
                    tr!(LOG_DATE),
                    elide(date_display.clone())
                        .id("commit-detail-time")
                        .text_size(rems(0.71))
                        .tooltip(tooltip(date_display))
                        .into_any_element(),
                ))
            })
            .child(meta(
                tr!(LOG_COMMIT),
                div()
                    .id("copy-commit-id")
                    .role(Role::Button)
                    .aria_label(tr!(LOG_COPY_FULL_COMMIT_HASH))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(4.))
                    .text_color(rgb(theme().link))
                    .tooltip(tooltip(oid.clone()))
                    .hover(|s| s.bg(rgb(theme().accent_bg)))
                    .child(div().font_family(mono_font()).child(short_oid))
                    .child(icon_sized(Icon::Copy, theme().subtle, 12.))
                    .when(!self.history_details.holding, |b| {
                        b.on_click(cx.listener(move |v, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(oid.clone()));
                            v.notice = Some(tr!(LOG_COPIED_COMMIT_HASH).to_owned());
                            cx.notify();
                        }))
                    })
                    .into_any_element(),
            ))
            .when(!compact && !parents.is_empty(), |d| {
                d.child(meta(
                    tr!(LOG_PARENTS),
                    elide(parents).font_family(mono_font()).into_any_element(),
                ))
            })
            .when(!compact, |pane| {
                pane.child(
                    div()
                        .pt(px(2.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            detail_action(
                                "detail-cherry-pick",
                                Icon::CherryPick,
                                "Cherry-pick…",
                                pick_state,
                            )
                            .when(
                                can_pick && !self.history_details.holding,
                                |btn| {
                                    btn.on_click(cx.listener(move |view, _, window, cx| {
                                        view.open_cherry_pick_dialog(pick_oid.clone(), window, cx);
                                    }))
                                },
                            ),
                        )
                        .child(
                            detail_action(
                                "detail-new-branch",
                                Icon::Branch,
                                tr!(COMMON_NEW_BRANCH_ACTION),
                                writable.into(),
                            )
                            .when(
                                writable && !self.history_details.holding,
                                |btn| {
                                    btn.on_click(cx.listener(move |view, _, window, cx| {
                                        view.open_create_branch_at_dialog(
                                            branch_oid.clone(),
                                            branch_subject.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                },
                            ),
                        )
                        .child(
                            icon_button(
                                "detail-more-commit-ops",
                                Icon::More,
                                tr!(LOG_MORE_COMMIT_ACTIONS_ACTION),
                            )
                            .size(px(25.))
                            .border_1()
                            .border_color(rgb(theme().border_strong))
                            .bg(rgb(theme().card))
                            .when(!self.history_details.holding, |b| {
                                b.on_click(cx.listener(
                                    move |view, event: &gpui::ClickEvent, window, cx| {
                                        view.open_menu(
                                            MenuKind::Commit(menu_oid.clone()),
                                            event.position(),
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                            }),
                        ),
                )
            })
            .when(!compact, |pane| {
                pane.children(self.containing_refs_row(width - COMMIT_SUMMARY_INSET * 2., cx))
            })
    }

    fn activate_history_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate_other_main_panes(cx);
        self.custom_tabs.active_id = None;
        self.compact_history_details = false;
        // Switching tabs is reversible. Only closing a tab discards its patch.
        self.history_details.diff_parked =
            self.commit_diff_in_history && self.workspace.selected_file.is_some();
        self.log_focus.focus(window, cx);
        cx.notify();
    }

    fn expand_commit_diff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history_details.diff_parked = false;
        self.history_details.file_click = None;
        self.set_hovered_hint(None, cx);
        self.custom_tabs.active_id = None;
        self.main_tabs.reveal();
        self.commit_diff_expanded = true;
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn close_diff(&mut self, cx: &mut Context<Self>) {
        self.commit_diff_expanded = false;
        self.dispatch(Action::CloseDiff, cx);
    }

    fn containing_refs_row(&self, width: Pixels, cx: &mut Context<Self>) -> Option<Div> {
        let refs = &self.history_details.frame.refs;
        let extra = self
            .history_details
            .frame
            .primary()
            .and_then(|c| self.tag_locations.extra.as_ref()?.direct.get(&c.oid));
        let extra_count = extra.map_or(0, |v| v.len());
        let loading = self.history_details.frame.refs_loading;
        if loading && refs.is_empty() && extra_count == 0 && !self.history_details.delay.elapsed {
            return Some(div().h(rems(COMMIT_REF_ROW_REMS)));
        }
        if loading && refs.is_empty() && extra_count == 0 {
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(rems(0.71))
                    .text_color(rgb(theme().subtle))
                    .child(icon(Icon::Branch, theme().subtle))
                    .child(tr!(LOG_CHECKING_CONTAINING_BRANCHES_ACTION)),
            );
        }
        if refs.is_empty() && extra_count == 0 {
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(rems(0.71))
                    .text_color(rgb(theme().subtle))
                    .child(icon(Icon::Branch, theme().subtle))
                    .child(tr!(LOG_NOT_ANY_BRANCH_OR_TAG)),
            );
        }

        // history::containing_refs sorts by kind, with tags after all branches.
        let branch_count = refs.partition_point(|r| r.kind != CommitRefKind::Tag);
        let tag_count = refs.len() - branch_count + extra_count;
        let summary_label =
            containing_refs_summary(branch_count, tag_count, githalo::i18n::current_locale());

        let expanded = self.commit_refs_expanded;
        if expanded && tag_count > 0 && !self.history_details.holding {
            self.observe_visible_tags(cx);
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .id("containing-refs-toggle")
                        .role(Role::Button)
                        .aria_label(summary_label.clone())
                        .aria_expanded(expanded)
                        .tab_index(0)
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .rounded(px(4.))
                        .text_size(rems(0.73))
                        .text_color(rgb(theme().muted))
                        .hover(|s| s.bg(rgb(theme().hover)))
                        .child(icon(
                            if expanded {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            theme().subtle,
                        ))
                        .child(elide(summary_label))
                        .when(tag_count > 0, |row| {
                            row.child(div().flex_1())
                                .children(self.tag_controls(true, cx))
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            if view.history_details.holding {
                                return;
                            }
                            view.commit_refs_expanded = !view.commit_refs_expanded;
                            view.save_preferences();
                            cx.notify();
                        })),
                )
                .when(expanded, |section| {
                    section.child(self.containing_ref_badges(width, extra.cloned(), cx))
                }),
        )
    }

    fn containing_ref_badges(
        &self,
        width: Pixels,
        extra: Option<Arc<Vec<CommitRef>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let refs = &self.history_details.frame.refs;
        let many = refs.len() + extra.as_ref().map_or(0, |r| r.len()) > MAX_WRAPPED_COMMIT_REFS;
        if many && let Some(rows) = self.containing_ref_rows(width, extra.as_ref(), cx) {
            let refs = refs.clone();
            let row_count = rows.len();
            let height = rems(COMMIT_REF_VIEWPORT_REMS.min(COMMIT_REF_ROW_REMS * row_count as f32));
            return uniform_list(
                "containing-refs-list",
                row_count,
                cx.processor(move |view, range: Range<usize>, _, cx| {
                    range
                        .map(|row| {
                            div()
                                .h(rems(COMMIT_REF_ROW_REMS))
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(COMMIT_REF_GAP)
                                .overflow_hidden()
                                .children(rows[row].clone().filter_map(|index| {
                                    let reference = if index < refs.len() {
                                        refs.get(index)?
                                    } else {
                                        extra.as_ref()?.get(index - refs.len())?
                                    };
                                    Some(view.containing_ref_pill(
                                        index,
                                        reference,
                                        index >= refs.len(),
                                        cx,
                                    ))
                                }))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.commit_refs_scroll)
            .h(height)
            .flex_shrink_0()
            .into_any_element();
        }

        // Show a bounded preview as soon as the refs arrive, while their rows are computed.
        div()
            .flex()
            .flex_wrap()
            .gap(COMMIT_REF_GAP)
            .when(many, |preview| {
                preview
                    .max_h(rems(COMMIT_REF_VIEWPORT_REMS))
                    .overflow_hidden()
            })
            .children(
                refs.iter()
                    .chain(extra.iter().flat_map(|v| v.iter()))
                    .take(MAX_WRAPPED_COMMIT_REFS)
                    .enumerate()
                    .map(|(index, reference)| {
                        self.containing_ref_pill(index, reference, index >= refs.len(), cx)
                    }),
            )
            .into_any_element()
    }

    fn containing_ref_rows(
        &self,
        width: Pixels,
        extra: Option<&Arc<Vec<CommitRef>>>,
        cx: &mut Context<Self>,
    ) -> Option<Rc<Vec<Range<usize>>>> {
        let width = width.floor().max(px(1.));
        let rem_size = px(16. * f32::from(self.ui_scale) / 100.);
        let font_size = rem_size * PILL_TEXT_REMS;
        let refs = &self.history_details.frame.refs;
        let mut layout = self.history_details.containing_refs.borrow_mut();
        let same_extra = match (&layout.extra, extra) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        // Reserve icon width even before the remote snapshot arrives.
        // A cached tag must not wrap to another row on revalidation.
        if !same_extra || layout.font_size != font_size || !Arc::ptr_eq(&layout.refs, refs) {
            *layout = ContainingRefLayout {
                refs: refs.clone(),
                extra: extra.cloned(),
                font_size,
                ..Default::default()
            };
        }
        if layout.width == width || layout.pending.is_some() {
            return layout.rows.clone();
        }

        let pending = Arc::new(());
        let current = Arc::downgrade(&pending);
        let cancel = current.clone();
        layout.pending = Some(pending);
        let refs = refs.clone();
        let extra = extra.cloned();
        let text_system = cx.text_system().clone();
        let badge_widths = layout.badge_widths.clone();
        let background = cx.background_executor().spawn(async move {
            let badge_widths = match badge_widths {
                Some(widths) => widths,
                None => Arc::new(measure_containing_refs(
                    &refs,
                    extra.as_ref().map_or(&[][..], |v| v.as_slice()),
                    text_system,
                    font_size,
                    &cancel,
                )?),
            };
            (cancel.strong_count() > 0).then(|| {
                let rows = wrap_containing_refs(&badge_widths, width);
                (rows, badge_widths)
            })
        });
        cx.spawn(async move |view, cx| {
            let Some((rows, badge_widths)) = background.await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if current.strong_count() == 0 {
                    return;
                }
                let mut layout = view.history_details.containing_refs.borrow_mut();
                layout.set_rows(
                    rows,
                    rem_size * COMMIT_REF_ROW_REMS,
                    &view.commit_refs_scroll,
                );
                layout.width = width;
                layout.badge_widths = Some(badge_widths);
                layout.pending = None;
                cx.notify();
            });
        })
        .detach();
        layout.rows.clone()
    }

    fn containing_ref_pill(
        &self,
        index: usize,
        reference: &CommitRef,
        remote_only: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let prefix = match reference.kind {
            CommitRefKind::Head | CommitRefKind::LocalBranch => "refs/heads/",
            CommitRefKind::RemoteBranch => "refs/remotes/",
            CommitRefKind::Tag => "refs/tags/",
        };
        let name = &reference.name;
        let full_ref = format!("{prefix}{name}");
        let active =
            !remote_only && self.workspace.branch_filter.as_deref() == Some(full_ref.as_str());
        let marker = if reference.kind == CommitRefKind::Tag {
            self.tag_locations.marker(name)
        } else {
            None
        };
        let aria = marker
            .as_ref()
            .map_or_else(|| name.clone(), |m| m.accessible(name));
        let hover_label = if remote_only {
            aria.clone()
        } else {
            tr_format!(LogClickFilterLog, name)
        };
        let remote_name = remote_only.then(|| name.clone());
        let has_marker = marker.is_some();
        let pill = div()
            .id(("containing-ref-pill", index))
            .role(Role::Button)
            .aria_label(aria.clone())
            .tab_index(0)
            .max_w_full()
            .rounded(px(4.))
            .when(active, |d| d.border_1().border_color(rgb(theme().brand)))
            .hover(|s| s.opacity(0.86))
            .on_hover(cx.listener(move |view, hovered: &bool, _, cx| {
                view.set_hovered_hint(hovered.then(|| hover_label.clone()), cx);
            }))
            .focus_visible(|s| s.bg(rgb(theme().active)))
            .child(
                ref_pill_full(reference)
                    .when(
                        reference.kind == CommitRefKind::Tag && !has_marker,
                        |badge| {
                            badge
                                .flex()
                                .items_center()
                                .child(div().w(px(20.)).flex_shrink_0())
                        },
                    )
                    .when_some(marker, |badge, marker| {
                        badge
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(marker.render(index, true))
                    }),
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.history_details.holding {
                    return;
                }
                if let Some(name) = &remote_name {
                    view.locate_remote_tag(name, cx);
                    return;
                }
                let next = if view.workspace.branch_filter.as_deref() == Some(full_ref.as_str()) {
                    None
                } else {
                    Some(full_ref.clone())
                };
                view.dispatch(Action::SetBranchFilter(next), cx);
            }));
        if has_marker {
            super::tag_locations::keyboard_hint(pill, index, true, aria)
        } else {
            pill.into_any_element()
        }
    }

    fn commit_diff_column_labels(&self, path: Option<&Path>) -> (String, String) {
        let left_path = path
            .and_then(|p| {
                let (order, files) = self.commit_file_order();
                order
                    .at(files, *order.positions.get(p)?)?
                    .previous_path
                    .as_deref()
            })
            .or(path);
        let suffix = |p: Option<&Path>| p.map(|p| format!("  {}", p.display())).unwrap_or_default();
        let before = suffix(left_path);
        let after = suffix(path);
        let commit_at = |oid: &str| {
            self.workspace
                .commits
                .get(self.workspace.commit_position(oid)?)
        };
        if self.workspace.selected_commits.len() > 1 {
            let newest = self
                .workspace
                .selected_commits
                .first()
                .map(|o| short_oid(o))
                .unwrap_or("HEAD");
            let oldest = self
                .workspace
                .selected_commits
                .last()
                .and_then(|o| commit_at(o))
                .and_then(|c| c.parents.first())
                .map(|p| short_oid(p))
                .unwrap_or("root");
            let left = format!("{oldest}{before}");
            let right = format!("{newest}{after}");
            return (left, right);
        }
        if let Some(commit) = self
            .workspace
            .selected_commit
            .as_deref()
            .and_then(commit_at)
        {
            let parent = self
                .workspace
                .selected_file_parent
                .as_deref()
                .or_else(|| commit.parents.first().map(String::as_str))
                .map(short_oid)
                .unwrap_or("root");
            let cur = short_oid(&commit.oid);
            return (format!("{parent}{before}"), format!("{cur}{after}"));
        }
        (tr!(COMMON_BEFORE).to_owned(), tr!(LOG_AFTER).to_owned())
    }

    fn jump_commit_diff_block(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(patch) = self.history_details.patch.as_ref() else {
            return;
        };
        let count = if self.history_details.rendered_split.get() {
            patch.diff_blocks.len()
        } else {
            patch.unified_block_rows.len()
        };
        if count == 0 {
            return;
        }
        let next = if delta < 0 {
            if self.commit_diff_block_idx == 0 {
                count - 1
            } else {
                (self.commit_diff_block_idx - 1).min(count - 1)
            }
        } else {
            (self.commit_diff_block_idx + 1) % count
        };
        self.commit_diff_block_idx = next;
        let visible_row = if self.history_details.rendered_split.get() {
            patch
                .visible_diff_blocks
                .get(next)
                .map(|b| b.start_row)
                .unwrap_or_else(|| {
                    let raw_row = patch.diff_blocks[next].start_row;
                    patch
                        .visible_split_rows
                        .binary_search(&raw_row)
                        .unwrap_or(raw_row)
                })
        } else {
            patch.unified_block_rows[next]
        };
        self.diff_scroll
            .scroll_to_item(visible_row, ScrollStrategy::Center);
        cx.notify();
    }

    fn render_commit_patch_body(
        &self,
        side_by_side: bool,
        place: DiffPlace,
        width: Pixels,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(request) = &self.workspace.image_diff {
            return self.image_preview(request, width < px(580.), cx);
        }
        if !self.workspace.changes_contiguous && githalo::image_diff::supported(path) {
            return empty(tr!(IMAGE_DIFF_NONCONTIGUOUS)).into_any_element();
        }
        self.history_details.rendered_split.set(side_by_side);
        if (self.workspace.diff_loading || self.history_details.patch_loader.pending())
            && self.history_details.patch_ref().is_none()
        {
            if let Some(summary) = &self.history_details.pending_transfer {
                return summary.render(None, cx).into_any_element();
            }
            empty(tr!(LOG_LOADING_DIFF_ACTION)).into_any_element()
        } else if let Some(patch) = self
            .history_details
            .patch
            .clone()
            .filter(|patch| patch.summary.is_some() || !patch.lines.is_empty())
        {
            patch.with_file_summary(cx, |cx| {
                let list_id = match place {
                    DiffPlace::Right | DiffPlace::Compact | DiffPlace::Bottom => "patch-lines",
                    DiffPlace::Review => "review-patch-lines",
                    DiffPlace::Expanded => "expanded-patch-lines",
                    DiffPlace::Fullscreen => "fullscreen-commit-patch-lines",
                };
                let scroll = if place.inline() && !side_by_side {
                    &self.history_details.inline_scroll
                } else {
                    &self.diff_scroll
                };
                // Preserve the first readable source line across automatic or
                // manual layout changes. Reuse the patch index, never reparse.
                if let Some((previous, split)) = self
                    .history_details
                    .last_diff_layout
                    .replace(Some((place, side_by_side)))
                    && (split != side_by_side || previous != place)
                    && previous != DiffPlace::Fullscreen
                    && place != DiffPlace::Fullscreen
                    && !self.workspace.diff_loading
                {
                    let previous_scroll = if previous.inline() && !split {
                        &self.history_details.inline_scroll
                    } else {
                        &self.diff_scroll
                    };
                    let top = first_visible_diff_row(previous_scroll);
                    if let Some(row) = patch.map_layout_row(top, split, side_by_side) {
                        scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
                    }
                }
                let on_expand_omitted: Option<ExpandOmittedFn> =
                    (!self.workspace.diff_full_context).then(|| {
                        let weak = cx.entity().downgrade();
                        let can_full = self.workspace.selected_commits.len() <= 1
                            || self.workspace.changes_contiguous;
                        Rc::new(
                            move |line: usize, window: &mut Window, app: &mut gpui::App| {
                                let _ = weak.update(app, |view, cx| {
                                    view.enter_fullscreen_diff(
                                        super::FullscreenDiffSource::Commit,
                                        can_full,
                                        Some(line),
                                        window,
                                        cx,
                                    );
                                });
                            },
                        ) as ExpandOmittedFn
                    });
                let mut host = self.diff_selection_host(cx);
                if !self.workspace.diff_full_context
                    && !self.workspace.diff_loading
                    && !self.history_details.holding
                    && patch.context.is_some()
                {
                    host.context = Some(context::Target::new(cx, None, scroll, side_by_side));
                }
                if !side_by_side {
                    let gutter = if matches!(place, DiffPlace::Right | DiffPlace::Compact) {
                        UnifiedGutter::Compact
                    } else {
                        UnifiedGutter::Both
                    };
                    return render_unified_patch(
                        list_id,
                        patch.clone(),
                        scroll,
                        gutter,
                        None,
                        on_expand_omitted,
                        Some(host),
                    );
                }
                let (left_label, right_label) = self.commit_diff_column_labels(Some(path));
                render_patch_view_with_options(
                    list_id,
                    patch.clone(),
                    side_by_side,
                    scroll,
                    &left_label,
                    &right_label,
                    None,
                    on_expand_omitted,
                    Some(host),
                )
            })
        } else if self.workspace.diff_loading {
            empty(tr!(LOG_LOADING_DIFF_ACTION)).into_any_element()
        } else if self.diff_ignore_whitespace && self.workspace.selected_file.is_some() {
            self.diff_ignored_whitespace_empty("commit-diff-ws-empty", cx)
        } else {
            empty(tr!(COMMON_NO_TEXT_DIFF_FILE)).into_any_element()
        }
    }

    fn commit_file_order(&self) -> (&FileOrder, &[ChangedFile]) {
        self.history_details.changes.file_order(&self.workspace)
    }

    fn navigate_commit_file(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(path) = &self.workspace.selected_file else {
            return;
        };
        let (order, files) = self.commit_file_order();
        let Some(&pos) = order.positions.get(path) else {
            return;
        };
        let dest = if next {
            Some(pos + 1)
        } else {
            pos.checked_sub(1)
        };
        let Some(dest) = dest else {
            return;
        };
        let Some(change) = order.at(files, dest) else {
            return;
        };
        let row = order.visible_row(dest);
        let path = change.path.clone();
        if let Some(parent_oid) = self.workspace.selected_file_parent.clone() {
            self.dispatch(Action::SelectParentFile { parent_oid, path }, cx);
        } else {
            self.dispatch(Action::SelectFile(path), cx);
        }
        if let Some(row) = row {
            self.change_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn render_fullscreen_commit_diff(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(path) = self.workspace.selected_file.clone() else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(theme().panel))
                .child(
                    self.fullscreen_header_shell(cx).child(
                        self.fullscreen_drag_region()
                            .child(elide(tr!(LOG_COMMIT_FILE_DIFF)).flex_1().min_w_0()),
                    ),
                )
                .child(empty(tr!(LOG_NO_FILE_SELECTED)));
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme().panel))
            .child(self.commit_diff_toolbar(&path, width, DiffPlace::Fullscreen, cx))
            .child(self.render_commit_patch_body(
                self.split_for_width(width),
                DiffPlace::Fullscreen,
                width,
                &path,
                cx,
            ))
    }

    fn main_commit_patch(
        &self,
        path: &Path,
        width: Pixels,
        place: DiffPlace,
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.commit_diff_toolbar(path, width, place, cx))
            .child(self.render_commit_patch_body(
                self.split_for_width(width),
                place,
                width,
                path,
                cx,
            ))
    }

    fn compare_current_commit_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(wt) = self.active_worktree().cloned() else {
            return;
        };
        let Some(path) = &self.workspace.selected_file else {
            return;
        };
        let (order, files) = self.commit_file_order();
        let Some(file) = order.positions.get(path).and_then(|&p| order.at(files, p)) else {
            return;
        };
        let oids = self.active_selected_commit_oids();
        if oids.is_empty() {
            return;
        }
        let fullscreen = self.fullscreen_diff == Some(super::FullscreenDiffSource::Commit);
        let keep_full = self.workspace.diff_full_context;
        self.open_local_compare_tab(
            wt,
            oids,
            file.clone(),
            false,
            self.workspace.selected_file_parent.clone(),
            cx,
        );
        if fullscreen && let Some(id) = self.custom_tabs.active_id {
            self.enter_fullscreen_diff(
                super::FullscreenDiffSource::CustomTab(id),
                keep_full,
                None,
                window,
                cx,
            );
        }
    }

    fn inspect_current_commit_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.workspace.selected_file.clone() {
            let rev = self
                .workspace
                .selected_commit
                .clone()
                .unwrap_or_else(|| "HEAD".into());
            self.open_file_inspect_dialog(rev, path, window, cx);
        }
    }

    fn commit_diff_toolbar(
        &self,
        path: &Path,
        width: Pixels,
        place: DiffPlace,
        cx: &mut Context<Self>,
    ) -> Div {
        let picture = self.workspace.image_diff.is_some()
            || (!self.workspace.changes_contiguous && githalo::image_diff::supported(path));
        let layout = CommitTools::for_width(place, width, self.ui_scale as f32 / 100.);
        let inline = place.inline();
        let split = self.split_for_width(width);
        let narrow = inline && narrow_preview(width);
        let review = place == DiffPlace::Review;
        let compact_tools = inline && width < px(300.);
        let fullscreen = place == DiffPlace::Fullscreen;
        let (order, files) = self.commit_file_order();
        let pos = order.positions.get(path).copied();
        let count = files.len();
        let multi = self.workspace.selected_commits.len();
        let can_full = if picture {
            self.workspace.diff_full_context
        } else {
            multi <= 1 || self.workspace.changes_contiguous
        };
        let diff_count = self.history_details.patch.as_ref().map_or(0, |p| {
            if split {
                p.diff_blocks.len()
            } else {
                p.unified_block_rows.len()
            }
        });
        let mut bar = if fullscreen {
            self.fullscreen_header_shell(cx)
        } else {
            div()
                .h(px(if inline { 32. } else { 38. }))
                .flex()
                .flex_shrink_0()
                .items_center()
                .px(px(if compact_tools { 4. } else { 7. }))
                .gap(px(if compact_tools { 2. } else { 5. }))
                .border_b_1()
                .border_color(rgb(theme().border))
        };
        if review {
            bar = bar.child(
                command_button("return-to-history", tr!(LOG_BACK_HISTORY), false, true)
                    .h(px(23.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.activate_history_tab(window, cx);
                    })),
            );
        }
        if !inline && !picture && (!review || width >= px(530.)) {
            for (id, glyph, label, delta) in [
                ("prev-commit-diff", "↑", tr!(COMMON_PREVIOUS_DIFFERENCE), -1),
                ("next-commit-diff", "↓", tr!(COMMON_NEXT_DIFFERENCE), 1),
            ] {
                bar = bar.child(
                    command_button(id, glyph, false, diff_count > 0)
                        .aria_label(label)
                        .tooltip(tooltip(label.to_owned()))
                        .h(px(23.))
                        .w(px(24.))
                        .px_0()
                        .when(diff_count > 0, |btn| {
                            btn.on_click(cx.listener(move |view, _, _, cx| {
                                view.jump_commit_diff_block(delta, cx);
                            }))
                        }),
                );
            }
            bar = bar.child(vertical_rule());
        }
        if !inline && (!review || width >= px(450.)) {
            for (id, glyph, label, next) in [
                (
                    "prev-commit-file",
                    "←",
                    tr!(COMMON_PREVIOUS_CHANGED_FILE),
                    false,
                ),
                ("next-commit-file", "→", tr!(COMMON_NEXT_CHANGED_FILE), true),
            ] {
                if next && let Some(pos) = pos {
                    bar = bar.child(
                        elide(format!("{} / {count}", pos + 1))
                            .max_w(px(80.))
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(rgb(theme().muted)),
                    );
                }
                let enabled = pos.is_some_and(|i| if next { i + 1 < count } else { i > 0 });
                bar = bar.child(
                    command_button(id, glyph, false, enabled)
                        .aria_label(label)
                        .tooltip(tooltip(label.to_owned()))
                        .h(px(23.))
                        .w(px(24.))
                        .px_0()
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.focus.focus(window, cx);
                                view.navigate_commit_file(next, cx);
                            }))
                        }),
                );
            }
        }
        let path_label = path.to_string_lossy().into_owned();
        let path_area = if fullscreen {
            self.fullscreen_drag_region()
        } else {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .flex_1()
                .min_w_0()
                .overflow_hidden()
        };
        let details = !inline && layout.metadata;
        bar = bar.child(
            path_area
                .when(details, |area| {
                    area.when_some(pos.and_then(|i| order.at(files, i)), |area, file| {
                        area.child(pill(
                            file_change::Transfer::from_file(file)
                                .map_or(file.status.as_str(), |t| t.label())
                                .to_owned(),
                            theme().accent_bg,
                            theme().accent_border,
                            theme().link,
                        ))
                    })
                    .when(multi > 1, |area| {
                        let label = match self.workspace.changes_contiguous {
                            true => tr_format!(LogCommitsNet, multi),
                            false => tr_format!(LogCommitsCombined, multi),
                        };
                        area.child(pill(
                            label,
                            theme().brand_bg,
                            theme().brand_border,
                            theme().brand_text,
                        ))
                    })
                })
                .child(
                    elide(if inline || (review && !details) {
                        file_name(path)
                    } else {
                        path_label.clone()
                    })
                    .when(review, |label| label.text_ellipsis_middle())
                    .id("commit-diff-path")
                    .tooltip(tooltip(path_label))
                    .flex_1()
                    .text_size(px(11.5)),
                )
                .when(
                    details && (self.workspace.diff_loading || diff_count > 0),
                    |area| {
                        let label = if self.workspace.diff_loading {
                            tr!(COMMON_LOADING_ACTION).to_owned()
                        } else {
                            tr_format!(DiffCount, diff_count)
                        };
                        area.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(theme().muted))
                                .child(label),
                        )
                    },
                ),
        );
        if inline {
            let label = tr!(LOG_EXPAND);
            let compact_label = if compact_tools {
                tr!(LOG_EXPAND_LOG)
            } else {
                label
            };
            bar = bar.child(
                command_button("expand-commit-diff", compact_label, true, true)
                    .aria_label(label)
                    .tooltip(tooltip(label.to_owned()))
                    .h(px(22.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .on_click(
                        cx.listener(|view, _, window, cx| view.expand_commit_diff(window, cx)),
                    ),
            );
        }
        if !picture {
            if layout.whitespace {
                bar = bar.child(self.diff_whitespace_controls("commit-diff-ws", true, cx));
            }
            if layout.context {
                bar = bar.child(self.diff_context_toggle(
                    "commit-diff-context",
                    context::Mode::history(
                        self.workspace.diff_full_context,
                        self.history_details.patch_ref(),
                        None,
                    ),
                    can_full,
                    Some(tr!(
                        LOG_FULL_FILE_CONTEXT_UNAVAILABLE_NON_CONTIGUOUS_COMBINED_COMMITS
                    )),
                    |view, full, cx| view.dispatch(Action::SetDiffFullContext(full), cx),
                    cx,
                ));
            }
            if !layout.context
                && !compact_tools
                && self
                    .history_details
                    .patch_ref()
                    .is_some_and(|p| p.compact.is_some())
            {
                bar = bar.child(
                    icon_button(
                        "commit-collapse-context",
                        Icon::CollapseAll,
                        tr!(LOG_CONTEXT_COLLAPSE),
                    )
                    .size(px(23.))
                    .bg(rgb(theme().brand_bg))
                    .on_click(cx.listener(|v, _, _, cx| v.collapse_context(None, cx))),
                );
            }
            if layout.two_modes && !narrow {
                bar = bar.child(self.diff_mode_toggle_for("commit-diff-mode", split, true, cx));
            } else {
                let (label, tip) = if split {
                    (tr!(COMMON_SPLIT), tr!(COMMON_SWITCH_UNIFIED_DIFF))
                } else {
                    (tr!(COMMON_UNIFIED_CHANGE), tr!(COMMON_SWITCH_SPLIT_DIFF))
                };
                let layout_button = if compact_tools {
                    let target = if split {
                        Icon::ListTree
                    } else {
                        Icon::PanelRight
                    };
                    icon_button("commit-diff-layout", target, tip).size(px(22.))
                } else {
                    command_button("commit-diff-layout", label, false, true)
                        .aria_label(tip)
                        .tooltip(tooltip(tip.to_owned()))
                        .h(px(22.))
                        .px(px(5.))
                        .text_size(px(11.))
                };
                bar = bar.child(layout_button.on_click(cx.listener(move |view, _, _, cx| {
                    view.set_diff_side_by_side(!split, cx);
                })));
            }
        }
        if layout.file_tools {
            bar = bar
                .child(
                    command_button("commit-compare-local", tr!(LOG_VS_LOCAL), false, true)
                        .h(px(23.))
                        .px(px(6.))
                        .text_size(px(11.))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.compare_current_commit_file(window, cx)
                        })),
                )
                .child(
                    command_button("commit-inspect-file", tr!(LOG_HISTORY_BLAME), false, true)
                        .h(px(23.))
                        .px(px(6.))
                        .text_size(px(11.))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.inspect_current_commit_file(window, cx)
                        })),
                );
        } else {
            bar = bar.child(
                icon_button(
                    "commit-diff-options",
                    Icon::More,
                    tr!(LOG_MORE_DIFF_ACTIONS),
                )
                .size(px(23.))
                .when(
                    !picture
                        && !layout.whitespace
                        && (self.diff_ignore_whitespace || self.diff_show_whitespace),
                    |b| b.bg(rgb(theme().brand_bg)),
                )
                .on_click(cx.listener(
                    move |view, ev: &gpui::ClickEvent, window, cx| {
                        view.open_menu(
                            MenuKind::CommitDiffOptions(layout),
                            ev.position(),
                            window,
                            cx,
                        );
                    },
                )),
            );
        }
        if place.can_move() {
            let in_history = place == DiffPlace::Right;
            let (icon, tip) = if in_history {
                (Icon::MovePanelLeft, tr!(LOG_DOCK_DIFF_LEFT))
            } else {
                (Icon::MovePanelRight, tr!(LOG_DOCK_DIFF_RIGHT))
            };
            bar = bar.child(
                icon_button("move-commit-diff", icon, tip)
                    .size(px(22.))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        // Change only where the current patch is drawn. Keep the
                        // selection, parsed data and independent dock widths.
                        view.history_details.diff_parked = false;
                        view.commit_diff_in_history = in_history;
                        view.main_tabs.reveal();
                        view.focus.focus(window, cx);
                        view.save_preferences();
                        cx.notify();
                    })),
            );
        }
        if place == DiffPlace::Expanded {
            bar = bar.child(
                command_button("collapse-commit-diff", tr!(LOG_DOCK), false, true)
                    .tooltip(tooltip(tr!(LOG_BACK_COMMIT_DETAILS_ESC).to_owned()))
                    .h(px(23.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.commit_diff_expanded = false;
                        view.focus.focus(window, cx);
                        cx.notify();
                    })),
            );
        }
        if !fullscreen {
            bar = bar
                .child(
                    icon_button(
                        "fullscreen-commit-diff",
                        Icon::Maximize,
                        tr!(COMMON_FULLSCREEN_FULL_FILE_DIFF),
                    )
                    .size(px(22.))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.enter_fullscreen_diff(
                            super::FullscreenDiffSource::Commit,
                            can_full,
                            None,
                            window,
                            cx,
                        );
                    })),
                )
                .child(
                    icon_button(
                        "close-commit-diff",
                        Icon::Close,
                        if matches!(place, DiffPlace::Right | DiffPlace::Compact) {
                            tr!(LOG_BACK_CHANGED_FILES_ESC)
                        } else {
                            tr!(LOG_CLOSE_DIFF)
                        },
                    )
                    .size(px(22.))
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.close_diff(cx);
                        view.log_focus.focus(window, cx);
                    })),
                );
        }
        bar
    }

    pub(super) fn commit_diff_options(
        &self,
        tools: CommitTools,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        use super::overlay::{menu_item, menu_rule};
        let mut items = vec![
            menu_item(
                "diff-compare-local",
                tr!(COMMON_COMPARE_LOCAL),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.compare_current_commit_file(window, cx);
                },
            ),
            menu_item(
                "diff-file-history",
                tr!(LOG_HISTORY_BLAME),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.inspect_current_commit_file(window, cx);
                },
            ),
        ];
        if self.workspace.image_diff.is_some() {
            return items;
        }
        items.push(menu_rule());
        items.push(menu_item(
            "diff-auto-width",
            super::checked_option(
                self.diff_layout == super::DiffLayout::Auto,
                tr!(DIFF_AUTO_WIDTH),
            ),
            None,
            cx,
            |view, _, window, cx| {
                view.close_overlay(window, cx);
                view.set_diff_layout(super::DiffLayout::Auto, cx);
            },
        ));
        if !tools.whitespace {
            items.push(menu_rule());
            items.extend(self.whitespace_options(cx));
        }
        if !tools.context
            && (self.workspace.selected_commits.len() <= 1 || self.workspace.changes_contiguous)
        {
            if self
                .history_details
                .patch_ref()
                .is_some_and(|p| p.compact.is_some())
            {
                items.push(menu_item(
                    "diff-collapse-context",
                    tr!(LOG_CONTEXT_COLLAPSE),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        view.collapse_context(None, cx);
                    },
                ));
            }
            items.push(menu_item(
                "diff-full-context",
                super::checked_option(self.workspace.diff_full_context, tr!(COMMON_SHOW_FULL_FILE)),
                None,
                cx,
                |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch(
                        Action::SetDiffFullContext(!view.workspace.diff_full_context),
                        cx,
                    );
                },
            ));
        }
        items
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiffPlace {
    Right,
    Bottom,
    Compact,
    Review,
    Expanded,
    Fullscreen,
}

impl DiffPlace {
    // Use the actual dock, including responsive fallbacks. Moving the diff
    // only makes sense when the log and the file tree fit side by side.
    fn docked(
        position: CommitDetailsPosition,
        width: Pixels,
        scale: f32,
        branches: bool,
        in_history: bool,
    ) -> Self {
        if position == CommitDetailsPosition::Bottom || (branches && width < px(804. * scale)) {
            Self::Bottom
        } else if width < px(SIDE_BY_SIDE_MIN_WIDTH * scale) {
            Self::Compact
        } else if in_history {
            Self::Review
        } else {
            Self::Right
        }
    }

    fn visible_unless_parked(self, parked: bool) -> Option<Self> {
        (self != Self::Review || !parked).then_some(self)
    }

    fn inline(self) -> bool {
        matches!(self, Self::Right | Self::Bottom | Self::Compact)
    }

    fn can_move(self) -> bool {
        matches!(self, Self::Right | Self::Review)
    }
}

#[derive(Clone, Copy)]
pub(super) struct CommitTools {
    two_modes: bool,
    context: bool,
    whitespace: bool,
    file_tools: bool,
    metadata: bool,
}

impl CommitTools {
    fn for_width(place: DiffPlace, width: Pixels, scale: f32) -> Self {
        // Reserve the navigation cluster, window controls and exit buttons first.
        let reserved = match place {
            DiffPlace::Bottom | DiffPlace::Compact => 156.,
            DiffPlace::Right => 183.,
            DiffPlace::Review => 371.,
            DiffPlace::Expanded => 322.,
            DiffPlace::Fullscreen => 430.,
        };
        let room = (f32::from(width) - reserved) / scale.max(1.);
        Self {
            two_modes: room >= 205.,
            context: room >= 366.,
            whitespace: room >= 530.,
            file_tools: room >= 735.,
            metadata: room >= 280.,
        }
    }
}

fn narrow_preview(width: Pixels) -> bool {
    width < px(400.)
}

fn is_file_double_click(first: Option<Point<Pixels>>, event: &MouseDownEvent) -> bool {
    event.button == MouseButton::Left
        && event.click_count == 2
        && first.is_some_and(|p| {
            (p.x - event.position.x).abs() <= px(5.) && (p.y - event.position.y).abs() <= px(5.)
        })
}

fn pane_heading(title: &'static str, subtitle: Option<String>) -> Div {
    div()
        .h(rems(2.375))
        .px(px(10.))
        .gap(px(7.))
        .flex()
        .flex_shrink_0()
        .items_center()
        .border_b_1()
        .border_color(rgb(theme().border))
        .child(div().font_weight(FontWeight::MEDIUM).child(title))
        .children(subtitle.map(|subtitle| {
            div()
                .text_color(rgb(theme().subtle))
                .text_size(rems(0.74))
                .child(subtitle)
        }))
}

fn log_entry() -> Div {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .h(rems(2.125))
        .px(px(10.))
        .gap(px(8.))
}

fn commit_time_toggle(current: CommitTimeFormat) -> (Icon, &'static str, CommitTimeFormat) {
    use CommitTimeFormat::{Absolute, Relative};
    match current {
        Relative => (
            Icon::HistoryClock,
            tr!(LOG_SHOWING_RELATIVE_TIME_SWITCH_ABSOLUTE_TIME),
            Absolute,
        ),
        Absolute => (
            Icon::Calendar,
            tr!(LOG_SHOWING_ABSOLUTE_TIME_SWITCH_RELATIVE_TIME),
            Relative,
        ),
    }
}

fn commit_columns(
    commit: &Commit,
    row_id: usize,
    columns: columns::Layout,
    (now, time_format, exact_time): (&chrono::DateTime<chrono::Local>, CommitTimeFormat, String),
    avatar: impl FnOnce() -> Div,
    refs: Option<AnyElement>,
) -> impl IntoElement {
    let subj_view = render_styled_subject(subject(commit));
    let mut refs = refs;

    div()
        .flex()
        .flex_1()
        .items_center()
        .min_w_0()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .flex_1()
                .items_center()
                .min_w_0()
                .gap(px(if columns.left() && refs.is_some() {
                    12.
                } else {
                    5.
                }))
                .when(columns.mark_merges && commit.parents.len() > 1, |row| {
                    row.child(
                        div()
                            .id(("log-merge", row_id))
                            .flex_shrink_0()
                            .tooltip(tooltip(tr!(LOG_MERGE_COMMIT).into()))
                            .child(icon(Icon::Merge, theme().remote_text)),
                    )
                })
                .when(columns.left(), |r| r.children(refs.take()))
                .child(subj_view)
                .when(columns.ref_column.is_none(), |r| r.children(refs.take()))
                .when_some(columns.ref_column.filter(|_| refs.is_none()), |r, w| {
                    r.mr(w + px(8.))
                }),
        )
        .children(refs)
        .when_some(columns.author, |row, width| {
            row.child(
                div()
                    .w(width)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .when(columns.avatars, |r| r.child(avatar()))
                    .child(
                        elide(commit.author.clone())
                            .flex_1()
                            .text_size(rems(0.76))
                            .text_color(rgb(theme().muted)),
                    ),
            )
        })
        .when_some(columns.time, |row, width| {
            row.child(
                div()
                    .id(("commit-time", row_id))
                    .w(width)
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_align(TextAlign::Right)
                    .text_size(rems(0.74))
                    .text_color(rgb(theme().subtle))
                    .tooltip(tooltip(exact_time))
                    .child(format_commit_time(commit, now, time_format)),
            )
        })
}

fn render_styled_subject(raw: &str) -> Div {
    if let Some(colon_idx) = raw.find(": ")
        && colon_idx > 0
        && colon_idx <= 24
    {
        let prefix = &raw[..=colon_idx];
        let rest = raw[colon_idx + 1..].trim_start();
        if prefix.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '(' | ')' | '-' | '_' | '/' | '!' | ':')
        }) && !rest.is_empty()
        {
            let full = format!("{prefix} {rest}");
            let p_len = prefix.len();
            let highlights = vec![
                (
                    0..p_len,
                    HighlightStyle {
                        color: Some(rgb(theme().muted).into()),
                        ..Default::default()
                    },
                ),
                (
                    p_len..full.len(),
                    HighlightStyle {
                        color: Some(rgb(theme().text).into()),
                        ..Default::default()
                    },
                ),
            ];
            return div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(StyledText::new(full).with_highlights(highlights));
        }
    }
    elide(raw.to_owned()).flex_1()
}

fn initials_avatar(author: &str, size_px: f32) -> Div {
    let t = theme();
    let mut hash: usize = 5381;
    for b in author.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(b as usize);
    }
    let bg = t.avatar_palette[hash % t.avatar_palette.len()];
    let initials = extract_initials(author);
    div()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded(px(999.))
        .bg(rgb(bg))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size_px * 0.52).max(9.)))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(t.avatar_fg))
        .child(initials)
}

fn extract_initials(author: &str) -> String {
    let trimmed = author.trim();
    if trimmed.is_empty() {
        return "?".to_owned();
    }
    let mut parts = trimmed.split(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-'));
    let first = parts.next().and_then(|s| s.chars().next());
    let second = parts.next().and_then(|s| s.chars().next());
    match (first, second) {
        (Some(a), Some(b)) if a.is_ascii() && b.is_ascii() => {
            format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase())
        }
        (Some(a), None) if a.is_ascii() => {
            let mut chars = trimmed.chars();
            let c1 = chars.next().unwrap().to_ascii_uppercase();
            if let Some(c2) = chars.next().filter(|c| c.is_ascii_alphanumeric()) {
                format!("{c1}{}", c2.to_ascii_uppercase())
            } else {
                c1.to_string()
            }
        }
        (Some(a), _) => a.to_string(),
        (None, _) => "?".to_owned(),
    }
}

/// Truncates long Git branch/ref names in the middle so the trailing meaningful identifier
/// (e.g. `0.3_gfz_entFlash` in `origin/feature/0.3_gfz_entFlash`) is preserved instead of cut off.
fn middle_truncate_branch(name: &str, max_chars: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        return name.to_owned();
    }

    if let (Some(first_slash), Some(last_slash)) = (name.find('/'), name.rfind('/'))
        && first_slash < last_slash
    {
        let first_seg = &name[..first_slash];
        let last_seg = &name[last_slash + 1..];
        let first_len = first_seg.chars().count();
        let last_len = last_seg.chars().count();

        // Ideal form: `origin/…/0.3_gfz_entFlash` (keeps remote/prefix + full trailing segment).
        if first_len + 3 + last_len <= max_chars {
            return format!("{first_seg}/…/{last_seg}");
        }
        // Keep full trailing segment with a shortened prefix when the first segment is long.
        if last_len + 2 <= max_chars {
            let prefix_budget = max_chars - last_len - 2;
            if prefix_budget >= 3 {
                let prefix: String = first_seg.chars().take(prefix_budget).collect();
                return format!("{prefix}…/{last_seg}");
            }
            return format!("…/{last_seg}");
        }
    }

    // Single-segment or ultra-long trailing segment: reserve ~75% budget for the trailing suffix.
    let head_len = ((max_chars - 1) / 4).clamp(2, 6);
    let tail_len = max_chars - 1 - head_len;
    let head: String = chars[..head_len].iter().collect();
    let tail: String = chars[chars.len() - tail_len..].iter().collect();
    format!("{head}…{tail}")
}

/// Compact ref badge for single-line commit log rows: middle-truncates long names so the
/// distinguishing trailing part stays visible without starving the commit subject.
fn ref_pill_compact(reference: &CommitRef) -> Div {
    match reference.kind {
        CommitRefKind::Head => pill(
            format!("● {}", middle_truncate_branch(&reference.name, 24)),
            theme().brand_bg,
            theme().brand_border,
            theme().brand_text,
        )
        .font_weight(FontWeight::MEDIUM)
        .max_w(px(210.))
        .truncate(),
        CommitRefKind::LocalBranch => pill(
            middle_truncate_branch(&reference.name, 24),
            theme().accent_bg,
            theme().accent_border,
            theme().link,
        )
        .max_w(px(200.))
        .truncate(),
        CommitRefKind::RemoteBranch => pill(
            middle_truncate_branch(&reference.name, 26),
            theme().remote_bg,
            theme().remote_border,
            theme().remote_text,
        )
        .max_w(px(220.))
        .truncate(),
        CommitRefKind::Tag => pill(
            format!("⚑ {}", middle_truncate_branch(&reference.name, 20)),
            theme().warn_bg,
            theme().warn_border,
            theme().warning,
        )
        .max_w(px(170.))
        .truncate(),
    }
}

fn containing_refs_summary(branches: usize, tags: usize, locale: githalo::i18n::Locale) -> String {
    match (branches, tags) {
        (_, 0) => tr_format!(in locale, LogBranches, branches),
        (0, _) => tr_format!(in locale, LogTags, tags),
        _ => {
            let first = tr_format!(in locale, LogBranches, branches);
            let second = tr_format!(in locale, LogTagsTagsTags, tags);
            format!("{first} · {second}")
        }
    }
}

fn full_ref_label(reference: &CommitRef) -> String {
    let name = &reference.name;
    match reference.kind {
        CommitRefKind::Head => format!("● {}", middle_truncate_branch(name, 48)),
        CommitRefKind::LocalBranch => middle_truncate_branch(name, 48),
        CommitRefKind::RemoteBranch => middle_truncate_branch(name, 52),
        CommitRefKind::Tag => format!("⚑ {}", middle_truncate_branch(name, 44)),
    }
}

fn ref_pill_full(reference: &CommitRef) -> Div {
    let t = theme();
    let (bg, border, fg) = match reference.kind {
        CommitRefKind::Head => (t.brand_bg, t.brand_border, t.brand_text),
        CommitRefKind::LocalBranch => (t.accent_bg, t.accent_border, t.link),
        CommitRefKind::RemoteBranch => (t.remote_bg, t.remote_border, t.remote_text),
        CommitRefKind::Tag => (t.warn_bg, t.warn_border, t.warning),
    };
    pill(full_ref_label(reference), bg, border, fg)
        .when(reference.kind == CommitRefKind::Head, |badge| {
            badge.font_weight(FontWeight::MEDIUM)
        })
        .max_w_full()
        .truncate()
}

fn measure_containing_refs(
    refs: &[CommitRef],
    extra: &[CommitRef],
    text_system: Arc<TextSystem>,
    font_size: Pixels,
    current: &Weak<()>,
) -> Option<Vec<Pixels>> {
    let mut widths = Vec::with_capacity(refs.len() + extra.len());
    let font = Font::default();
    let head_font = Font {
        weight: FontWeight::MEDIUM,
        ..font.clone()
    };
    // Limit the lifetime of the shaper's glyph layout cache and check cancellation between batches.
    for batch in refs.chunks(256).chain(extra.chunks(256)) {
        if current.strong_count() == 0 {
            return None;
        }
        let measurement = WindowTextSystem::new(text_system.clone());
        widths.extend(batch.iter().map(|reference| {
            let label = full_ref_label(reference);
            let run = TextRun {
                len: label.len(),
                font: if reference.kind == CommitRefKind::Head {
                    head_font.clone()
                } else {
                    font.clone()
                },
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let text_width = measurement
                .layout_line(&label, font_size, &[run], None)
                .width;
            // Two inner border pixels plus room for the active filter's outer border.
            text_width.ceil()
                + PILL_HORIZONTAL_PADDING * 2.
                + px(4.)
                + if reference.kind == CommitRefKind::Tag {
                    px(20.)
                } else {
                    px(0.)
                }
        }));
    }
    Some(widths)
}

fn wrap_containing_refs(badge_widths: &[Pixels], width: Pixels) -> Vec<Range<usize>> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut used = px(0.);
    for (index, badge_width) in badge_widths.iter().enumerate() {
        let badge_width = (*badge_width).min(width);
        if index > start {
            let next = used + COMMIT_REF_GAP + badge_width;
            if next <= width {
                used = next;
                continue;
            }
            rows.push(start..index);
            start = index;
        }
        used = badge_width;
    }
    if start < badge_widths.len() {
        rows.push(start..badge_widths.len());
    }
    rows
}

fn subject(commit: &Commit) -> &str {
    if commit.subject.is_empty() {
        tr!(COMMIT_EMPTY_MESSAGE_CHERRY_PICK_DIALOG)
    } else {
        &commit.subject
    }
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

fn short(oid: &str) -> String {
    short_oid(oid).to_owned()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn change_badge(file: &ChangedFile) -> Div {
    let transfer = file_change::Transfer::from_file(file);
    let badge = transfer.map_or_else(|| file.status.clone(), |t| t.badge().to_owned());
    let (status_fg, status_bg) = match file.status.as_bytes().first() {
        Some(b'A') => (theme().success, theme().success_bg),
        Some(b'D') => (theme().error, theme().danger_bg),
        Some(b'R' | b'C') => (theme().brand_text, theme().brand_bg),
        _ => (theme().link, theme().accent_bg),
    };
    div()
        .flex_shrink_0()
        .min_w(px(16.))
        .h(px(15.))
        .px(px(3.5))
        .rounded(px(3.5))
        .bg(rgb(status_bg))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(9.5))
        .when(transfer.is_some(), |d| d.text_size(rems(0.66)))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(status_fg))
        .child(badge)
}

fn file_row(depth: usize) -> Div {
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .h(rems(1.625))
        .pl(px(5. + 15. * depth.min(10) as f32))
        .pr(px(6.))
        .gap(px(5.))
        .rounded(px(4.))
}

#[derive(Default)]
struct LogViewCache {
    row_count: usize,
    first_oid: Option<String>,
    offset: usize,
    page: Weak<Vec<Commit>>,
    multi_rows: HashSet<usize>,
    query: String,
    visible_indices: Option<Rc<Vec<usize>>>,
    graph: Option<Rc<graph::Graph>>,
    first_parent: bool,
}

#[derive(Default)]
struct ContainingRefLayout {
    extra: Option<Arc<Vec<CommitRef>>>,
    refs: Arc<Vec<CommitRef>>,
    font_size: Pixels,
    width: Pixels,
    badge_widths: Option<Arc<Vec<Pixels>>>,
    rows: Option<Rc<Vec<Range<usize>>>>,
    pending: Option<Arc<()>>,
}

impl ContainingRefLayout {
    fn set_rows(
        &mut self,
        rows: Vec<Range<usize>>,
        row_height: Pixels,
        scroll: &gpui::UniformListScrollHandle,
    ) {
        if let Some(previous) = &self.rows {
            let scroll_y = -f32::from(scroll.0.borrow().base_handle.offset().y);
            let row = (scroll_y / f32::from(row_height)).max(0.) as usize;
            if let Some(anchor) = previous.get(row) {
                let next = rows.partition_point(|range| range.end <= anchor.start);
                if next != row {
                    scroll.scroll_to_item_strict(next, ScrollStrategy::Top);
                }
            }
        }
        self.rows = Some(Rc::new(rows));
    }
}

// Neutral, fixed geometry for a first visit. Never display another worktree's
// history, even while loading a repository with the very same file names.
fn pending_rows(count: usize) -> Div {
    // One paint node per empty panel. Do not lay out 3 * count temporary
    // elements, animate them or measure text during a cold repository switch.
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .px(px(12.))
        .py(px(6.))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let stride = window.rem_size() * 1.625;
                    let color = rgb(theme().border);
                    let origin = bounds.origin;
                    for i in 0..count {
                        let y = stride * (i as f32 + 0.5);
                        if y >= bounds.size.height {
                            break;
                        }
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    origin + point(px(0.), y - px(5.)),
                                    size(px(10.), px(10.)),
                                ),
                                color,
                            )
                            .corner_radii(px(3.)),
                        );
                        let width = (bounds.size.width * [0.45, 0.68, 0.53, 0.34][i % 4])
                            .min((bounds.size.width - px(19.)).max(px(0.)));
                        window.paint_quad(
                            fill(
                                Bounds::new(
                                    origin + point(px(19.), y - px(3.)),
                                    size(width, px(6.)),
                                ),
                                color,
                            )
                            .corner_radii(px(3.)),
                        );
                    }
                },
            )
            .size_full(),
        )
}

// Keep the last complete, internally consistent presentation separate from
// Workspace's live selection. No copy of the files or of the Git log is needed.
#[derive(Default)]
struct DetailFrame {
    primary: Option<(Arc<Vec<Commit>>, usize)>,
    files: Arc<Vec<ChangedFile>>,
    parents: Arc<Vec<ParentChangesGroup>>,
    bodies: Arc<BTreeMap<String, String>>,
    refs: Arc<Vec<CommitRef>>,
    refs_loading: bool,
}

impl DetailFrame {
    fn primary(&self) -> Option<&Commit> {
        let (commits, i) = self.primary.as_ref()?;
        commits.get(*i)
    }

    fn current(w: &Workspace) -> Self {
        Self {
            primary: w
                .selected_commit
                .as_deref()
                .and_then(|oid| w.commit_position(oid))
                .map(|i| (w.commits.clone(), i)),
            files: w.changes.clone(),
            parents: w.parent_changes.clone(),
            bodies: w.selected_commit_bodies.clone(),
            refs: w.selected_commit_refs.clone(),
            refs_loading: w.commit_refs_loading,
        }
    }
}

#[derive(Default)]
struct LoadingDelay {
    request: Option<u64>,
    elapsed: bool,
    timer: Option<gpui::Task<()>>,
}

impl LoadingDelay {
    fn update(&mut self, w: &Workspace, preparing: bool, cx: &mut Context<DesktopView>) {
        let request = (preparing
            || w.changes_loading
            || w.commit_refs_loading
            || (w.history_loading && (w.commits.is_empty() || w.locating_commit().is_some())))
        .then(|| w.browse_request());
        if self.request == request {
            return;
        }
        self.request = request;
        self.elapsed = false;
        self.timer = request.map(|key| {
            cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(160))
                    .await;
                let _ = view.update(cx, |view, cx| {
                    if view.history_details.delay.request == Some(key) {
                        view.history_details.delay.elapsed = true;
                        view.sync_history_view(cx);
                        cx.notify();
                    }
                });
            })
        });
    }
}

struct FileLocation {
    target: githalo::worktree::WorktreeTarget,
    oid: String,
    path: Option<PathBuf>,
}

/// Bound to the selection that actually arrived, not the page that was on
/// screen when the user clicked. A newer file click also supersedes it.
struct ChangeLocation {
    path: PathBuf,
    selection: u64,
    patch: u64,
}

#[derive(Default)]
pub(super) struct HistoryDetails {
    scope_origin: Rc<Cell<Option<Point<Pixels>>>>,
    columns: Cell<columns::Layout>,
    frame: DetailFrame,
    pub(super) holding: bool,
    delay: LoadingDelay,
    selection: DetailSelection,
    pub(super) preview: preview::PreviewState,
    visible_diff: Cell<Option<DiffPlace>>,
    // History can be selected while a docked diff is still open in another tab.
    diff_parked: bool,
    file_click: Option<Point<Pixels>>,
    body_expanded: bool,
    // Inline unified previews have their own scroll handle. Track the
    // rendered layout so moving the same patch can restore its source line.
    inline_scroll: gpui::UniformListScrollHandle,
    pub(super) rendered_split: Cell<bool>,
    last_diff_layout: Cell<Option<(DiffPlace, bool)>>,
    changes: ChangeTree,
    tree_task: Option<(u64, gpui::Task<()>)>,
    prepared_tree: Option<ChangeTree>,
    patch: Option<Rc<ParsedPatch>>,
    patch_loader: PatchLoader,
    prepared_patch: Option<PatchData>,
    pending_transfer: Option<Box<file_change::Summary>>,
    log_cache: RefCell<LogViewCache>,
    file_location: Option<FileLocation>,
    change_location: Option<ChangeLocation>,
    log_scrolls: std::collections::VecDeque<(Weak<Vec<Commit>>, gpui::UniformListScrollHandle)>,
    containing_refs: RefCell<ContainingRefLayout>,
    multi_commit_scroll: gpui::UniformListScrollHandle,
}

#[derive(Default)]
struct DetailSelection {
    worktree: Option<(WorktreeId, u64)>,
    commits: Vec<String>,
    file: Option<PathBuf>,
    file_parent: Option<String>,
    parent_groups_len: usize,
    changes_loading: bool,
    diff_loading: bool,
    diff_full_context: bool,
    diff_ignore_whitespace: bool,
    tab_size: u8,
}

pub(super) struct HistoryScrollReset {
    pub(super) worktree: bool,
    pub(super) commit: bool,
    pub(super) file: bool,
    pub(super) located_row: Option<usize>,
}

impl DesktopView {
    /// Run `syntect` diff highlighting on GPUI's background thread pool and attach the spans to
    /// `patch` once finished. Holding a `Weak` + generation automatically discards stale
    /// jobs if the user switches files, commits, repositories, or themes before completion.
    pub(super) fn schedule_patch_highlight(
        &self,
        patch: &ParsedPatch,
        job: Option<DiffSyntaxJob>,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = job else {
            return;
        };
        let expected_gen = job.generation;
        let target = Rc::downgrade(&patch.syntax);
        let gen_cell = Rc::downgrade(&patch.syntax_gen);
        let bg = cx.background_executor().spawn(async move { job.run() });
        cx.spawn(async move |view, cx| {
            let result = bg.await;
            let _ = view.update(cx, |_, cx| {
                if let (Some(cell), Some(gen_ref)) = (target.upgrade(), gen_cell.upgrade())
                    && gen_ref.get() == expected_gen
                {
                    *cell.borrow_mut() = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl HistoryDetails {
    pub(super) fn rehighlight_patch(&self) -> Option<(Rc<ParsedPatch>, DiffSyntaxJob)> {
        let patch = self.patch.clone()?;
        let job = patch.prepare_rehighlight()?;
        Some((patch, job))
    }

    pub(super) fn patch_ref(&self) -> Option<&ParsedPatch> {
        self.patch.as_deref()
    }

    // Escape follows the displayed layout, including responsive fallbacks.
    // A left-side review uses the same dismissal as a right-side preview.
    pub(super) fn preview_position(&self) -> Option<CommitDetailsPosition> {
        match self.visible_diff.get()? {
            DiffPlace::Review | DiffPlace::Right | DiffPlace::Compact => {
                Some(CommitDetailsPosition::Right)
            }
            DiffPlace::Bottom => Some(CommitDetailsPosition::Bottom),
            DiffPlace::Expanded | DiffPlace::Fullscreen => None,
        }
    }

    pub(super) fn review_visible(&self) -> bool {
        self.visible_diff.get() == Some(DiffPlace::Review)
    }

    pub(super) fn diff_visible(&self) -> bool {
        self.visible_diff.get().is_some()
    }

    pub(super) fn patch_rc(&self) -> Option<Rc<ParsedPatch>> {
        self.patch.clone()
    }

    // Use the page identity, not just its endpoints. Different checkouts
    // can share every commit while decorating them with different refs.
    pub(super) fn sync_log(&mut self, w: &Workspace, scroll: &mut gpui::UniformListScrollHandle) {
        let page = Arc::downgrade(&w.commits);
        let cache = self.log_cache.get_mut();
        if cache.page.ptr_eq(&page) {
            return;
        }
        if self.selection.worktree != w.active_target().map(|t| (t.id, t.path_revision)) {
            self.log_scrolls.retain(|(p, _)| p.strong_count() > 0);
            if cache.page.strong_count() > 0 && cache.query.is_empty() {
                self.log_scrolls
                    .push_front((cache.page.clone(), std::mem::take(scroll)));
                self.log_scrolls.truncate(8);
            }
            *scroll = self
                .log_scrolls
                .iter()
                .position(|(p, _)| p.ptr_eq(&page))
                .and_then(|idx| self.log_scrolls.remove(idx))
                .map(|(_, s)| s)
                .unwrap_or_default();
        } else if cache.offset > w.history_offset()
            && cache.query.is_empty()
            && let Some(first) = &cache.first_oid
            && let Some(prepended) = w.commit_position(first)
            && prepended > 0
        {
            super::scrollbar::preserve_anchor(scroll, cache.row_count, 0, prepended);
        } else if cache.first_parent != w.displayed_first_parent
            && cache.query.is_empty()
            && let Some(row) = w
                .selected_commit
                .as_deref()
                .and_then(|oid| w.commit_position(oid))
        {
            // Keep a surviving selection in view without recentering rows
            // that remain visible after removing the secondary branches.
            scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        *cache = LogViewCache {
            row_count: w.commits.len(),
            first_oid: w.commits.first().map(|c| c.oid.clone()),
            offset: w.history_offset(),
            page,
            first_parent: w.displayed_first_parent,
            ..Default::default()
        };
    }

    pub(super) fn request_file_reveal(&mut self, workspace: &Workspace, path: PathBuf) {
        self.change_location = Some(ChangeLocation {
            path,
            selection: workspace.browse_request(),
            patch: workspace.patch_request(),
        });
    }

    pub(super) fn request_log_reveal(
        &mut self,
        target: githalo::worktree::WorktreeTarget,
        oid: String,
    ) {
        self.file_location = Some(FileLocation {
            target,
            oid,
            path: None,
        });
    }

    pub(super) fn cancel_file_location(&mut self) {
        self.file_location = None;
        self.change_location = None;
    }

    // Only the small, bounded path is built synchronously. A large result
    // enters the presentation in one step with its row and navigation indices.
    fn prepare_change_tree(&mut self, w: &Workspace, cx: &mut Context<DesktopView>) -> bool {
        let tag = w.browse_request();
        if let Some((active, _)) = &self.tree_task {
            if *active == tag {
                return true;
            }
            self.tree_task = None;
        }
        if self.prepared_tree.is_some() || w.changes_loading {
            return false;
        }
        let same = Arc::ptr_eq(&self.frame.files, &w.changes)
            && Arc::ptr_eq(&self.frame.parents, &w.parent_changes);
        let reveal = self
            .change_location
            .as_ref()
            .filter(|request| same && self.changes.hidden(&request.path));
        if same && reveal.is_none() {
            return false;
        }
        const INLINE_FILES: usize = 512;
        let size = w.changes.len()
            + w.parent_changes
                .iter()
                .map(|g| g.files.len())
                .sum::<usize>();
        if size <= INLINE_FILES {
            return false;
        }
        let files = w.changes.clone();
        let parents = w.parent_changes.clone();
        let mut tree = ChangeTree::default();
        if let Some(request) = reveal {
            tree.collapsed = self.changes.collapsed.clone();
            tree.collapsed_parents = self.changes.collapsed_parents.clone();
            tree.expand_ancestors(&request.path);
        }
        let build = cx.background_executor().spawn(async move {
            tree.replace_files(&files, &parents);
            tree
        });
        self.tree_task = Some((
            tag,
            cx.spawn(async move |view, cx| {
                let tree = build.await;
                let _ = view.update(cx, |view, cx| {
                    if view.workspace.browse_request() != tag {
                        return;
                    }
                    let details = &mut view.history_details;
                    details.tree_task = None;
                    details.prepared_tree = Some(tree);
                    view.sync_history_view(cx);
                    cx.notify();
                });
            }),
        ));
        true
    }

    // Use the tree's exact path index only when the corresponding changes
    // and (for large commits) their background layout are both ready.
    fn resolve_change_location(&mut self, w: &mut Workspace) -> Option<usize> {
        let request = self.change_location.take()?;
        if !Arc::ptr_eq(&self.frame.files, &w.changes) && self.prepared_tree.is_none() {
            let mut tree = ChangeTree::default();
            tree.replace_files(&w.changes, &w.parent_changes);
            self.prepared_tree = Some(tree);
        }
        let tree = self.prepared_tree.as_mut().unwrap_or(&mut self.changes);
        let Some((source, row)) = tree.reveal(&request.path) else {
            if w.message.is_none()
                && let Some(oid) = &w.selected_commit
            {
                w.message = Some(tr_format!(
                    LogFileNotInCommit,
                    oid = short_oid(oid),
                    path = request.path.display()
                ));
            }
            return None;
        };
        w.select_indexed_file(source, &request.path);
        (w.selected_file.as_ref() == Some(&request.path)).then_some(row)
    }

    fn selected_change<'a>(&self, workspace: &'a Workspace) -> Option<&'a ChangedFile> {
        if !workspace.changes_contiguous && workspace.selected_commits.len() > 1 {
            return None;
        }
        let path = workspace.selected_file.as_deref()?;
        let tree = self.prepared_tree.as_ref().unwrap_or(&self.changes);
        let (order, files) = tree.file_order(workspace);
        let index = *order.indices.get(*order.positions.get(path)?)?;
        files.get(index).filter(|file| file.path == path)
    }

    pub(super) fn update_async(
        &mut self,
        workspace: &mut Workspace,
        cx: &mut Context<DesktopView>,
    ) -> (HistoryScrollReset, Option<DiffSyntaxJob>) {
        if self.change_location.as_ref().is_some_and(|r| {
            r.selection != workspace.browse_request()
                || r.patch != workspace.patch_request()
                || workspace.panel != super::Panel::Repositories
                || workspace.selected_commits.len() != 1
        }) {
            self.change_location = None;
        }
        let preparing = self.prepare_change_tree(workspace, cx);
        let located_row = if !preparing && !workspace.changes_loading {
            self.resolve_change_location(workspace)
        } else {
            None
        };
        self.delay.update(workspace, preparing, cx);
        let worktree = workspace.active_target().map(|t| (t.id, t.path_revision));
        self.holding = (workspace.changes_loading || preparing)
            && !self.delay.elapsed
            && self.selection.worktree == worktree
            && self.selection.file.is_none()
            && !self.selection.changes_loading
            && self.selection.commits.len() == 1
            && workspace.selected_commits.len() == 1
            && self.frame.primary().is_some();
        if self.holding {
            return (
                HistoryScrollReset {
                    worktree: false,
                    commit: false,
                    file: false,
                    located_row: None,
                },
                None,
            );
        }
        let mut frame = DetailFrame::current(workspace);
        if preparing {
            frame.files = Arc::default();
            frame.parents = Arc::default();
        }
        if self.changes.order.indices.len() > 512 && !Arc::ptr_eq(&self.frame.files, &frame.files) {
            let old = std::mem::take(&mut self.changes);
            let previous = std::mem::take(&mut self.frame);
            cx.background_executor()
                .spawn(async move { drop((old, previous)) })
                .detach();
        }
        self.frame = frame;
        let commits = if !workspace.selected_commits.is_empty() {
            workspace.selected_commits.clone()
        } else {
            workspace.selected_commit.iter().cloned().collect()
        };
        let changed_file = self.selection.worktree != worktree
            || self.selection.commits != commits
            || self.selection.file != workspace.selected_file
            || self.selection.file_parent != workspace.selected_file_parent;
        let mut diff_loading = workspace.diff_loading;
        let mut diff = workspace.diff.as_deref();
        if let Some(text) = &workspace.diff
            && !diff_loading
            && !text.is_empty()
        {
            if self.patch_loader.pending()
                || changed_file
                || self.selection.diff_full_context != workspace.diff_full_context
                || self.selection.diff_ignore_whitespace != workspace.diff_ignore_whitespace
                || self.selection.tab_size != code_style::tab_size()
                || self.selection.diff_loading
                || self.patch.is_none()
            {
                let path = workspace.selected_file.clone();
                let file = self.selected_change(workspace).cloned();
                self.prepared_patch = self.patch_loader.prepare_with(
                    workspace.patch_request(),
                    text,
                    |s| s,
                    move |source, tab| match file {
                        Some(file) => PatchData::parse_commit(source, &file, tab),
                        None => PatchData::parse(source, path.as_deref(), tab),
                    },
                    DesktopView::sync_history_view,
                    cx,
                );
                diff_loading = self.prepared_patch.is_none();
                if diff_loading {
                    diff = None;
                }
            }
        } else {
            self.patch_loader.cancel();
            if diff_loading {
                diff = None;
            }
        }
        // Paths are already available on selection. Only validated patches
        // may report unchanged content or expose the raw header.
        if !diff_loading {
            self.pending_transfer = None;
        } else if !self.selection.diff_loading || changed_file {
            self.pending_transfer = self
                .selected_change(workspace)
                .and_then(file_change::Summary::pending);
        }
        let mut result = self.update_details_inner(
            DetailSelection {
                worktree,
                commits,
                file: workspace.selected_file.clone(),
                file_parent: workspace.selected_file_parent.clone(),
                parent_groups_len: workspace.parent_changes.len(),
                changes_loading: workspace.changes_loading || preparing,
                diff_loading,
                diff_full_context: workspace.diff_full_context,
                diff_ignore_whitespace: workspace.diff_ignore_whitespace,
                tab_size: code_style::tab_size(),
            },
            if preparing { &[] } else { &workspace.changes },
            if preparing {
                &[]
            } else {
                &workspace.parent_changes
            },
            diff,
            true,
        );
        // Reindex only on a selection or page change, never once per painted row.
        let selected = &mut self.log_cache.get_mut().multi_rows;
        if result.0.commit || (selected.is_empty() && workspace.selected_commits.len() > 1) {
            selected.clear();
            if workspace.selected_commits.len() > 1 {
                selected.extend(
                    workspace
                        .selected_commits
                        .iter()
                        .filter_map(|oid| workspace.commit_position(oid)),
                );
            }
        }
        if result.0.file && self.selection.file.is_some() {
            self.preview.select(workspace, &self.changes);
        }
        if let Some(row) = located_row {
            self.preview.reveal(row);
            result.0.located_row = Some(row);
        }
        result
    }

    #[cfg(test)]
    fn update_details(
        &mut self,
        selection: DetailSelection,
        files: &[ChangedFile],
        diff: Option<&str>,
    ) -> HistoryScrollReset {
        self.update_details_inner(selection, files, &[], diff, false)
            .0
    }

    fn update_details_inner(
        &mut self,
        selection: DetailSelection,
        files: &[ChangedFile],
        parent_groups: &[ParentChangesGroup],
        diff: Option<&str>,
        async_highlight: bool,
    ) -> (HistoryScrollReset, Option<DiffSyntaxJob>) {
        let worktree = self.selection.worktree != selection.worktree;
        let commit = worktree || self.selection.commits != selection.commits;
        let file = commit
            || self.selection.file != selection.file
            || self.selection.file_parent != selection.file_parent;
        if file {
            self.file_click = None;
            if commit || self.selection.file.is_none() || selection.file.is_none() {
                self.preview = preview::PreviewState::default();
            }
        }
        if commit {
            self.body_expanded = false;
            self.changes = ChangeTree::default();
            *self.containing_refs.get_mut() = ContainingRefLayout::default();
        }

        if let Some(prepared) = self.prepared_tree.take() {
            self.changes = prepared;
        } else if commit
            || self.selection.changes_loading != selection.changes_loading
            || self.selection.parent_groups_len != selection.parent_groups_len
        {
            self.changes.replace_files(files, parent_groups);
        }
        let mut pending_job = None;
        if file
            || self.selection.diff_loading != selection.diff_loading
            || self.selection.diff_full_context != selection.diff_full_context
            || self.selection.diff_ignore_whitespace != selection.diff_ignore_whitespace
            || self.selection.tab_size != selection.tab_size
        {
            let tab_sz = if selection.tab_size == 0 {
                code_style::tab_size()
            } else {
                selection.tab_size
            };
            if file {
                self.diff_parked = false;
                self.inline_scroll = gpui::UniformListScrollHandle::new();
                self.last_diff_layout.set(None);
            }
            self.patch = diff.filter(|diff| !diff.is_empty()).map(|diff| {
                let (patch, job) = if let Some(data) = self.prepared_patch.take() {
                    data.finish()
                } else {
                    ParsedPatch::for_path_async_with_tab_size(
                        diff,
                        selection.file.as_deref(),
                        tab_sz,
                    )
                };
                if self.patch.is_none()
                    && let Some(first) = patch.unified_block_rows.first()
                {
                    // Keep Git metadata available above the viewport, but start
                    // a small unified preview on actual changes and their context.
                    self.inline_scroll
                        .scroll_to_item_strict(first.saturating_sub(2), ScrollStrategy::Top);
                }
                if async_highlight {
                    pending_job = job;
                } else if let Some(job) = job {
                    *patch.syntax.borrow_mut() = Some(job.run());
                }
                Rc::new(patch)
            });
        }
        self.selection = selection;
        (
            HistoryScrollReset {
                worktree,
                commit,
                file,
                located_row: None,
            },
            pending_job,
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ChangeRow {
    Directory {
        path: PathBuf,
        depth: usize,
        expanded: bool,
    },
    File {
        source_index: usize,
        depth: usize,
    },
    ParentHeader {
        group_index: usize,
        parent_index: usize,
        parent_oid: String,
        file_count: usize,
        expanded: bool,
    },
    ParentFile {
        group_index: usize,
        file_index: usize,
        depth: usize,
    },
}

#[derive(Default)]
struct ChangeTree {
    root: ChangeDirectory,
    collapsed: HashSet<PathBuf>,
    parent_groups: Vec<(usize, String, usize)>,
    collapsed_parents: HashSet<String>,
    rows: Vec<ChangeRow>,
    order: FileOrder,
    parent_orders: HashMap<String, (usize, FileOrder)>,
}

// The tree lists directories first. Build both directions once per change set,
// retaining collapsed files for previous/next navigation.
#[derive(Default)]
struct FileOrder {
    indices: Vec<usize>,
    positions: HashMap<PathBuf, usize>,
    rows_by_source: Vec<usize>,
}

impl FileOrder {
    fn new(files: &[ChangedFile], indices: Vec<usize>) -> Self {
        let positions = indices
            .iter()
            .enumerate()
            .map(|(pos, &i)| (files[i].path.clone(), pos))
            .collect();
        Self {
            indices,
            positions,
            rows_by_source: vec![usize::MAX; files.len()],
        }
    }

    fn visible_row(&self, pos: usize) -> Option<usize> {
        let row = self.rows_by_source[*self.indices.get(pos)?];
        (row != usize::MAX).then_some(row)
    }

    fn at<'a>(&self, files: &'a [ChangedFile], pos: usize) -> Option<&'a ChangedFile> {
        files.get(*self.indices.get(pos)?)
    }
}

impl ChangeTree {
    fn file_order<'a>(&self, workspace: &'a Workspace) -> (&FileOrder, &'a [ChangedFile]) {
        if let Some(oid) = &workspace.selected_file_parent
            && let Some((index, order)) = self.parent_orders.get(oid)
            && let Some(group) = workspace.parent_changes.get(*index)
        {
            return (order, &group.files);
        }
        (&self.order, &workspace.changes)
    }

    fn replace_files(&mut self, files: &[ChangedFile], parent_groups: &[ParentChangesGroup]) {
        let mut root = ChangeDirectory::default();
        for (index, change) in files.iter().enumerate() {
            let mut folder = &mut root;
            if let Some(path) = change.path.parent() {
                // Bound recursion and repeated path construction for adversarial trees.
                let mut components = path.components();
                for component in components.by_ref().take(64) {
                    folder = folder
                        .directories
                        .entry(component.as_os_str().to_owned())
                        .or_default();
                }
                // Compress an extremely deep tail into one directory, keeping
                // the exact path for the context menu and file navigation.
                let tail = components.as_path().as_os_str();
                if !tail.is_empty() {
                    folder = folder.directories.entry(tail.to_owned()).or_default();
                }
            }
            folder.files.push(index);
        }
        let mut indices = Vec::with_capacity(files.len());
        root.append_file_indices(&mut indices);
        self.order = FileOrder::new(files, indices);
        self.parent_orders = parent_groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                (
                    g.parent_oid.clone(),
                    (i, FileOrder::new(&g.files, (0..g.files.len()).collect())),
                )
            })
            .collect();
        self.root = root;
        self.parent_groups = parent_groups
            .iter()
            .map(|g| (g.parent_index, g.parent_oid.clone(), g.files.len()))
            .collect();
        self.rebuild_rows();
    }

    fn hidden(&self, path: &Path) -> bool {
        self.order
            .positions
            .get(path)
            .is_some_and(|&pos| self.order.visible_row(pos).is_none())
    }

    fn expand_ancestors(&mut self, path: &Path) {
        for dir in path.ancestors().skip(1) {
            self.collapsed.remove(dir);
        }
    }

    fn reveal(&mut self, path: &Path) -> Option<(usize, usize)> {
        let pos = *self.order.positions.get(path)?;
        if self.order.visible_row(pos).is_none() {
            self.expand_ancestors(path);
            self.rebuild_rows();
        }
        Some((self.order.indices[pos], self.order.visible_row(pos)?))
    }

    fn toggle(&mut self, path: &Path) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_owned());
        }
        self.rebuild_rows();
    }

    fn toggle_parent(&mut self, parent_oid: &str) {
        if !self.collapsed_parents.remove(parent_oid) {
            self.collapsed_parents.insert(parent_oid.to_owned());
        }
        self.rebuild_rows();
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        self.root
            .append_rows(Path::new(""), 0, &self.collapsed, &mut self.rows);
        self.order.rows_by_source.fill(usize::MAX);
        for (row, item) in self.rows.iter().enumerate() {
            if let ChangeRow::File { source_index, .. } = item {
                self.order.rows_by_source[*source_index] = row;
            }
        }
        for (group_index, (parent_index, parent_oid, file_count)) in
            self.parent_groups.iter().enumerate()
        {
            if *file_count == 0 {
                continue;
            }
            let expanded = !self.collapsed_parents.contains(parent_oid);
            self.rows.push(ChangeRow::ParentHeader {
                group_index,
                parent_index: *parent_index,
                parent_oid: parent_oid.clone(),
                file_count: *file_count,
                expanded,
            });
            if let Some((_, order)) = self.parent_orders.get_mut(parent_oid) {
                for (i, row) in order.rows_by_source.iter_mut().enumerate() {
                    *row = if expanded {
                        self.rows.len() + i
                    } else {
                        usize::MAX
                    };
                }
            }
            if expanded {
                for file_index in 0..*file_count {
                    self.rows.push(ChangeRow::ParentFile {
                        group_index,
                        file_index,
                        depth: 1,
                    });
                }
            }
        }
    }
}

#[derive(Default)]
struct ChangeDirectory {
    directories: BTreeMap<OsString, ChangeDirectory>,
    files: Vec<usize>,
}

impl ChangeDirectory {
    fn append_file_indices(&self, indices: &mut Vec<usize>) {
        for child in self.directories.values() {
            child.append_file_indices(indices);
        }
        indices.extend_from_slice(&self.files);
    }

    fn append_rows(
        &self,
        base: &Path,
        depth: usize,
        collapsed: &HashSet<PathBuf>,
        rows: &mut Vec<ChangeRow>,
    ) {
        for (name, directory) in &self.directories {
            let path = base.join(name);
            let expanded = !collapsed.contains(&path);
            rows.push(ChangeRow::Directory {
                path: path.clone(),
                depth,
                expanded,
            });
            if expanded {
                directory.append_rows(&path, depth + 1, collapsed, rows);
            }
        }
        rows.extend(self.files.iter().map(|&source_index| ChangeRow::File {
            source_index,
            depth,
        }));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DiffBlockKind {
    Modified,
    Added,
    Removed,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct SplitRowMeta {
    pub(super) block_index: Option<usize>,
    pub(super) block_kind: Option<DiffBlockKind>,
    pub(super) block_offset: usize,
    pub(super) block_len: usize,
    pub(super) left_len: usize,
    pub(super) right_len: usize,
    pub(super) is_first: bool,
    pub(super) is_last: bool,
    pub(super) omitted_hint: Option<SharedString>,
    pub(super) omitted_target_line: Option<usize>,
}

pub(super) const SPLIT_ACTION_COL_W: f32 = 26.0;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct SplitActionColumns {
    pub(super) left_to_right: bool,
    pub(super) right_to_left: bool,
}

impl SplitActionColumns {
    pub(super) const NONE: Self = Self {
        left_to_right: false,
        right_to_left: false,
    };

    pub(super) fn center_width(self) -> f32 {
        code_style::diff_gutter_num_width_px() * 2.0
            + 22.0
            + if self.left_to_right {
                SPLIT_ACTION_COL_W
            } else {
                0.0
            }
            + if self.right_to_left {
                SPLIT_ACTION_COL_W
            } else {
                0.0
            }
    }
}

pub(super) type DiffBlockCallback = Rc<dyn Fn(usize, bool, &mut Window, &mut gpui::App)>;
pub(super) type ExpandOmittedFn = Rc<dyn Fn(usize, &mut Window, &mut gpui::App)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DiffActionTone {
    /// Brand accent on hover; danger accent on hover for Added (removal) blocks.
    ApplyToLocal,
    /// Revert / unstage action.
    Revert,
    /// Positive stage action (green-tinted chip).
    Stage,
}

#[derive(Clone)]
pub(super) struct DiffBlockActions {
    pub(super) id_prefix: &'static str,
    pub(super) disabled: bool,
    /// Left action button (Left -> Right): accept left block into right, revert unstaged block, or unstage staged block.
    pub(super) left_to_right: Option<DiffBlockCallback>,
    pub(super) left_icon: Icon,
    pub(super) left_tone: DiffActionTone,
    pub(super) left_tooltip: fn(DiffBlockKind) -> String,
    /// Right action button (Right -> Left): stage single unstaged block into Index.
    pub(super) right_to_left: Option<DiffBlockCallback>,
    pub(super) right_icon: Icon,
    pub(super) right_tone: DiffActionTone,
    pub(super) right_tooltip: fn(DiffBlockKind) -> String,
}

impl DiffBlockActions {
    pub(super) fn columns(&self) -> SplitActionColumns {
        SplitActionColumns {
            left_to_right: self.left_to_right.is_some(),
            right_to_left: self.right_to_left.is_some(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn diff_block_action_button(
    id: (&'static str, usize),
    icon_kind: Icon,
    tone: DiffActionTone,
    block_kind: DiffBlockKind,
    tip: String,
    disabled: bool,
    block_index: usize,
    callback: DiffBlockCallback,
) -> AnyElement {
    let t = theme();
    let (base_bg, base_border, icon_color, hover_bg, hover_border) = match tone {
        DiffActionTone::Stage => (
            t.success_bg,
            t.success_border,
            t.success,
            t.brand_bg,
            t.brand,
        ),
        DiffActionTone::Revert => (
            t.card,
            t.border_strong,
            t.text,
            t.danger_bg,
            t.danger_border,
        ),
        DiffActionTone::ApplyToLocal => {
            if block_kind == DiffBlockKind::Added {
                (
                    t.card,
                    t.border_strong,
                    t.text,
                    t.danger_bg,
                    t.danger_border,
                )
            } else {
                (t.card, t.border_strong, t.text, t.brand_bg, t.brand)
            }
        }
    };

    let mut btn = div()
        .id(id)
        .role(Role::Button)
        .aria_label(tip.clone())
        .w(px(20.))
        .h(px(17.))
        .rounded(px(4.))
        .bg(rgb(base_bg))
        .border_1()
        .border_color(rgb(base_border))
        .flex()
        .items_center()
        .justify_center()
        .tooltip(tooltip(tip))
        .child(icon_sized(icon_kind, icon_color, 11.5));
    if disabled {
        btn = btn.opacity(0.42);
    } else {
        btn = btn
            .hover(move |s| s.bg(rgb(hover_bg)).border_color(rgb(hover_border)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                let mods = event.modifiers();
                let append = mods.alt || (cfg!(not(target_os = "macos")) && mods.control);
                callback(block_index, append, window, cx);
            });
    }
    btn.into_any_element()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DiffBlockMark {
    pub(super) start_row: usize,
    pub(super) end_row: usize,
    pub(super) kind: DiffBlockKind,
}

#[derive(Default)]
struct SplitHScrollState {
    offset_x: f32,
    pane_width: f32,
    max_cols: usize,
    /// `(origin_mouse_x, start_offset_x, track_width)` while dragging a horizontal scrollbar thumb.
    drag: Option<(f32, f32, f32)>,
}

/// Shared synchronized horizontal scroll state for side-by-side Diff panes.
#[derive(Clone, Default)]
pub(super) struct SplitHScroll(Rc<RefCell<SplitHScrollState>>);

impl SplitHScroll {
    fn new(max_cols: usize) -> Self {
        Self(Rc::new(RefCell::new(SplitHScrollState {
            offset_x: 0.0,
            pane_width: 0.0,
            max_cols,
            drag: None,
        })))
    }

    #[inline]
    fn content_px(max_cols: usize) -> f32 {
        max_cols as f32 * code_style::mono_char_width_px() + 36.0
    }

    pub(super) fn set_pane_width(&self, width: f32) {
        let mut s = self.0.borrow_mut();
        let next = width.max(40.0);
        if (s.pane_width - next).abs() > 0.5 {
            s.pane_width = next;
            let max = (Self::content_px(s.max_cols) - s.pane_width).max(0.0);
            s.offset_x = s.offset_x.clamp(0.0, max);
        }
    }

    pub(super) fn offset(&self) -> f32 {
        let s = self.0.borrow();
        let max = (Self::content_px(s.max_cols) - s.pane_width.max(40.0)).max(0.0);
        s.offset_x.clamp(0.0, max)
    }

    pub(super) fn max_scroll(&self) -> f32 {
        let s = self.0.borrow();
        if s.pane_width <= 0.0 {
            return 0.0;
        }
        (Self::content_px(s.max_cols) - s.pane_width).max(0.0)
    }

    pub(super) fn metrics(&self) -> (f32, f32, f32) {
        let s = self.0.borrow();
        let pane = s.pane_width.max(1.0);
        let content = Self::content_px(s.max_cols);
        let max = (content - pane).max(0.0);
        (s.offset_x.clamp(0.0, max), max, content.max(pane))
    }

    pub(super) fn scroll_by(&self, delta_x: f32) -> bool {
        let mut s = self.0.borrow_mut();
        if s.pane_width <= 0.0 {
            return false;
        }
        let max = (Self::content_px(s.max_cols) - s.pane_width).max(0.0);
        if max <= 0.5 {
            return false;
        }
        let next = (s.offset_x + delta_x).clamp(0.0, max);
        if (next - s.offset_x).abs() > 0.01 {
            s.offset_x = next;
            true
        } else {
            false
        }
    }

    pub(super) fn begin_drag(&self, mouse_x: f32, track_left: f32, track_width: f32) -> bool {
        let mut s = self.0.borrow_mut();
        let pane = s.pane_width.max(1.0);
        let content_raw = Self::content_px(s.max_cols);
        let max = (content_raw - pane).max(0.0);
        if max <= 0.5 || track_width <= 1.0 {
            return false;
        }
        let content = content_raw.max(pane);
        let thumb_w =
            ((pane / content) * track_width).clamp(32.0_f32.min(track_width), track_width);
        let travel = (track_width - thumb_w).max(1.0);
        let thumb_left = track_left + (s.offset_x / max) * travel;
        let thumb_right = thumb_left + thumb_w;
        // If clicked outside the thumb, jump the thumb center to the click position first.
        if mouse_x < thumb_left || mouse_x > thumb_right {
            let desired_left = (mouse_x - track_left - thumb_w * 0.5).clamp(0.0, travel);
            s.offset_x = ((desired_left / travel) * max).clamp(0.0, max);
        }
        s.drag = Some((mouse_x, s.offset_x, travel));
        true
    }

    pub(super) fn update_drag(&self, mouse_x: f32) -> bool {
        let mut s = self.0.borrow_mut();
        let Some((origin_x, start_offset, travel)) = s.drag else {
            return false;
        };
        let pane = s.pane_width.max(1.0);
        let max = (Self::content_px(s.max_cols) - pane).max(0.0);
        if max <= 0.5 || travel <= 0.5 {
            return false;
        }
        let next = (start_offset + ((mouse_x - origin_x) / travel) * max).clamp(0.0, max);
        if (next - s.offset_x).abs() > 0.01 {
            s.offset_x = next;
            true
        } else {
            false
        }
    }

    pub(super) fn end_drag(&self) {
        self.0.borrow_mut().drag = None;
    }
}

pub(super) const DIFF_VSCROLL_WIDTH: f32 = 14.0;
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum DiffRulerMode {
    SplitVisible,
    SplitAll,
    Unified,
}

/// Diff 文本选区所属侧别：左右对比严禁跨栏混选，统一视图自成一侧。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DiffSelectionSide {
    SplitLeft,
    SplitRight,
    Unified,
}

/// Diff 视图内的有序文本位置（行索引 + 行内 UTF-8 字节偏移）。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DiffTextPos {
    pub(super) row: usize,
    pub(super) byte: usize,
}

impl Ord for DiffTextPos {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.row.cmp(&other.row).then(self.byte.cmp(&other.byte))
    }
}

impl PartialOrd for DiffTextPos {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum DiffDragMode {
    #[default]
    Char,
    Word,
    Line,
}

struct VisibleDiffTextRow {
    row: usize,
    side: DiffSelectionSide,
    pane_bounds: Bounds<Pixels>,
    layout: Option<TextLayout>,
    text_len: usize,
}

type DiffActivateFn = Rc<dyn Fn(&Rc<ParsedPatch>, &mut Window, &mut App)>;
type DiffContextMenuFn = Rc<
    dyn Fn(Rc<ParsedPatch>, DiffSelectionSide, Option<usize>, Point<Pixels>, &mut Window, &mut App),
>;

/// 连接 `ParsedPatch` 选区交互与外层视图焦点、剪贴板和右键菜单的回调句柄。
#[derive(Clone)]
pub(super) struct DiffSelectionHost {
    pub(super) context: Option<context::Target>,
    pub(super) on_activate: DiffActivateFn,
    pub(super) on_context_menu: DiffContextMenuFn,
}

/// 确保字节偏移落在合法 UTF-8 字符边界上，防止中文或多字节符号切片越界。
fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut out = idx.min(s.len());
    while out > 0 && !s.is_char_boundary(out) {
        out -= 1;
    }
    out
}

/// 在给定字节位置附近按标识符/空白/标点类别扩展词边界，供双击选词使用。
fn diff_word_bounds_at(text: &str, byte_offset: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    #[derive(Clone, Copy, Eq, PartialEq)]
    enum WordKind {
        Ident,
        Space,
        Punct,
    }
    let kind_of = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            WordKind::Ident
        } else if c.is_whitespace() {
            WordKind::Space
        } else {
            WordKind::Punct
        }
    };
    let mut pos = clamp_char_boundary(text, byte_offset);
    if pos >= text.len()
        && let Some((last_idx, _)) = text.char_indices().next_back()
    {
        pos = last_idx;
    }
    let Some(cur_ch) = text[pos..].chars().next() else {
        return (0, 0);
    };
    let target = kind_of(cur_ch);
    let mut start = pos;
    for (idx, ch) in text[..pos].char_indices().rev() {
        if kind_of(ch) == target {
            start = idx;
        } else {
            break;
        }
    }
    let tail_start = pos + cur_ch.len_utf8();
    let mut end = tail_start;
    for (rel_idx, ch) in text[tail_start..].char_indices() {
        if kind_of(ch) == target {
            end = tail_start + rel_idx + ch.len_utf8();
        } else {
            break;
        }
    }
    (start, end)
}

#[derive(Default)]
struct DiffSelectionState {
    side: Option<DiffSelectionSide>,
    anchor: Option<DiffTextPos>,
    head: Option<DiffTextPos>,
    dragging: bool,
    drag_mode: DiffDragMode,
    anchor_word: Option<(usize, usize)>,
    list_bounds: Option<Bounds<Pixels>>,
    visible_rows: Vec<VisibleDiffTextRow>,
}

/// 跨帧持久化的 Diff 视图文本选区与可见行布局注册表。
#[derive(Clone, Default)]
pub(super) struct DiffSelection(Rc<RefCell<DiffSelectionState>>);

impl DiffSelection {
    fn begin_paint_frame(&self, list_bounds: Bounds<Pixels>) {
        let mut s = self.0.borrow_mut();
        s.list_bounds = Some(list_bounds);
        s.visible_rows.clear();
    }

    fn push_visible_row(&self, entry: VisibleDiffTextRow) {
        self.0.borrow_mut().visible_rows.push(entry);
    }

    pub(super) fn normalized(&self) -> Option<(DiffSelectionSide, DiffTextPos, DiffTextPos)> {
        let s = self.0.borrow();
        let side = s.side?;
        let anchor = s.anchor?;
        let head = s.head?;
        if anchor <= head {
            Some((side, anchor, head))
        } else {
            Some((side, head, anchor))
        }
    }

    pub(super) fn has_selection(&self) -> bool {
        self.normalized()
            .is_some_and(|(_, start, end)| start != end)
    }

    pub(super) fn active_side(&self) -> Option<DiffSelectionSide> {
        self.0.borrow().side
    }

    pub(super) fn caret_row(&self) -> Option<(DiffSelectionSide, usize)> {
        let s = self.0.borrow();
        Some((s.side?, s.head?.row))
    }

    fn is_dragging(&self) -> bool {
        self.0.borrow().dragging
    }

    fn list_bounds(&self) -> Option<Bounds<Pixels>> {
        self.0.borrow().list_bounds
    }

    pub(super) fn clear(&self) -> bool {
        let mut s = self.0.borrow_mut();
        let had = s.anchor.is_some() || s.head.is_some() || s.dragging;
        s.anchor = None;
        s.head = None;
        s.dragging = false;
        s.anchor_word = None;
        had
    }

    fn end_drag(&self) -> bool {
        let mut s = self.0.borrow_mut();
        let was = s.dragging;
        s.dragging = false;
        was
    }

    pub(super) fn set_range(
        &self,
        side: DiffSelectionSide,
        anchor: DiffTextPos,
        head: DiffTextPos,
    ) {
        let mut s = self.0.borrow_mut();
        s.side = Some(side);
        s.anchor = Some(anchor);
        s.head = Some(head);
        s.dragging = false;
        s.drag_mode = DiffDragMode::Char;
        s.anchor_word = None;
    }

    fn row_selection_range(
        &self,
        side: DiffSelectionSide,
        row: usize,
        text_len: usize,
    ) -> (Option<Range<usize>>, bool) {
        let Some((sel_side, start, end)) = self.normalized() else {
            return (None, false);
        };
        if sel_side != side || start == end || row < start.row || row > end.row {
            return (None, false);
        }
        if text_len == 0 {
            return (None, true);
        }
        let s = if row == start.row {
            start.byte.min(text_len)
        } else {
            0
        };
        let e = if row == end.row {
            end.byte.min(text_len)
        } else {
            text_len
        };
        if s < e {
            (Some(s..e), false)
        } else {
            (None, false)
        }
    }

    fn hit_test(
        &self,
        pos: Point<Pixels>,
        lock_side: Option<DiffSelectionSide>,
    ) -> Option<(DiffSelectionSide, DiffTextPos)> {
        let s = self.0.borrow();
        if let Some(target_side) = lock_side {
            let matching: Vec<&VisibleDiffTextRow> = s
                .visible_rows
                .iter()
                .filter(|r| r.side == target_side)
                .collect();
            if matching.is_empty() {
                return None;
            }
            if let Some(exact) = matching
                .iter()
                .find(|r| pos.y >= r.pane_bounds.top() && pos.y <= r.pane_bounds.bottom())
            {
                let byte = Self::byte_in_row(exact, pos.x);
                return Some((
                    target_side,
                    DiffTextPos {
                        row: exact.row,
                        byte,
                    },
                ));
            }
            // 超出当前可见行顶部或底部时，分别收口到最顶行行首或最底行行尾。
            let top_row = matching.iter().min_by_key(|r| r.row).copied()?;
            let bottom_row = matching.iter().max_by_key(|r| r.row).copied()?;
            if pos.y < top_row.pane_bounds.top() {
                return Some((
                    target_side,
                    DiffTextPos {
                        row: top_row.row,
                        byte: 0,
                    },
                ));
            }
            if pos.y > bottom_row.pane_bounds.bottom() {
                return Some((
                    target_side,
                    DiffTextPos {
                        row: bottom_row.row,
                        byte: bottom_row.text_len,
                    },
                ));
            }
            let closest = matching.into_iter().min_by(|a, b| {
                let da = (f32::from(a.pane_bounds.center().y) - f32::from(pos.y)).abs();
                let db = (f32::from(b.pane_bounds.center().y) - f32::from(pos.y)).abs();
                da.total_cmp(&db)
            })?;
            let byte = Self::byte_in_row(closest, pos.x);
            return Some((
                target_side,
                DiffTextPos {
                    row: closest.row,
                    byte,
                },
            ));
        }

        let entry = s
            .visible_rows
            .iter()
            .find(|r| r.pane_bounds.contains(&pos))?;
        let byte = Self::byte_in_row(entry, pos.x);
        Some((
            entry.side,
            DiffTextPos {
                row: entry.row,
                byte,
            },
        ))
    }

    fn byte_in_row(entry: &VisibleDiffTextRow, mouse_x: Pixels) -> usize {
        if entry.text_len == 0 {
            return 0;
        }
        let Some(ref layout) = entry.layout else {
            return 0;
        };
        let row_y = entry.pane_bounds.center().y;
        let idx = layout
            .index_for_position(point(mouse_x, row_y))
            .unwrap_or_else(|e| e);
        idx.min(entry.text_len)
    }

    fn contains_hit(&self, side: DiffSelectionSide, pos: DiffTextPos) -> bool {
        self.normalized()
            .is_some_and(|(s, start, end)| s == side && start < end && pos >= start && pos <= end)
    }

    fn apply_mouse_down(
        &self,
        patch: &ParsedPatch,
        side: DiffSelectionSide,
        pos: DiffTextPos,
        click_count: usize,
        shift: bool,
    ) {
        let mut s = self.0.borrow_mut();
        if shift && s.side == Some(side) && s.anchor.is_some() {
            s.head = Some(pos);
            s.dragging = true;
            s.drag_mode = DiffDragMode::Char;
            return;
        }
        s.side = Some(side);
        s.dragging = true;
        if click_count >= 3 {
            let row_len = patch.text_for_row(side, pos.row).map_or(0, |t| t.len());
            s.drag_mode = DiffDragMode::Line;
            s.anchor_word = None;
            s.anchor = Some(DiffTextPos {
                row: pos.row,
                byte: 0,
            });
            s.head = Some(DiffTextPos {
                row: pos.row,
                byte: row_len,
            });
        } else if click_count == 2 {
            let row_text = patch.text_for_row(side, pos.row).unwrap_or_default();
            let (ws, we) = diff_word_bounds_at(&row_text, pos.byte);
            s.drag_mode = DiffDragMode::Word;
            s.anchor_word = Some((ws, we));
            s.anchor = Some(DiffTextPos {
                row: pos.row,
                byte: ws,
            });
            s.head = Some(DiffTextPos {
                row: pos.row,
                byte: we,
            });
        } else {
            s.drag_mode = DiffDragMode::Char;
            s.anchor_word = None;
            s.anchor = Some(pos);
            s.head = Some(pos);
        }
    }

    fn apply_mouse_drag(&self, patch: &ParsedPatch, pos: DiffTextPos) -> bool {
        let mut s = self.0.borrow_mut();
        let (Some(side), Some(mut anchor)) = (s.side, s.anchor) else {
            return false;
        };
        let next_head = match s.drag_mode {
            DiffDragMode::Char => pos,
            DiffDragMode::Line => {
                let target_len = patch.text_for_row(side, pos.row).map_or(0, |t| t.len());
                let anchor_len = patch.text_for_row(side, anchor.row).map_or(0, |t| t.len());
                if pos.row >= anchor.row {
                    anchor.byte = 0;
                    DiffTextPos {
                        row: pos.row,
                        byte: target_len,
                    }
                } else {
                    anchor.byte = anchor_len;
                    DiffTextPos {
                        row: pos.row,
                        byte: 0,
                    }
                }
            }
            DiffDragMode::Word => {
                let row_text = patch.text_for_row(side, pos.row).unwrap_or_default();
                let (ws, we) = diff_word_bounds_at(&row_text, pos.byte);
                let (aw_s, aw_e) = s.anchor_word.unwrap_or((anchor.byte, anchor.byte));
                if pos.row > anchor.row || (pos.row == anchor.row && pos.byte >= aw_s) {
                    anchor.byte = aw_s;
                    DiffTextPos {
                        row: pos.row,
                        byte: we,
                    }
                } else {
                    anchor.byte = aw_e;
                    DiffTextPos {
                        row: pos.row,
                        byte: ws,
                    }
                }
            }
        };
        let changed = s.anchor != Some(anchor) || s.head != Some(next_head);
        s.anchor = Some(anchor);
        s.head = Some(next_head);
        changed
    }
}

#[derive(Default)]
pub(super) struct PatchSyntax {
    unified: Vec<Vec<SyntaxSpan>>,
    split_left: Vec<Vec<SyntaxSpan>>,
    split_right: Vec<Vec<SyntaxSpan>>,
}

impl PatchSyntax {
    pub(super) fn unified_at(&self, index: usize) -> &[SyntaxSpan] {
        self.unified.get(index).map(Vec::as_slice).unwrap_or(&[])
    }

    pub(super) fn split_at(&self, row_idx: usize) -> (&[SyntaxSpan], &[SyntaxSpan]) {
        (
            self.split_left
                .get(row_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            self.split_right
                .get(row_idx)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
        )
    }
}

struct DiffSyntaxTemplate {
    unified_len: usize,
    split_len: usize,
    unified_line_info: Vec<(usize, bool)>,
    batches: Vec<DiffSyntaxBatch>,
}

/// Self-contained `Send + 'static` job for computing `syntect` diff highlights off the UI thread.
pub(super) struct DiffSyntaxJob {
    light: bool,
    generation: u64,
    template: Arc<DiffSyntaxTemplate>,
}

struct DiffSyntaxBatch {
    path: PathBuf,
    left_targets: Vec<(usize, Option<usize>)>,
    left_entries: Vec<(String, bool)>,
    right_targets: Vec<(usize, Option<usize>)>,
    right_entries: Vec<(String, bool)>,
}

impl DiffSyntaxJob {
    pub(super) fn run(self) -> PatchSyntax {
        let mut unified = vec![Vec::new(); self.template.unified_len];
        let mut split_left = vec![Vec::new(); self.template.split_len];
        let mut split_right = vec![Vec::new(); self.template.split_len];

        for batch in &self.template.batches {
            if !batch.left_entries.is_empty() {
                let segments: Vec<(&str, bool)> = batch
                    .left_entries
                    .iter()
                    .map(|(text, reset)| (text.as_str(), *reset))
                    .collect();
                let spans_list =
                    syntax::highlight_code_segments_for_theme(&batch.path, &segments, self.light);
                for (&(row_idx, unified_idx), spans) in batch.left_targets.iter().zip(spans_list) {
                    if let Some(u_idx) = unified_idx
                        && let Some(&(line_len, has_prefix)) =
                            self.template.unified_line_info.get(u_idx)
                        && let Some(slot) = unified.get_mut(u_idx)
                        && slot.is_empty()
                    {
                        *slot = shift_spans_for_unified_meta(line_len, has_prefix, &spans);
                    }
                    if let Some(slot) = split_left.get_mut(row_idx) {
                        *slot = spans;
                    }
                }
            }

            if !batch.right_entries.is_empty() {
                let segments: Vec<(&str, bool)> = batch
                    .right_entries
                    .iter()
                    .map(|(text, reset)| (text.as_str(), *reset))
                    .collect();
                let spans_list =
                    syntax::highlight_code_segments_for_theme(&batch.path, &segments, self.light);
                for (&(row_idx, unified_idx), spans) in batch.right_targets.iter().zip(spans_list) {
                    if let Some(u_idx) = unified_idx
                        && let Some(&(line_len, has_prefix)) =
                            self.template.unified_line_info.get(u_idx)
                        && let Some(slot) = unified.get_mut(u_idx)
                        && slot.is_empty()
                    {
                        *slot = shift_spans_for_unified_meta(line_len, has_prefix, &spans);
                    }
                    if let Some(slot) = split_right.get_mut(row_idx) {
                        *slot = spans;
                    }
                }
            }
        }

        PatchSyntax {
            unified,
            split_left,
            split_right,
        }
    }
}

pub(super) struct PatchData {
    context: Option<Box<context::Layout>>,
    summary: Option<Box<file_change::Summary>>,
    line_index: PatchLineIndex,
    pub(super) lines: Vec<DiffLine>,
    pub(super) longest: Option<usize>,
    /// For Unified view: maps unified line index -> `Some((block_index, kind))` on the first line
    /// of each contiguous diff block (`O(1)` lookup during virtualized rendering).
    pub(super) unified_block_starts: Vec<Option<(usize, DiffBlockKind)>>,
    /// Precomputed unified line indices of every contiguous diff block for O(1) ↑/↓ navigation.
    pub(super) unified_block_rows: Vec<usize>,
    /// 统一视图下每个差异块的行范围，供右侧缩略标尺与点击跳转使用。
    pub(super) unified_diff_blocks: Vec<DiffBlockMark>,
    pub(super) split_rows: Vec<SplitDiffRow>,
    pub(super) split_meta: Vec<SplitRowMeta>,
    /// Indices into `split_rows` for read-only split view (omits redundant `@@ -1,... @@` top banner).
    pub(super) visible_split_rows: Vec<usize>,
    pub(super) diff_blocks: Vec<DiffBlockMark>,
    /// Precomputed block ranges mapped into `visible_split_rows` indices.
    pub(super) visible_diff_blocks: Vec<DiffBlockMark>,
    max_cols: usize,
    tab_size: u8,
    syntax_template: Option<Arc<DiffSyntaxTemplate>>,
}

// Parsing and indexing are Send. Only scroll handles, selection and the
// asynchronously updated syntax layer belong to the window thread.
impl PatchData {
    pub(super) fn finish(self) -> (ParsedPatch, Option<DiffSyntaxJob>) {
        let Self {
            context,
            summary,
            line_index,
            lines,
            longest,
            unified_block_starts,
            unified_block_rows,
            unified_diff_blocks,
            split_rows,
            split_meta,
            visible_split_rows,
            diff_blocks,
            visible_diff_blocks,
            max_cols,
            tab_size,
            syntax_template,
        } = self;
        let job = syntax_template.as_ref().map(|template| DiffSyntaxJob {
            light: githalo::theme::is_light(),
            generation: 0,
            template: template.clone(),
        });
        (
            ParsedPatch {
                context,
                context_busy: Cell::new(None),
                compact: None,
                summary,
                line_index,
                lines,
                longest,
                unified_block_starts,
                unified_block_rows,
                unified_diff_blocks: Rc::new(unified_diff_blocks),
                split_rows,
                split_meta,
                visible_split_rows,
                diff_blocks: Rc::new(diff_blocks),
                visible_diff_blocks: Rc::new(visible_diff_blocks),
                tab_size,
                syntax_template,
                last_split: Cell::new(None),
                h_scroll: SplitHScroll::new(max_cols),
                v_scroll: ListScrollbar::default(),
                selection: DiffSelection::default(),
                syntax: Rc::new(RefCell::new(None)),
                syntax_gen: Rc::new(Cell::new(0)),
            },
            job,
        )
    }
}

// Even a small byte buffer can expand into tens of thousands of split cells.
fn large_patch(text: &str) -> bool {
    text.len() > 96 * 1024 || (text.len() > 2048 && text.match_indices('\n').nth(2048).is_some())
}

#[derive(Default)]
pub(super) struct PatchLoader {
    task: Option<gpui::Task<()>>,
    key: Option<(u64, usize, u8, githalo::i18n::Locale)>,
    ready: Rc<RefCell<Option<PatchData>>>,
}

impl PatchLoader {
    pub(super) fn cancel(&mut self) {
        self.task = None;
        self.key = None;
        self.ready.borrow_mut().take();
    }

    pub(super) fn pending(&self) -> bool {
        self.task.is_some()
    }

    pub(super) fn prepare<T: Send + Sync + ?Sized + 'static>(
        &mut self,
        id: u64,
        owner: &Arc<T>,
        text: fn(&T) -> &str,
        path: Option<&Path>,
        sync: fn(&mut DesktopView, &mut Context<DesktopView>),
        cx: &mut Context<DesktopView>,
    ) -> Option<PatchData> {
        let path = path.map(Path::to_owned);
        self.prepare_with(
            id,
            owner,
            text,
            move |source, tab| PatchData::parse(source, path.as_deref(), tab),
            sync,
            cx,
        )
    }

    fn prepare_with<T: Send + Sync + ?Sized + 'static>(
        &mut self,
        id: u64,
        owner: &Arc<T>,
        text: fn(&T) -> &str,
        parse: impl FnOnce(&str, u8) -> PatchData + Send + 'static,
        sync: fn(&mut DesktopView, &mut Context<DesktopView>),
        cx: &mut Context<DesktopView>,
    ) -> Option<PatchData> {
        let tab = code_style::tab_size();
        let source = text(owner);
        if !large_patch(source) {
            self.cancel();
            return Some(parse(source, tab));
        }
        let key = (
            id,
            Arc::as_ptr(owner) as *const () as usize,
            tab,
            githalo::i18n::current_locale(),
        );
        if self.key == Some(key) {
            let result = self.ready.borrow_mut().take();
            if result.is_some() {
                self.task = None;
                self.key = None;
            }
            return result;
        }
        self.cancel();
        self.key = Some(key);
        let source = owner.clone();
        let ready = Rc::new(RefCell::new(None));
        self.ready = ready.clone();
        let job = cx
            .background_executor()
            .spawn(async move { parse(text(&source), tab) });
        self.task = Some(cx.spawn(async move |view, cx| {
            let data = job.await;
            *ready.borrow_mut() = Some(data);
            let _ = view.update(cx, |view, cx| {
                sync(view, cx);
                cx.notify();
            });
        }));
        None
    }
}

pub(super) struct ParsedPatch {
    context: Option<Box<context::Layout>>,
    context_busy: Cell<Option<usize>>,
    compact: Option<context::Compact>,
    summary: Option<Box<file_change::Summary>>,
    line_index: PatchLineIndex,
    pub(super) lines: Vec<DiffLine>,
    pub(super) longest: Option<usize>,
    /// For Unified view: maps unified line index -> `Some((block_index, kind))` on the first line
    /// of each contiguous diff block (`O(1)` lookup during virtualized rendering).
    pub(super) unified_block_starts: Vec<Option<(usize, DiffBlockKind)>>,
    /// Precomputed unified line indices of every contiguous diff block for O(1) ↑/↓ navigation.
    pub(super) unified_block_rows: Vec<usize>,
    /// 统一视图下每个差异块的行范围，供右侧缩略标尺与点击跳转使用。
    pub(super) unified_diff_blocks: Rc<Vec<DiffBlockMark>>,
    pub(super) split_rows: Vec<SplitDiffRow>,
    pub(super) split_meta: Vec<SplitRowMeta>,
    /// Indices into `split_rows` for read-only split view (omits redundant `@@ -1,... @@` top banner).
    pub(super) visible_split_rows: Vec<usize>,
    pub(super) diff_blocks: Rc<Vec<DiffBlockMark>>,
    /// Precomputed block ranges mapped into `visible_split_rows` indices.
    pub(super) visible_diff_blocks: Rc<Vec<DiffBlockMark>>,
    last_split: Cell<Option<bool>>,
    pub(super) h_scroll: SplitHScroll,
    pub(super) v_scroll: ListScrollbar,
    pub(super) selection: DiffSelection,
    pub(super) tab_size: u8,
    /// Populated asynchronously by a background `DiffSyntaxJob` (supports in-place re-highlighting on theme switch).
    pub(super) syntax: Rc<RefCell<Option<PatchSyntax>>>,
    syntax_gen: Rc<Cell<u64>>,
    syntax_template: Option<Arc<DiffSyntaxTemplate>>,
}

// An old-only row can have a higher number than the following new row.
// Prefix maxima keep first-match semantics across deletions and file boundaries.
// Compute during parsing. Each jump examines at most one chunk.
const LINE_CHUNK: usize = 64;
struct PatchLineIndex {
    // Line numbers restart at each file in a commit preview.
    // Materialize the exact row correspondence only for those patches.
    multi: Option<LayoutRows>,
    split: LineIndex,
    unified: LineIndex,
}
struct LayoutRows {
    unified_to_split: Vec<usize>,
    split_to_unified: Vec<usize>,
}
impl LayoutRows {
    fn new(lines: usize, meta: &[SplitSyntaxRowMeta]) -> Self {
        let mut unified_to_split = vec![usize::MAX; lines];
        let mut split_to_unified = Vec::with_capacity(meta.len());
        for (raw, row) in meta.iter().enumerate() {
            for i in [row.left_unified, row.right_unified].into_iter().flatten() {
                unified_to_split[i] = raw;
            }
            split_to_unified.push(row.right_unified.or(row.left_unified).unwrap_or(0));
        }
        // File headers omitted from the split list follow the next displayed row.
        let mut next = meta.len().saturating_sub(1);
        for row in unified_to_split.iter_mut().rev() {
            if *row == usize::MAX {
                *row = next;
            } else {
                next = *row;
            }
        }
        Self {
            unified_to_split,
            split_to_unified,
        }
    }
}
struct LineIndex(Vec<usize>);
impl LineIndex {
    fn build<T>(rows: &[T], number: fn(&T) -> Option<usize>) -> Self {
        let mut high = 0;
        Self(
            rows.chunks(LINE_CHUNK)
                .map(|chunk| {
                    high = high.max(chunk.iter().filter_map(number).max().unwrap_or(0));
                    high
                })
                .collect(),
        )
    }
    fn find<T>(&self, rows: &[T], target: usize, number: fn(&T) -> Option<usize>) -> Option<usize> {
        let offset = self.0.partition_point(|&n| n < target) * LINE_CHUNK;
        rows.get(offset..)?
            .iter()
            .take(LINE_CHUNK)
            .position(|r| number(r).is_some_and(|n| n >= target))
            .map(|i| offset + i)
    }
}
fn split_number(row: &SplitDiffRow) -> Option<usize> {
    match row {
        SplitDiffRow::Pair { left, right } => right.line_no.or(left.line_no),
        _ => None,
    }
}
fn unified_number(line: &DiffLine) -> Option<usize> {
    line.new.or(line.old)
}

pub(super) fn first_visible_diff_row(scroll: &gpui::UniformListScrollHandle) -> usize {
    // GPUI's last_item_size.item is the viewport, not one row. Both diff
    // renderers use the same fixed code row height, independent of the dock.
    let y = -f32::from(scroll.0.borrow().base_handle.offset().y);
    (y.max(0.) / code_style::row_height_px()) as usize
}

impl ParsedPatch {
    // The history dock switches between two handles and restores its own position.
    // Other views keep a single handle on resize. Preserve a source row, not a
    // numerical offset into a different list, and respect pending jump requests.
    pub(super) fn sync_layout(
        &self,
        scroll: &gpui::UniformListScrollHandle,
        split: bool,
        visible: bool,
    ) {
        let Some(previous) = self.last_split.replace(Some(split)) else {
            return;
        };
        if previous == split || scroll.0.borrow().deferred_scroll_to_item.is_some() {
            return;
        }
        let top = first_visible_diff_row(scroll);
        if let Some(row) = self.map_layout(top, previous, split, visible) {
            scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
        }
    }

    fn map_layout_row(&self, top: usize, from_split: bool, to_split: bool) -> Option<usize> {
        self.map_layout(top, from_split, to_split, true)
    }

    fn map_layout(
        &self,
        top: usize,
        from_split: bool,
        to_split: bool,
        visible: bool,
    ) -> Option<usize> {
        if top == 0 || from_split == to_split {
            return Some(top);
        }
        if let Some(rows) = &self.line_index.multi {
            if from_split {
                let raw = if visible {
                    *self.visible_split_rows.get(top)?
                } else {
                    top
                };
                return rows.split_to_unified.get(raw).copied();
            }
            let raw = *rows.unified_to_split.get(top)?;
            return Some(if visible {
                self.visible_split_rows.partition_point(|&i| i < raw)
            } else {
                raw
            });
        }
        let line = if from_split {
            let raw = if visible {
                *self.visible_split_rows.get(top)?
            } else {
                top
            };
            split_number(self.split_rows.get(raw)?).or_else(|| self.change_line_at(raw, true))
        } else {
            unified_number(self.lines.get(top)?).or_else(|| self.change_line_at(top, false))
        }?;
        self.row_for_new_line(line, to_split, visible)
    }

    pub(super) fn row_for_new_line(
        &self,
        target_line: usize,
        side_by_side: bool,
        use_visible_rows: bool,
    ) -> Option<usize> {
        if target_line == 0 {
            return None;
        }
        if !side_by_side {
            return self
                .line_index
                .unified
                .find(&self.lines, target_line, unified_number)
                .or_else(|| self.lines.len().checked_sub(1));
        }
        let raw = self
            .line_index
            .split
            .find(&self.split_rows, target_line, split_number);
        if use_visible_rows {
            raw.and_then(|r| self.visible_split_rows.binary_search(&r).ok())
                .or_else(|| self.visible_split_rows.len().checked_sub(1))
        } else {
            raw.or_else(|| self.split_rows.len().checked_sub(1))
        }
    }

    /// Prefer the current change or the next one if the viewport begins with a header.
    pub(super) fn change_line_at(&self, top: usize, split: bool) -> Option<usize> {
        let blocks = if split {
            &self.diff_blocks
        } else {
            &self.unified_diff_blocks
        };
        let next = blocks.partition_point(|b| b.end_row < top);
        let block = blocks.get(next).or_else(|| blocks.last())?;
        let row = top.clamp(block.start_row, block.end_row);
        if split {
            split_number(self.split_rows.get(row)?)
        } else {
            unified_number(self.lines.get(row)?)
        }
    }

    /// Deletions, headings, gaps and the left pane have no editable worktree line.
    pub(super) fn worktree_line(&self, side: DiffSelectionSide, row: usize) -> Option<usize> {
        match side {
            DiffSelectionSide::SplitLeft => None,
            DiffSelectionSide::SplitRight => match self.split_rows.get(row)? {
                SplitDiffRow::Pair { right, .. } => right.line_no,
                _ => None,
            },
            DiffSelectionSide::Unified => self.lines.get(row)?.new,
        }
    }

    /// 获取指定侧与行索引对应的显示原文；对对齐占位空行、Hunk 与文件头返回 `None`。
    pub(super) fn text_for_row(&self, side: DiffSelectionSide, row: usize) -> Option<String> {
        match side {
            DiffSelectionSide::SplitLeft => match self.split_rows.get(row)? {
                SplitDiffRow::Pair { left, .. } if left.kind != SplitCellKind::Empty => {
                    Some(left.full_code())
                }
                _ => None,
            },
            DiffSelectionSide::SplitRight => match self.split_rows.get(row)? {
                SplitDiffRow::Pair { right, .. } if right.kind != SplitCellKind::Empty => {
                    Some(right.full_code())
                }
                _ => None,
            },
            DiffSelectionSide::Unified => self
                .lines
                .get(row)
                .filter(|line| {
                    !matches!(
                        line.tone,
                        DiffLineTone::Hunk | DiffLineTone::Meta | DiffLineTone::Subtle
                    )
                })
                .map(|line| line.text.to_string()),
        }
    }

    /// 获取指定侧与行索引对应的纯净代码行内容（Unified 视图会自动剥离 `+`/`-`/` ` 前导符）。
    pub(super) fn code_line_at(&self, side: DiffSelectionSide, row: usize) -> Option<String> {
        match side {
            DiffSelectionSide::SplitLeft | DiffSelectionSide::SplitRight => {
                self.text_for_row(side, row)
            }
            DiffSelectionSide::Unified => self
                .text_for_row(side, row)
                .map(|raw| strip_diff_prefix(&raw)),
        }
    }

    /// 提取当前活跃选区内的纯文本内容（自动过滤对齐占位空行及 Unified 行首差异标记）。
    pub(super) fn selected_text(&self) -> Option<String> {
        let (side, start, end) = self.selection.normalized()?;
        if start == end {
            return None;
        }
        let mut out_lines: Vec<String> = Vec::new();
        match side {
            DiffSelectionSide::SplitLeft | DiffSelectionSide::SplitRight => {
                if start.row == end.row {
                    let text = self.text_for_row(side, start.row)?;
                    let s = clamp_char_boundary(&text, start.byte);
                    let e = clamp_char_boundary(&text, end.byte);
                    if s < e {
                        return Some(text[s..e].to_owned());
                    }
                    return None;
                }
                for row in start.row..=end.row {
                    let Some(text) = self.text_for_row(side, row) else {
                        continue;
                    };
                    let s = if row == start.row {
                        clamp_char_boundary(&text, start.byte)
                    } else {
                        0
                    };
                    let e = if row == end.row {
                        clamp_char_boundary(&text, end.byte)
                    } else {
                        text.len()
                    };
                    if row == start.row {
                        if text.is_empty() || s < e {
                            out_lines.push(text[s..e].to_owned());
                        }
                    } else if row == end.row {
                        if e > 0 {
                            out_lines.push(text[s..e].to_owned());
                        }
                    } else {
                        out_lines.push(text);
                    }
                }
            }
            DiffSelectionSide::Unified => {
                if start.row == end.row {
                    let line = self.lines.get(start.row)?;
                    if matches!(
                        line.tone,
                        DiffLineTone::Hunk | DiffLineTone::Meta | DiffLineTone::Subtle
                    ) {
                        return None;
                    }
                    let raw = line.text.as_ref();
                    let prefix_off = if matches!(
                        line.tone,
                        DiffLineTone::Added | DiffLineTone::Removed | DiffLineTone::Context
                    ) && raw.starts_with(['+', '-', ' '])
                    {
                        1
                    } else {
                        0
                    };
                    let mut s = clamp_char_boundary(raw, start.byte);
                    let e = clamp_char_boundary(raw, end.byte);
                    if s < prefix_off && e > prefix_off {
                        s = prefix_off;
                    }
                    if s < e {
                        return Some(raw[s..e].to_owned());
                    }
                    return None;
                }
                for row in start.row..=end.row {
                    let Some(line) = self.lines.get(row) else {
                        continue;
                    };
                    if matches!(
                        line.tone,
                        DiffLineTone::Hunk | DiffLineTone::Meta | DiffLineTone::Subtle
                    ) {
                        continue;
                    }
                    let raw = line.text.as_ref();
                    let prefix_off = if matches!(
                        line.tone,
                        DiffLineTone::Added | DiffLineTone::Removed | DiffLineTone::Context
                    ) && raw.starts_with(['+', '-', ' '])
                    {
                        1
                    } else {
                        0
                    };
                    let s = if row == start.row {
                        clamp_char_boundary(raw, start.byte).max(prefix_off)
                    } else {
                        prefix_off
                    };
                    let e = if row == end.row {
                        clamp_char_boundary(raw, end.byte)
                    } else {
                        raw.len()
                    };
                    if row == start.row {
                        if raw[prefix_off..].is_empty() || s < e {
                            out_lines.push(raw[s..e].to_owned());
                        }
                    } else if row == end.row {
                        if e > prefix_off {
                            out_lines.push(raw[s..e].to_owned());
                        }
                    } else {
                        out_lines.push(raw[prefix_off..].to_owned());
                    }
                }
            }
        }
        (!out_lines.is_empty()).then(|| out_lines.join("\n"))
    }

    /// 选中指定侧的全部有效代码行（供 `Cmd/Ctrl + A` 或右键全选使用）。
    pub(super) fn select_all_for_side(&self, side: DiffSelectionSide) -> bool {
        let row_count = match side {
            DiffSelectionSide::SplitLeft | DiffSelectionSide::SplitRight => self.split_rows.len(),
            DiffSelectionSide::Unified => self.lines.len(),
        };
        let mut first: Option<usize> = None;
        let mut last: Option<(usize, usize)> = None;
        for row in 0..row_count {
            if let Some(text) = self.text_for_row(side, row) {
                if first.is_none() {
                    first = Some(row);
                }
                last = Some((row, text.len()));
            }
        }
        let (Some(first_row), Some((last_row, last_len))) = (first, last) else {
            return false;
        };
        self.selection.set_range(
            side,
            DiffTextPos {
                row: first_row,
                byte: 0,
            },
            DiffTextPos {
                row: last_row,
                byte: last_len,
            },
        );
        true
    }

    pub(super) fn borrow_syntax(&self) -> Ref<'_, Option<PatchSyntax>> {
        self.syntax.borrow()
    }

    /// Build a fresh background [`DiffSyntaxJob`] for the current theme without rebuilding the patch
    /// or losing scroll offset / hunk selections.
    pub(super) fn prepare_rehighlight(&self) -> Option<DiffSyntaxJob> {
        let template = self.syntax_template.clone()?;
        let next_gen = self.syntax_gen.get().wrapping_add(1);
        self.syntax_gen.set(next_gen);
        Some(DiffSyntaxJob {
            light: githalo::theme::is_light(),
            generation: next_gen,
            template,
        })
    }

    #[cfg(test)]
    pub(super) fn unified_syntax_cloned(&self, index: usize) -> Vec<SyntaxSpan> {
        self.syntax
            .borrow()
            .as_ref()
            .map(|s| s.unified_at(index).to_vec())
            .unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn split_syntax_cloned(&self, row_idx: usize) -> (Vec<SyntaxSpan>, Vec<SyntaxSpan>) {
        self.syntax
            .borrow()
            .as_ref()
            .map(|s| {
                let (l, r) = s.split_at(row_idx);
                (l.to_vec(), r.to_vec())
            })
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DiffLineTone {
    Hunk,
    Removed,
    Added,
    Context,
    Subtle,
    Meta,
}

impl DiffLineTone {
    fn colors(self) -> (u32, u32) {
        let t = theme();
        match self {
            Self::Hunk => (t.link, t.diff_hunk_bg),
            Self::Removed => (t.diff_removed_fg, t.diff_removed_bg),
            Self::Added => (t.diff_added_fg, t.diff_added_bg),
            Self::Context => (t.text, t.panel),
            Self::Subtle => (t.subtle, t.panel),
            Self::Meta => (t.muted, t.panel),
        }
    }
}

pub(super) struct DiffLine {
    old: Option<usize>,
    new: Option<usize>,
    pub(super) text: SharedString,
    pub(super) tab_ranges: Vec<Range<usize>>,
    tone: DiffLineTone,
    omitted_target_line: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SplitCellKind {
    Context,
    Removed,
    Added,
    Empty,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SplitCell {
    pub(super) line_no: Option<usize>,
    pub(super) kind: SplitCellKind,
    pub(super) prefix: SharedString,
    pub(super) changed: SharedString,
    pub(super) suffix: SharedString,
    pub(super) tab_ranges: Vec<Range<usize>>,
}

impl SplitCell {
    fn empty() -> Self {
        Self {
            line_no: None,
            kind: SplitCellKind::Empty,
            prefix: SharedString::default(),
            changed: SharedString::default(),
            suffix: SharedString::default(),
            tab_ranges: Vec::new(),
        }
    }

    fn plain(
        line_no: Option<usize>,
        kind: SplitCellKind,
        text: String,
        tab_ranges: Vec<Range<usize>>,
    ) -> Self {
        Self {
            line_no,
            kind,
            prefix: text.into(),
            changed: SharedString::default(),
            suffix: SharedString::default(),
            tab_ranges,
        }
    }

    fn highlighted(
        line_no: Option<usize>,
        kind: SplitCellKind,
        prefix: String,
        changed: String,
        suffix: String,
        tab_ranges: Vec<Range<usize>>,
    ) -> Self {
        Self {
            line_no,
            kind,
            prefix: prefix.into(),
            changed: changed.into(),
            suffix: suffix.into(),
            tab_ranges,
        }
    }

    fn full_code(&self) -> String {
        let mut s =
            String::with_capacity(self.prefix.len() + self.changed.len() + self.suffix.len());
        s.push_str(&self.prefix);
        s.push_str(&self.changed);
        s.push_str(&self.suffix);
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn render_code_pane(
        &self,
        block_kind: Option<DiffBlockKind>,
        meta: Option<&SplitRowMeta>,
        scroll_x: f32,
        syntax: &[SyntaxSpan],
        row_idx: usize,
        side: DiffSelectionSide,
        selection: Option<&DiffSelection>,
    ) -> Div {
        let t = theme();
        let is_first = meta.is_some_and(|m| m.is_first);
        let (bg, highlight_bg, empty_anchor_color) = match self.kind {
            SplitCellKind::Context => (t.panel, t.panel, None),
            SplitCellKind::Empty => {
                let anchor = if is_first {
                    match block_kind {
                        Some(DiffBlockKind::Added) => Some(t.diff_added_border),
                        Some(DiffBlockKind::Removed) => Some(t.diff_removed_border),
                        Some(DiffBlockKind::Modified) => Some(t.diff_modified_border),
                        None => None,
                    }
                } else {
                    None
                };
                (t.diff_empty_bg, t.diff_empty_bg, anchor)
            }
            SplitCellKind::Removed => match block_kind {
                Some(DiffBlockKind::Modified) => {
                    (t.diff_modified_bg, t.diff_modified_word_bg, None)
                }
                _ => (t.diff_removed_bg, t.diff_removed_word_bg, None),
            },
            SplitCellKind::Added => match block_kind {
                Some(DiffBlockKind::Modified) => {
                    (t.diff_modified_bg, t.diff_modified_word_bg, None)
                }
                _ => (t.diff_added_bg, t.diff_added_word_bg, None),
            },
        };
        let fg = t.text;
        let full = self.full_code();
        let text_len = full.len();
        let (sel_range, in_empty_line_sel) = if self.kind != SplitCellKind::Empty {
            selection
                .map(|sel| sel.row_selection_range(side, row_idx, text_len))
                .unwrap_or((None, false))
        } else {
            (None, false)
        };
        let mut code = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .ml(px(-scroll_x))
            .whitespace_nowrap()
            .text_color(rgb(fg));
        let show_ws = code_style::show_whitespace();
        let ws_text = (show_ws && self.kind != SplitCellKind::Empty && !full.is_empty())
            .then(|| SharedString::from(full.clone()));
        let mut tracked_layout: Option<TextLayout> = None;
        if self.kind != SplitCellKind::Empty && !full.is_empty() {
            let changed_range = (!self.changed.is_empty())
                .then_some(self.prefix.len()..self.prefix.len() + self.changed.len());
            let styled = if !syntax.is_empty() || changed_range.is_some() || sel_range.is_some() {
                let highlights = merge_diff_highlights(
                    &full,
                    syntax,
                    changed_range,
                    sel_range,
                    highlight_bg,
                    fg,
                );
                StyledText::new(full).with_highlights(highlights)
            } else {
                StyledText::new(full)
            };
            tracked_layout = Some(styled.layout().clone());
            code = code.child(styled);
        } else if in_empty_line_sel {
            code = code.child(
                div()
                    .w(px(6.))
                    .h(px((code_style::row_height_px() * 0.82).round()))
                    .rounded(px(2.))
                    .bg(rgb(t.editor_selection_bg)),
            );
        }

        let reg_selection = (self.kind != SplitCellKind::Empty)
            .then_some(selection)
            .flatten()
            .cloned();
        let ws_tab_ranges = ws_text.as_ref().map(|_| self.tab_ranges.clone());
        let pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .relative()
            .flex()
            .items_center()
            .px(px(10.))
            .bg(rgb(bg))
            .when(self.kind != SplitCellKind::Empty, |cell| {
                cell.cursor(CursorStyle::IBeam)
            })
            .when(self.kind == SplitCellKind::Empty, |cell| {
                cell.child(empty_hatch_overlay())
            })
            .when_some(empty_anchor_color, |cell, col| {
                cell.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(1.5))
                        .bg(rgb(col)),
                )
            })
            .child(code);
        if reg_selection.is_some() || (ws_text.is_some() && tracked_layout.is_some()) {
            pane.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if let Some(ref sel) = reg_selection {
                            sel.push_visible_row(VisibleDiffTextRow {
                                row: row_idx,
                                side,
                                pane_bounds: bounds,
                                layout: tracked_layout.clone(),
                                text_len,
                            });
                        }
                        if let (Some(text), Some(tabs), Some(layout)) =
                            (&ws_text, &ws_tab_ranges, &tracked_layout)
                        {
                            let mid_y = bounds.center().y;
                            let scan_start = layout
                                .index_for_position(point(bounds.left() - px(16.), mid_y))
                                .unwrap_or_else(|e| e)
                                .min(text.len());
                            let scan_end = layout
                                .index_for_position(point(bounds.right() + px(16.), mid_y))
                                .unwrap_or_else(|e| e)
                                .min(text.len());
                            paint_whitespace_markers(
                                window,
                                bounds,
                                bounds.size.height,
                                text.as_ref(),
                                0,
                                tabs,
                                scan_start,
                                scan_end,
                                |byte| {
                                    layout
                                        .position_for_index(byte)
                                        .map(|p| point(p.x, bounds.top()))
                                },
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        } else {
            pane
        }
    }

    fn gutter_colors(&self, block_kind: Option<DiffBlockKind>) -> (u32, u32) {
        let t = theme();
        match self.kind {
            SplitCellKind::Context | SplitCellKind::Empty => (t.diff_gutter_bg, t.subtle),
            SplitCellKind::Removed => match block_kind {
                Some(DiffBlockKind::Modified) => (t.diff_modified_gutter_bg, t.muted),
                _ => (t.diff_removed_gutter_bg, t.muted),
            },
            SplitCellKind::Added => match block_kind {
                Some(DiffBlockKind::Modified) => (t.diff_modified_gutter_bg, t.muted),
                _ => (t.diff_added_gutter_bg, t.muted),
            },
        }
    }
}

/// 空缺对齐单元格的 45° 柔和斜线底纹（单次 `paint_path` 绘制，视口内零分配卡顿）。
fn empty_hatch_overlay() -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 1.0 || h <= 1.0 {
                return;
            }
            let hatch_rgba = ((theme().border & 0x00ff_ffff) << 8) | 0x6b;
            let mut stroke = PathBuilder::stroke(px(1.0));
            let step = 10.0;
            let mut x = 0.0;
            while x <= w + h {
                stroke.move_to(point(bounds.left() + px(x - h), bounds.bottom()));
                stroke.line_to(point(bounds.left() + px(x), bounds.top()));
                x += step;
            }
            if let Ok(path) = stroke.build() {
                window.paint_path(path, rgba(hatch_rgba));
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
}

/// Smooth ease-in-out S-curve inverse: maps normalized vertical progress `u` in `[0, 1]`
/// to horizontal progress `s` in `[0, 1]` so multi-row divider polygons connect seamlessly.
fn s_curve_x(u: f32) -> f32 {
    let clamped = (1.0 - 2.0 * u.clamp(0.0, 1.0)).clamp(-1.0, 1.0);
    clamped.acos() / std::f32::consts::PI
}

fn center_connector_canvas(
    left_kind: SplitCellKind,
    right_kind: SplitCellKind,
    meta: Option<&SplitRowMeta>,
) -> impl IntoElement {
    let block_kind = meta.and_then(|m| m.block_kind);
    let offset = meta.map_or(0, |m| m.block_offset);
    let left_len = meta.map_or(0, |m| m.left_len);
    let right_len = meta.map_or(0, |m| m.right_len);
    let is_first = meta.is_some_and(|m| m.is_first);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let t = theme();
            let Some(kind) = block_kind else {
                return;
            };
            let x0 = f32::from(bounds.left());
            let x1 = f32::from(bounds.right());
            let y0 = f32::from(bounds.top());
            let y1 = f32::from(bounds.bottom());
            let width = (x1 - x0).max(1.);
            let height = (y1 - y0).max(1.);

            let (fill_hex, border_hex) = match kind {
                DiffBlockKind::Modified => (t.diff_modified_bg, t.diff_modified_border),
                DiffBlockKind::Added => (t.diff_added_bg, t.diff_added_border),
                DiffBlockKind::Removed => (t.diff_removed_bg, t.diff_removed_border),
            };
            let fill_color: Hsla = rgb(fill_hex).into();
            let border_color: Hsla = rgb(border_hex).into();

            match (
                left_kind != SplitCellKind::Empty,
                right_kind != SplitCellKind::Empty,
            ) {
                (true, true) => {
                    window.paint_quad(fill(bounds, fill_color));
                }
                (false, true) => {
                    // Unified curve from `(x0, left_len)` to `(x1, right_len)` with zero step seam,
                    // handling both pure insertions (`left_len == 0`) and asymmetric modified blocks (`right_len > left_len`).
                    let span = right_len.saturating_sub(left_len).max(1) as f32;
                    let rel = offset.saturating_sub(left_len) as f32;
                    let u0 = (rel / span).clamp(0.0, 1.0);
                    let u1 = ((rel + 1.0) / span).clamp(0.0, 1.0);
                    const STEPS: usize = 6;
                    let mut poly = PathBuilder::fill();
                    let first_x = x0 + width * s_curve_x(u0);
                    poly.move_to(point(px(first_x), px(y0)));
                    for step in 1..=STEPS {
                        let frac = step as f32 / STEPS as f32;
                        let u = u0 + (u1 - u0) * frac;
                        let y = y0 + height * frac;
                        let x = x0 + width * s_curve_x(u);
                        poly.line_to(point(px(x), px(y)));
                    }
                    poly.line_to(point(px(x1), px(y1)));
                    poly.line_to(point(px(x1), px(y0)));
                    poly.close();
                    if let Ok(path) = poly.build() {
                        window.paint_path(path, fill_color);
                    }
                    if is_first && left_len == 0 {
                        window.paint_quad(fill(
                            Bounds::new(point(px(x0), px(y0)), size(px(width), px(1.5))),
                            border_color,
                        ));
                    }
                }
                (true, false) => {
                    // Mirrored seamless curve from `(x0, left_len)` to `(x1, right_len)`.
                    let span = left_len.saturating_sub(right_len).max(1) as f32;
                    let rel = offset.saturating_sub(right_len) as f32;
                    let u0 = (rel / span).clamp(0.0, 1.0);
                    let u1 = ((rel + 1.0) / span).clamp(0.0, 1.0);
                    const STEPS: usize = 6;
                    let mut poly = PathBuilder::fill();
                    poly.move_to(point(px(x0), px(y0)));
                    poly.line_to(point(px(x0), px(y1)));
                    for step in (0..=STEPS).rev() {
                        let frac = step as f32 / STEPS as f32;
                        let u = u0 + (u1 - u0) * frac;
                        let y = y0 + height * frac;
                        let x = x1 - width * s_curve_x(u);
                        poly.line_to(point(px(x), px(y)));
                    }
                    poly.close();
                    if let Ok(path) = poly.build() {
                        window.paint_path(path, fill_color);
                    }
                    if is_first && right_len == 0 {
                        window.paint_quad(fill(
                            Bounds::new(point(px(x0), px(y0)), size(px(width), px(1.5))),
                            border_color,
                        ));
                    }
                }
                (false, false) => {}
            }
        },
    )
    .w(px(22.))
    .h_full()
    .flex_shrink_0()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum SplitDiffRow {
    Banner {
        text: SharedString,
        tone: DiffLineTone,
        hunk_order: Option<usize>,
    },
    Pair {
        left: SplitCell,
        right: SplitCell,
    },
}

impl SplitDiffRow {
    #[allow(dead_code)]
    pub(super) fn row(&self) -> Div {
        self.render_modern(None, 0.0, &[], &[])
    }

    pub(super) fn render_modern(
        &self,
        meta: Option<&SplitRowMeta>,
        scroll_x: f32,
        left_syntax: &[SyntaxSpan],
        right_syntax: &[SyntaxSpan],
    ) -> Div {
        self.render_modern_with_actions(meta, scroll_x, left_syntax, right_syntax, None, 0, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_modern_with_actions(
        &self,
        meta: Option<&SplitRowMeta>,
        scroll_x: f32,
        left_syntax: &[SyntaxSpan],
        right_syntax: &[SyntaxSpan],
        actions: Option<&DiffBlockActions>,
        row_idx: usize,
        selection: Option<&DiffSelection>,
    ) -> Div {
        self.render_modern_full(
            meta,
            scroll_x,
            left_syntax,
            right_syntax,
            actions,
            None,
            row_idx,
            selection,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_modern_full(
        &self,
        meta: Option<&SplitRowMeta>,
        scroll_x: f32,
        left_syntax: &[SyntaxSpan],
        right_syntax: &[SyntaxSpan],
        actions: Option<&DiffBlockActions>,
        on_expand_omitted: Option<&ExpandOmittedFn>,
        row_idx: usize,
        selection: Option<&DiffSelection>,
    ) -> Div {
        // CRITICAL: Every item in GPUI's `uniform_list` MUST share the exact same fixed row height (`row_h`),
        // because `uniform_list` measures item 0 to compute stride for all rows.
        let row_h = code_style::row_height_px();
        let font_sz = code_style::font_size_px();
        let num_w = code_style::diff_gutter_num_width_px();
        let num_sz = code_style::diff_gutter_font_size_px();
        let base = div()
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .h(px(row_h))
            .overflow_hidden()
            .font_family(code_font())
            .text_size(px(font_sz))
            .line_height(px(row_h))
            .whitespace_nowrap();
        match self {
            Self::Banner {
                text,
                tone,
                hunk_order,
            } => {
                if let Some(order) = *hunk_order {
                    let hint = meta
                        .and_then(|m| m.omitted_hint.as_ref())
                        .cloned()
                        .unwrap_or_else(|| text.clone());
                    let target_line = meta.and_then(|m| m.omitted_target_line);
                    let display = if hint.is_empty() {
                        SharedString::from(tr!(LOG_START_FILE))
                    } else {
                        hint
                    };
                    let t = theme();
                    let pill_el: AnyElement = if let (Some(line), Some(cb)) =
                        (target_line, on_expand_omitted.cloned())
                    {
                        div()
                            .id(("omitted-expand", order))
                            .role(Role::Button)
                            .tab_index(0)
                            .cursor_pointer()
                            .tooltip(tooltip(
                                tr!(COMMON_CLICK_VIEW_FULL_FILE_COMPARISON_FULLSCREEN).to_owned(),
                            ))
                            .flex_shrink_0()
                            .max_w(px(460.))
                            .overflow_hidden()
                            .px(px(8.))
                            .rounded(px(999.))
                            .bg(rgb(t.card))
                            .border_1()
                            .border_color(rgb(t.border_strong))
                            .text_size(px(10.5))
                            .text_color(rgb(t.muted))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .hover(move |s| {
                                s.bg(rgb(t.brand_bg))
                                    .border_color(rgb(t.brand_border))
                                    .text_color(rgb(t.brand_text))
                            })
                            .child(icon_sized(Icon::Maximize, t.brand_text, 10.5))
                            .child(elide(display))
                            .on_click(move |_, window, cx| cb(line, window, cx))
                            .into_any_element()
                    } else {
                        div()
                            .flex_shrink_0()
                            .max_w(px(420.))
                            .overflow_hidden()
                            .px(px(8.))
                            .rounded(px(999.))
                            .bg(rgb(t.card))
                            .border_1()
                            .border_color(rgb(t.border))
                            .text_size(px(10.5))
                            .text_color(rgb(t.muted))
                            .child(elide(display))
                            .into_any_element()
                    };
                    return div()
                        .flex()
                        .items_center()
                        .w_full()
                        .min_w_0()
                        .h(px(row_h))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .px(px(12.))
                        .gap(px(10.))
                        .bg(rgb(t.diff_hunk_bg))
                        .child(div().flex_1().h(px(1.)).bg(rgb(t.border)))
                        .child(pill_el)
                        .child(div().flex_1().h(px(1.)).bg(rgb(t.border)));
                }
                let (color, background) = tone.colors();
                base.px(px(12.))
                    .bg(rgb(background))
                    .text_color(rgb(color))
                    .overflow_hidden()
                    .child(elide(text.clone()))
            }
            Self::Pair { left, right } => {
                let block_kind = meta.and_then(|m| m.block_kind);
                let block_index = meta.and_then(|m| m.block_index);
                let (left_g_bg, left_g_fg) = left.gutter_colors(block_kind);
                let (right_g_bg, right_g_fg) = right.gutter_colors(block_kind);
                let is_first = meta.is_some_and(|m| m.is_first);
                let left_anchor = (left.kind == SplitCellKind::Empty && is_first)
                    .then(|| block_border_color(block_kind))
                    .flatten();
                let right_anchor = (right.kind == SplitCellKind::Empty && is_first)
                    .then(|| block_border_color(block_kind))
                    .flatten();

                let cols = actions.map_or(SplitActionColumns::NONE, DiffBlockActions::columns);
                let center_w = cols.center_width();

                let left_action_slot = if cols.left_to_right {
                    let act = actions.unwrap();
                    let btn = if is_first
                        && let Some(b_idx) = block_index
                        && let Some(kind) = block_kind
                        && let Some(cb) = act.left_to_right.clone()
                    {
                        Some(diff_block_action_button(
                            (act.id_prefix, b_idx * 2),
                            act.left_icon,
                            act.left_tone,
                            kind,
                            (act.left_tooltip)(kind),
                            act.disabled,
                            b_idx,
                            cb,
                        ))
                    } else {
                        None
                    };
                    Some(
                        div()
                            .w(px(SPLIT_ACTION_COL_W))
                            .h_full()
                            .relative()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_l_1()
                            .border_color(rgb(theme().border))
                            .bg(rgb(theme().diff_gutter_bg))
                            .children(btn),
                    )
                } else {
                    None
                };

                let right_action_slot = if cols.right_to_left {
                    let act = actions.unwrap();
                    let btn = if is_first
                        && let Some(b_idx) = block_index
                        && let Some(kind) = block_kind
                        && let Some(cb) = act.right_to_left.clone()
                    {
                        Some(diff_block_action_button(
                            (act.id_prefix, b_idx * 2 + 1),
                            act.right_icon,
                            act.right_tone,
                            kind,
                            (act.right_tooltip)(kind),
                            act.disabled,
                            b_idx,
                            cb,
                        ))
                    } else {
                        None
                    };
                    Some(
                        div()
                            .w(px(SPLIT_ACTION_COL_W))
                            .h_full()
                            .relative()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_r_1()
                            .border_color(rgb(theme().border))
                            .bg(rgb(theme().diff_gutter_bg))
                            .children(btn),
                    )
                } else {
                    None
                };

                base.child(left.render_code_pane(
                    block_kind,
                    meta,
                    scroll_x,
                    left_syntax,
                    row_idx,
                    DiffSelectionSide::SplitLeft,
                    selection,
                ))
                .child(
                    div()
                        .w(px(center_w))
                        .h_full()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .bg(rgb(theme().diff_gutter_bg))
                        .children(left_action_slot)
                        .child(
                            div()
                                .w(px(num_w))
                                .h_full()
                                .relative()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_end()
                                .pr(px(6.))
                                .bg(rgb(left_g_bg))
                                .text_size(px(num_sz))
                                .text_color(rgb(left_g_fg))
                                .when_some(left_anchor, |g, col| {
                                    g.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .right_0()
                                            .h(px(1.5))
                                            .bg(rgb(col)),
                                    )
                                })
                                .child(left.line_no.map_or_else(String::new, |n| n.to_string())),
                        )
                        .child(center_connector_canvas(left.kind, right.kind, meta))
                        .child(
                            div()
                                .w(px(num_w))
                                .h_full()
                                .relative()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_end()
                                .pr(px(6.))
                                .bg(rgb(right_g_bg))
                                .text_size(px(num_sz))
                                .text_color(rgb(right_g_fg))
                                .when_some(right_anchor, |g, col| {
                                    g.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .right_0()
                                            .h(px(1.5))
                                            .bg(rgb(col)),
                                    )
                                })
                                .child(right.line_no.map_or_else(String::new, |n| n.to_string())),
                        )
                        .children(right_action_slot),
                )
                .child(right.render_code_pane(
                    block_kind,
                    meta,
                    scroll_x,
                    right_syntax,
                    row_idx,
                    DiffSelectionSide::SplitRight,
                    selection,
                ))
            }
        }
    }
}

fn block_border_color(kind: Option<DiffBlockKind>) -> Option<u32> {
    let t = theme();
    match kind {
        Some(DiffBlockKind::Modified) => Some(t.diff_modified_border),
        Some(DiffBlockKind::Added) => Some(t.diff_added_border),
        Some(DiffBlockKind::Removed) => Some(t.diff_removed_border),
        None => None,
    }
}

pub(super) fn split_column_header_with_center(
    left_label: &str,
    right_label: &str,
    h_scroll: Option<&SplitHScroll>,
    center_w: f32,
) -> Div {
    let measure = h_scroll.cloned();
    div()
        .h(rems(1.625))
        .flex_shrink_0()
        .w_full()
        .relative()
        .flex()
        .items_center()
        .bg(rgb(theme().sidebar_bg))
        .border_b_1()
        .border_color(rgb(theme().border))
        .text_size(rems(0.73))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme().muted))
        .when_some(measure, |bar, hs| {
            bar.child(
                canvas(
                    move |bounds, window, _| {
                        let pane_w =
                            ((f32::from(bounds.size.width) - center_w - DIFF_VSCROLL_WIDTH) * 0.5)
                                .max(80.0);
                        let prev_max = hs.max_scroll();
                        hs.set_pane_width(pane_w);
                        if (prev_max > 0.5) != (hs.max_scroll() > 0.5) {
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(5.))
                .child(elide(left_label.to_owned()).font_family(mono_font())),
        )
        .child(
            div()
                .w(px(center_w))
                .h_full()
                .flex_shrink_0()
                .bg(rgb(theme().sidebar_bg)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(5.))
                .child(elide(right_label.to_owned()).font_family(mono_font())),
        )
        .child(
            div()
                .w(px(DIFF_VSCROLL_WIDTH))
                .h_full()
                .flex_shrink_0()
                .bg(rgb(theme().sidebar_bg)),
        )
}

pub(super) fn split_horizontal_scrollbar_with_center(
    h_scroll: &SplitHScroll,
    center_w: f32,
) -> Option<Div> {
    let (offset_x, max_scroll, content_w) = h_scroll.metrics();
    if max_scroll <= 0.5 {
        return None;
    }
    let ratio = ((content_w - max_scroll) / content_w).clamp(0.08, 1.0);
    let progress = (offset_x / max_scroll).clamp(0.0, 1.0);

    let make_track = |id: &'static str, hs: SplitHScroll| {
        let track_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>> =
            Rc::new(std::cell::Cell::new(None));
        let paint_bounds = track_bounds.clone();
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .h_full()
            .px(px(6.))
            .flex()
            .items_center()
            .child(
                canvas(
                    move |bounds, _, _| {
                        paint_bounds.set(Some(bounds));
                    },
                    move |bounds, _, window, _| {
                        let track_w = f32::from(bounds.size.width).max(1.0);
                        let thumb_w = (ratio * track_w).clamp(32.0_f32.min(track_w), track_w);
                        let travel = (track_w - thumb_w).max(0.0);
                        let x = f32::from(bounds.left()) + progress * travel;
                        let y = f32::from(bounds.top())
                            + (f32::from(bounds.size.height) - 6.0).max(0.0) * 0.5;
                        window.paint_quad(
                            fill(
                                Bounds::new(point(px(x), px(y)), size(px(thumb_w), px(6.0))),
                                rgba(theme().scrollbar_thumb_rgba),
                            )
                            .corner_radii(gpui::Corners::all(px(3.0))),
                        );
                    },
                )
                .size_full(),
            )
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                if let Some(bounds) = track_bounds.get()
                    && hs.begin_drag(
                        f32::from(event.position.x),
                        f32::from(bounds.left()),
                        f32::from(bounds.size.width),
                    )
                {
                    window.refresh();
                }
            })
    };

    Some(
        div()
            .h(px(12.))
            .flex_shrink_0()
            .w_full()
            .flex()
            .items_center()
            .bg(rgb(theme().panel))
            .border_t_1()
            .border_color(rgb(theme().border))
            .child(make_track("split-hscroll-left", h_scroll.clone()))
            .child(div().w(px(center_w)).h_full().flex_shrink_0())
            .child(make_track("split-hscroll-right", h_scroll.clone()))
            .child(div().w(px(DIFF_VSCROLL_WIDTH)).h_full().flex_shrink_0()),
    )
}

pub(super) fn attach_split_hscroll_handlers(container: Div, h_scroll: SplitHScroll) -> Div {
    let wheel_hs = h_scroll.clone();
    let move_hs = h_scroll.clone();
    let up_hs = h_scroll.clone();
    let up_out_hs = h_scroll;
    container
        .relative()
        .child(
            // Register a Capture-phase ScrollWheel listener over the entire split diff container so
            // `Shift + wheel` and horizontal trackpad swipes are consumed BEFORE `uniform_list` can
            // vertically scroll the same event.
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let wheel_hs = wheel_hs.clone();
                    window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture || !bounds.contains(&event.position) {
                            return;
                        }
                        let delta = event.delta.pixel_delta(px(22.));
                        if event.modifiers.shift {
                            let dx = if delta.x != px(0.) {
                                f32::from(delta.x)
                            } else {
                                f32::from(delta.y)
                            };
                            if dx != 0.0 && wheel_hs.scroll_by(-dx) {
                                window.refresh();
                            }
                            cx.stop_propagation();
                        } else if delta.x != px(0.) && delta.x.abs() > delta.y.abs() {
                            if wheel_hs.scroll_by(-f32::from(delta.x)) {
                                window.refresh();
                            }
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_move(move |event: &gpui::MouseMoveEvent, window, _| {
            if move_hs.update_drag(f32::from(event.position.x)) {
                window.refresh();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, _, _| {
            up_hs.end_drag();
        })
        .on_mouse_up_out(MouseButton::Left, move |_, _, _| {
            up_out_hs.end_drag();
        })
}

pub(super) fn diff_overview_ruler(
    patch: &ParsedPatch,
    scroll: gpui::UniformListScrollHandle,
    mode: DiffRulerMode,
) -> impl IntoElement {
    let total_rows = match mode {
        DiffRulerMode::SplitVisible => patch.visible_split_rows.len().max(1),
        DiffRulerMode::SplitAll => patch.split_rows.len().max(1),
        DiffRulerMode::Unified => patch.lines.len().max(1),
    };
    let visible_blocks = match mode {
        DiffRulerMode::SplitVisible => patch.visible_diff_blocks.clone(),
        DiffRulerMode::SplitAll => patch.diff_blocks.clone(),
        DiffRulerMode::Unified => patch.unified_diff_blocks.clone(),
    };
    let click_blocks = visible_blocks.clone();
    patch.v_scroll.render(
        div()
            .id("diff-overview-ruler")
            .w(px(DIFF_VSCROLL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(theme().panel))
            .border_l_1()
            .border_color(rgb(theme().border)),
        scroll,
        move |bounds, window| {
            let t = theme();
            let track_h = f32::from(bounds.size.height).max(1.);
            let total = total_rows as f32;
            if track_h <= 0.0 {
                return;
            }
            let mut blocks = visible_blocks.as_slice();
            while let Some((block, rest)) = blocks.split_first() {
                blocks = rest;
                let y_start = (block.start_row as f32 / total) * track_h;
                let y_end = ((block.end_row + 1) as f32 / total) * track_h;
                if blocks.len() > track_h as usize && track_h > 0. {
                    let next = ((y_start.floor() + 1.) * total / track_h).ceil() as usize;
                    let n = blocks.partition_point(|b| b.end_row < next);
                    blocks = &blocks[n..];
                }
                let bar_h = (y_end - y_start).max(3.5);
                let color = match block.kind {
                    DiffBlockKind::Modified => t.diff_ruler_modified,
                    DiffBlockKind::Added => t.diff_ruler_added,
                    DiffBlockKind::Removed => t.diff_ruler_removed,
                };
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left() + px(2.), bounds.top() + px(y_start)),
                        size((bounds.size.width - px(4.)).max(px(4.)), px(bar_h)),
                    ),
                    rgb(color),
                ));
            }
        },
        move |rel| {
            let rows = total_rows;
            let target_row = ((rel * rows as f32) as usize).min(rows.saturating_sub(1));
            let next = click_blocks.partition_point(|b| b.end_row < target_row);
            click_blocks[next.saturating_sub(1)..(next + 1).min(click_blocks.len())]
                .iter()
                .min_by_key(|b| {
                    if target_row >= b.start_row && target_row <= b.end_row {
                        0
                    } else if target_row < b.start_row {
                        b.start_row - target_row
                    } else {
                        target_row - b.end_row
                    }
                })
                .filter(|b| target_row.abs_diff(b.start_row) <= 4)
                .map(|b| (b.start_row as f32 + 0.5) / rows as f32)
        },
    )
}

/// 为虚拟化 Diff 列表接入鼠标划选（含分侧隔离、双击选词、三击选行、Shift 扩展、边缘自动滚屏及右键复制菜单）。
pub(super) fn attach_diff_selection_handlers(
    list_wrap: Div,
    patch: Rc<ParsedPatch>,
    scroll: gpui::UniformListScrollHandle,
    host: Option<DiffSelectionHost>,
    is_split: bool,
) -> Div {
    let begin_sel = patch.selection.clone();
    let event_patch = patch;
    let event_scroll = scroll;
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, _, _| {
                    begin_sel.begin_paint_frame(bounds);
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(list_wrap)
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox: Hitbox, window, _| {
                    let down_patch = event_patch.clone();
                    let down_host = host.clone();
                    let down_hitbox = hitbox.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble
                            || !bounds.contains(&event.position)
                            || !down_hitbox.is_hovered(window)
                        {
                            return;
                        }
                        match event.button {
                            MouseButton::Left => {
                                if let Some((side, pos)) =
                                    down_patch.selection.hit_test(event.position, None)
                                {
                                    if let Some(h) = &down_host {
                                        (h.on_activate)(&down_patch, window, cx);
                                    }
                                    down_patch.selection.apply_mouse_down(
                                        &down_patch,
                                        side,
                                        pos,
                                        event.click_count,
                                        event.modifiers.shift,
                                    );
                                    window.refresh();
                                    cx.stop_propagation();
                                } else if down_patch.selection.clear() {
                                    window.refresh();
                                }
                            }
                            MouseButton::Right => {
                                let hit = down_patch.selection.hit_test(event.position, None);
                                let fallback_side = if is_split {
                                    if event.position.x <= bounds.center().x {
                                        DiffSelectionSide::SplitLeft
                                    } else {
                                        DiffSelectionSide::SplitRight
                                    }
                                } else {
                                    DiffSelectionSide::Unified
                                };
                                let (side, clicked_row) = match hit {
                                    Some((s, pos)) => (s, Some(pos.row)),
                                    None => (fallback_side, None),
                                };
                                if let Some(h) = &down_host {
                                    (h.on_activate)(&down_patch, window, cx);
                                    (h.on_context_menu)(
                                        down_patch.clone(),
                                        side,
                                        clicked_row,
                                        event.position,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                } else if let Some((s, pos)) = hit
                                    && !down_patch.selection.contains_hit(s, pos)
                                {
                                    down_patch.selection.clear();
                                    window.refresh();
                                }
                            }
                            _ => {}
                        }
                    });

                    let move_patch = event_patch.clone();
                    let move_scroll = event_scroll.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || !move_patch.selection.is_dragging() {
                            return;
                        }
                        if event.pressed_button != Some(MouseButton::Left) {
                            move_patch.selection.end_drag();
                            return;
                        }
                        let mut changed = false;
                        if let Some(list_bounds) = move_patch.selection.list_bounds() {
                            let track_h = f32::from(list_bounds.size.height).max(1.0);
                            let (cur_y, max_y, _, _) = read_vscroll_metrics(&move_scroll, track_h);
                            if max_y > 0.5 {
                                if event.position.y < list_bounds.top() {
                                    let delta = (f32::from(list_bounds.top() - event.position.y)
                                        * 0.4)
                                        .clamp(8.0, 36.0);
                                    changed |=
                                        ListScrollbar::apply_scroll_y(&move_scroll, cur_y - delta);
                                } else if event.position.y > list_bounds.bottom() {
                                    let delta =
                                        (f32::from(event.position.y - list_bounds.bottom()) * 0.4)
                                            .clamp(8.0, 36.0);
                                    changed |=
                                        ListScrollbar::apply_scroll_y(&move_scroll, cur_y + delta);
                                }
                            }
                        }
                        if let Some(active_side) = move_patch.selection.active_side()
                            && let Some((_, pos)) = move_patch
                                .selection
                                .hit_test(event.position, Some(active_side))
                        {
                            changed |= move_patch.selection.apply_mouse_drag(&move_patch, pos);
                        }
                        if changed {
                            window.refresh();
                        }
                        cx.stop_propagation();
                    });

                    let up_patch = event_patch.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            up_patch.selection.end_drag();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_patch_view_with_options(
    list_id: &'static str,
    patch: Rc<ParsedPatch>,
    side_by_side: bool,
    scroll: &gpui::UniformListScrollHandle,
    left_label: &str,
    right_label: &str,
    actions: Option<DiffBlockActions>,
    on_expand_omitted: Option<ExpandOmittedFn>,
    selection_host: Option<DiffSelectionHost>,
) -> AnyElement {
    if side_by_side {
        let context = selection_host.as_ref().and_then(|h| h.context.clone());
        let count = patch.visible_split_rows.len() + context::footer(&patch, &context);
        let ruler_patch = patch.clone();
        let ruler_scroll = scroll.clone();
        let sel_patch = patch.clone();
        let sel_scroll = scroll.clone();
        let h_scroll = patch.h_scroll.clone();
        let list_h_scroll = h_scroll.clone();
        let center_w = actions
            .as_ref()
            .map_or(SplitActionColumns::NONE, DiffBlockActions::columns)
            .center_width();
        let list_wrap = div().flex_1().min_h_0().min_w_0().flex().flex_col().child(
            uniform_list(list_id, count, move |range, _, _| {
                let scroll_x = list_h_scroll.offset();
                let syntax_guard = patch.borrow_syntax();
                range
                    .filter_map(|visible_idx| {
                        if let Some(control) = context.as_ref().and_then(|target| {
                            target.row(&patch, visible_idx, on_expand_omitted.as_ref())
                        }) {
                            return Some(control);
                        }
                        let raw_idx = *patch.visible_split_rows.get(visible_idx)?;
                        let row = patch.split_rows.get(raw_idx)?;
                        let meta = patch.split_meta.get(raw_idx);
                        let (left_syntax, right_syntax) = syntax_guard
                            .as_ref()
                            .map_or((&[][..], &[][..]), |s| s.split_at(raw_idx));
                        Some(row.render_modern_full(
                            meta,
                            scroll_x,
                            left_syntax,
                            right_syntax,
                            actions.as_ref(),
                            on_expand_omitted.as_ref(),
                            raw_idx,
                            Some(&patch.selection),
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(scroll)
            .flex_1()
            .min_h_0()
            .min_w_0(),
        );
        let container = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(theme().panel))
            .child(split_column_header_with_center(
                left_label,
                right_label,
                Some(&h_scroll),
                center_w,
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(attach_diff_selection_handlers(
                        list_wrap,
                        sel_patch,
                        sel_scroll,
                        selection_host,
                        true,
                    ))
                    .child(diff_overview_ruler(
                        &ruler_patch,
                        ruler_scroll,
                        DiffRulerMode::SplitVisible,
                    )),
            )
            .children(split_horizontal_scrollbar_with_center(&h_scroll, center_w));
        attach_split_hscroll_handlers(container, h_scroll).into_any_element()
    } else {
        render_unified_patch(
            list_id,
            patch,
            scroll,
            UnifiedGutter::Both,
            actions,
            on_expand_omitted,
            selection_host,
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UnifiedGutter {
    Both,
    Compact,
}

impl UnifiedGutter {
    fn first_number(self, old: Option<usize>, new: Option<usize>) -> Option<usize> {
        match self {
            Self::Both => old,
            // Context and additions use the resulting line. Only deletions
            // need the old line number. The +/- marker is part of the text.
            Self::Compact => new.or(old),
        }
    }
}

fn render_unified_patch(
    list_id: &'static str,
    patch: Rc<ParsedPatch>,
    scroll: &gpui::UniformListScrollHandle,
    gutter: UnifiedGutter,
    actions: Option<DiffBlockActions>,
    on_expand_omitted: Option<ExpandOmittedFn>,
    selection_host: Option<DiffSelectionHost>,
) -> AnyElement {
    let context = selection_host.as_ref().and_then(|h| h.context.clone());
    let count = patch.lines.len() + context::footer(&patch, &context);
    let longest = patch.longest;
    let ruler_patch = patch.clone();
    let ruler_scroll = scroll.clone();
    let sel_patch = patch.clone();
    let sel_scroll = scroll.clone();
    let list_wrap = div().flex_1().min_h_0().min_w_0().flex().flex_col().child(
        uniform_list(list_id, count, move |range, _, _| {
            let syntax_guard = patch.borrow_syntax();
            range
                .filter_map(|index| {
                    if let Some(control) = context
                        .as_ref()
                        .and_then(|target| target.row(&patch, index, on_expand_omitted.as_ref()))
                    {
                        return Some(control);
                    }
                    let line = patch.lines.get(index)?;
                    let block_start = patch.unified_block_starts.get(index).copied().flatten();
                    let spans = syntax_guard
                        .as_ref()
                        .map_or(&[][..], |s| s.unified_at(index));
                    Some(line.row_with_options(
                        spans,
                        block_start,
                        actions.as_ref(),
                        index,
                        on_expand_omitted.as_ref(),
                        Some(&patch.selection),
                        gutter,
                    ))
                })
                .collect::<Vec<_>>()
        })
        .with_width_from_item(longest)
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(scroll)
        .flex_1()
        .min_h_0()
        .min_w_0(),
    );
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .bg(rgb(theme().panel))
        .child(attach_diff_selection_handlers(
            list_wrap,
            sel_patch,
            sel_scroll,
            selection_host,
            false,
        ))
        .child(diff_overview_ruler(
            &ruler_patch,
            ruler_scroll,
            DiffRulerMode::Unified,
        ))
        .into_any_element()
}

pub(super) fn mono_font() -> &'static str {
    code_style::default_mono_font()
}

/// 当前生效的代码阅读字体（跟随偏好设置，未配置时回退平台默认等宽字体）。
pub(super) fn code_font() -> SharedString {
    SharedString::from(code_style::font_family())
}

fn paint_tab_arrow(
    window: &mut Window,
    x0: Pixels,
    x1: Pixels,
    cy: Pixels,
    font_px: f32,
    color: Hsla,
) {
    let pad = px(2.5);
    let sx = (x0 + pad).min(x1 - px(2.));
    let ex = (x1 - pad).max(sx + px(2.));
    let head = px((font_px * 0.20).clamp(2.2, 3.6));
    let mut pb = PathBuilder::stroke(px(1.1));
    pb.move_to(point(sx, cy));
    pb.line_to(point(ex, cy));
    pb.move_to(point(ex - head, cy - head * 0.75));
    pb.line_to(point(ex, cy));
    pb.line_to(point(ex - head, cy + head * 0.75));
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// 在可见视口内绘制空白字符指示（空格居中圆点、制表符淡箭头、行尾空白柔和底色），
/// 不修改任何底层文本与字节偏移，保证选区复制与语法高亮零污染。
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_whitespace_markers(
    window: &mut Window,
    clip_bounds: Bounds<Pixels>,
    line_height: Pixels,
    text: &str,
    skip_prefix_bytes: usize,
    tab_ranges: &[Range<usize>],
    scan_start_byte: usize,
    scan_end_byte: usize,
    pos_at: impl Fn(usize) -> Option<Point<Pixels>>,
) {
    if text.len() <= skip_prefix_bytes {
        return;
    }
    let t = theme();
    let ws_color: Hsla = rgba(t.code_whitespace_rgba).into();
    let trailing_bg: Hsla = rgba(t.code_trailing_ws_rgba).into();
    let font_px = code_style::font_size_px();
    let dot_d = (font_px * 0.16).clamp(1.8, 2.8);

    let mut scan_start = clamp_char_boundary(text, scan_start_byte).max(skip_prefix_bytes);
    if let Some(tab) = tab_ranges
        .iter()
        .find(|r| r.start < scan_start && scan_start < r.end)
    {
        scan_start = tab.start.max(skip_prefix_bytes);
    }
    let scan_end = clamp_char_boundary(text, scan_end_byte).min(text.len());

    let trailing_start = text[skip_prefix_bytes..]
        .trim_end_matches([' ', '\t'])
        .len()
        + skip_prefix_bytes;

    window.with_content_mask(
        Some(ContentMask {
            bounds: clip_bounds,
        }),
        |window| {
            if trailing_start < text.len()
                && let (Some(p0), Some(p1)) = (pos_at(trailing_start), pos_at(text.len()))
            {
                if (p0.y - p1.y).abs() < px(1.0) {
                    let left = p0.x.max(clip_bounds.left());
                    let right = p1.x.min(clip_bounds.right());
                    if right > left {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(left, p0.y + px(1.)),
                                size(right - left, (line_height - px(2.)).max(px(2.))),
                            ),
                            trailing_bg,
                        ));
                    }
                } else {
                    let first_left = p0.x.max(clip_bounds.left());
                    if clip_bounds.right() > first_left {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(first_left, p0.y + px(1.)),
                                size(
                                    clip_bounds.right() - first_left,
                                    (line_height - px(2.)).max(px(2.)),
                                ),
                            ),
                            trailing_bg,
                        ));
                    }
                    let last_right = p1.x.min(clip_bounds.right());
                    if last_right > clip_bounds.left() {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(clip_bounds.left(), p1.y + px(1.)),
                                size(
                                    last_right - clip_bounds.left(),
                                    (line_height - px(2.)).max(px(2.)),
                                ),
                            ),
                            trailing_bg,
                        ));
                    }
                }
            }

            let mut tab_cursor = tab_ranges.partition_point(|r| r.end <= scan_start);
            let bytes = text.as_bytes();
            let mut i = scan_start;
            while i < scan_end && i < bytes.len() {
                if let Some(tab) = tab_ranges.get(tab_cursor)
                    && tab.start == i
                {
                    let end = tab.end.min(bytes.len());
                    tab_cursor += 1;
                    if let (Some(p0), Some(p1)) = (pos_at(i), pos_at(end))
                        && (p0.y - p1.y).abs() < px(1.0)
                    {
                        if p0.x > clip_bounds.right() + px(4.) {
                            break;
                        }
                        if p1.x >= clip_bounds.left() - px(4.) && p1.x > p0.x + px(2.) {
                            paint_tab_arrow(
                                window,
                                p0.x,
                                p1.x,
                                p0.y + line_height * 0.5,
                                font_px,
                                ws_color,
                            );
                        }
                    }
                    i = end;
                    continue;
                }

                let b = bytes[i];
                if b == b'\t' {
                    if let (Some(p0), Some(p1)) = (pos_at(i), pos_at(i + 1))
                        && (p0.y - p1.y).abs() < px(1.0)
                    {
                        if p0.x > clip_bounds.right() + px(4.) {
                            break;
                        }
                        if p1.x >= clip_bounds.left() - px(4.) && p1.x > p0.x + px(2.) {
                            paint_tab_arrow(
                                window,
                                p0.x,
                                p1.x,
                                p0.y + line_height * 0.5,
                                font_px,
                                ws_color,
                            );
                        }
                    }
                    i += 1;
                } else if b == b' ' {
                    if let (Some(p0), Some(p1)) = (pos_at(i), pos_at(i + 1))
                        && (p0.y - p1.y).abs() < px(1.0)
                    {
                        if p0.x > clip_bounds.right() + px(4.) {
                            break;
                        }
                        if p1.x >= clip_bounds.left() - px(4.) && p1.x > p0.x {
                            let dx = (p0.x + p1.x) * 0.5 - px(dot_d * 0.5);
                            let dy = p0.y + line_height * 0.5 - px(dot_d * 0.5);
                            window.paint_quad(
                                fill(
                                    Bounds::new(point(dx, dy), size(px(dot_d), px(dot_d))),
                                    ws_color,
                                )
                                .corner_radii(gpui::Corners::all(px(999.))),
                            );
                        }
                    }
                    i += 1;
                } else {
                    let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
                    i += ch_len;
                }
            }
        },
    );
}

impl DiffLine {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn row_with_options(
        &self,
        syntax: &[SyntaxSpan],
        block_start: Option<(usize, DiffBlockKind)>,
        actions: Option<&DiffBlockActions>,
        row_index: usize,
        on_expand_omitted: Option<&ExpandOmittedFn>,
        selection: Option<&DiffSelection>,
        gutter: UnifiedGutter,
    ) -> Div {
        let row_h = code_style::row_height_px();
        let font_sz = code_style::font_size_px();
        let num_w = code_style::unified_gutter_num_width_px();
        let num_sz = code_style::diff_gutter_font_size_px();
        let (color, background) = self.tone.colors();
        let number = |value: Option<usize>| {
            div()
                .w(px(num_w))
                .flex_shrink_0()
                .text_size(px(num_sz))
                .text_align(TextAlign::Right)
                .text_color(rgb(theme().subtle))
                .child(value.map_or_else(String::new, |number| number.to_string()))
        };
        let action_gutter = actions.map(|act| {
            let cols = act.columns();
            let width = if cols.left_to_right && cols.right_to_left {
                SPLIT_ACTION_COL_W * 2.0
            } else if cols.left_to_right || cols.right_to_left {
                SPLIT_ACTION_COL_W
            } else {
                0.0
            };
            let mut slot = div()
                .w(px(width))
                .h_full()
                .px(px(3.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .border_r_1()
                .border_color(rgb(theme().border))
                .bg(rgb(theme().diff_gutter_bg));
            if let Some((b_idx, kind)) = block_start {
                if let Some(cb) = act.left_to_right.clone() {
                    slot = slot.child(diff_block_action_button(
                        (act.id_prefix, b_idx * 2),
                        act.left_icon,
                        act.left_tone,
                        kind,
                        (act.left_tooltip)(kind),
                        act.disabled,
                        b_idx,
                        cb,
                    ));
                }
                if let Some(cb) = act.right_to_left.clone() {
                    slot = slot.child(diff_block_action_button(
                        (act.id_prefix, b_idx * 2 + 1),
                        act.right_icon,
                        act.right_tone,
                        kind,
                        (act.right_tooltip)(kind),
                        act.disabled,
                        b_idx,
                        cb,
                    ));
                }
            }
            slot
        });
        let expand_pill = (self.tone == DiffLineTone::Hunk)
            .then(|| {
                let target_line = self.omitted_target_line?;
                let cb = on_expand_omitted.cloned()?;
                let t = theme();
                Some(
                    div()
                        .id(("unified-omitted-expand", row_index))
                        .role(Role::Button)
                        .tab_index(0)
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(px(17.))
                        .px(px(7.))
                        .rounded(px(999.))
                        .bg(rgb(t.card))
                        .border_1()
                        .border_color(rgb(t.border_strong))
                        .text_size(px(10.))
                        .text_color(rgb(t.brand_text))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .tooltip(tooltip(
                            tr!(COMMON_CLICK_VIEW_FULL_FILE_COMPARISON_FULLSCREEN).to_owned(),
                        ))
                        .hover(move |s| s.bg(rgb(t.brand_bg)).border_color(rgb(t.brand_border)))
                        .child(icon_sized(Icon::Maximize, t.brand_text, 10.))
                        .child(tr!(COMMON_FULL_FILE))
                        .on_click(move |_, window, cx| cb(target_line, window, cx)),
                )
            })
            .flatten();
        div()
            .flex()
            .items_center()
            .w_full()
            .h(px(row_h))
            .gap(px(4.))
            .pr(px(12.))
            .bg(rgb(background))
            .font_family(code_font())
            .text_size(px(font_sz))
            .line_height(px(row_h))
            .whitespace_nowrap()
            .children(action_gutter)
            .child(number(gutter.first_number(self.old, self.new)))
            .when(gutter == UnifiedGutter::Both, |row| {
                row.child(number(self.new))
            })
            .children(expand_pill)
            .child({
                let is_code = !matches!(
                    self.tone,
                    DiffLineTone::Hunk | DiffLineTone::Meta | DiffLineTone::Subtle
                );
                let text_len = self.text.len();
                let (sel_range, in_empty_line_sel) = if is_code {
                    selection
                        .map(|sel| {
                            sel.row_selection_range(DiffSelectionSide::Unified, row_index, text_len)
                        })
                        .unwrap_or((None, false))
                } else {
                    (None, false)
                };
                let mut tracked_layout: Option<TextLayout> = None;
                let content_el: AnyElement = if !is_code {
                    if syntax.is_empty() {
                        self.text.clone().into_any_element()
                    } else {
                        let highlights = merge_diff_highlights(
                            &self.text, syntax, None, None, background, color,
                        );
                        StyledText::new(self.text.clone())
                            .with_highlights(highlights)
                            .into_any_element()
                    }
                } else if !self.text.is_empty() {
                    let styled = if !syntax.is_empty() || sel_range.is_some() {
                        let highlights = merge_diff_highlights(
                            &self.text, syntax, None, sel_range, background, color,
                        );
                        StyledText::new(self.text.clone()).with_highlights(highlights)
                    } else {
                        StyledText::new(self.text.clone())
                    };
                    tracked_layout = Some(styled.layout().clone());
                    styled.into_any_element()
                } else if in_empty_line_sel {
                    div()
                        .w(px(6.))
                        .h(px((row_h * 0.82).round()))
                        .rounded(px(2.))
                        .bg(rgb(theme().editor_selection_bg))
                        .into_any_element()
                } else {
                    div().into_any_element()
                };
                let reg_selection = is_code.then_some(selection).flatten().cloned();
                let show_ws = is_code
                    && code_style::show_whitespace()
                    && !self.text.is_empty()
                    && tracked_layout.is_some();
                let ws_text = show_ws.then(|| self.text.clone());
                let ws_tabs = show_ws.then(|| self.tab_ranges.clone());
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .pl(px(6.))
                    .text_color(rgb(color))
                    .when(is_code, |d| d.cursor(CursorStyle::IBeam))
                    .child(content_el)
                    .when(reg_selection.is_some() || show_ws, |d| {
                        d.child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, window, _| {
                                    if let Some(ref sel) = reg_selection {
                                        sel.push_visible_row(VisibleDiffTextRow {
                                            row: row_index,
                                            side: DiffSelectionSide::Unified,
                                            pane_bounds: bounds,
                                            layout: tracked_layout.clone(),
                                            text_len,
                                        });
                                    }
                                    if let (Some(text), Some(tabs), Some(layout)) =
                                        (&ws_text, &ws_tabs, &tracked_layout)
                                    {
                                        let raw = text.as_ref();
                                        let skip_prefix =
                                            usize::from(raw.starts_with(['+', '-', ' ']));
                                        let mid_y = bounds.center().y;
                                        let scan_start = layout
                                            .index_for_position(point(
                                                bounds.left() - px(16.),
                                                mid_y,
                                            ))
                                            .unwrap_or_else(|e| e)
                                            .min(raw.len());
                                        let scan_end = layout
                                            .index_for_position(point(
                                                bounds.right() + px(16.),
                                                mid_y,
                                            ))
                                            .unwrap_or_else(|e| e)
                                            .min(raw.len());
                                        paint_whitespace_markers(
                                            window,
                                            bounds,
                                            bounds.size.height,
                                            raw,
                                            skip_prefix,
                                            tabs,
                                            scan_start,
                                            scan_end,
                                            |byte| {
                                                layout
                                                    .position_for_index(byte)
                                                    .map(|p| point(p.x, bounds.top()))
                                            },
                                        );
                                    }
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    })
            })
    }
}

/// Cap single diff line length rendered in GPUI so minified 100KB lines never stall text shaping.
const MAX_DIFF_DISPLAY_BYTES: usize = 4_096;
/// Skip character-level inline word diff on lines longer than this threshold.
const MAX_INLINE_DIFF_BYTES: usize = 2_048;

fn format_diff_display_line(
    line: &str,
    tab_size: usize,
    is_unified_code: bool,
) -> (String, Vec<Range<usize>>) {
    let tab_width = tab_size.clamp(1, 16);
    let truncated_input = line.len() > MAX_DIFF_DISPLAY_BYTES;
    let slice = if truncated_input {
        let mut end = MAX_DIFF_DISPLAY_BYTES;
        while end > 0 && !line.is_char_boundary(end) {
            end -= 1;
        }
        &line[..end]
    } else {
        line
    };
    if !truncated_input && !slice.contains('\t') {
        return (slice.to_owned(), Vec::new());
    }

    let mut out = String::with_capacity(slice.len() + 16);
    let mut tab_ranges = Vec::new();
    let mut chars = slice.char_indices().peekable();
    let mut col = 0usize;
    if is_unified_code
        && let Some((_, prefix)) = chars.peek().copied()
        && matches!(prefix, '+' | '-' | ' ')
    {
        out.push(prefix);
        chars.next();
    }
    for (_, ch) in chars {
        if ch == '\t' {
            let spaces = tab_width - (col % tab_width);
            let start = out.len();
            for _ in 0..spaces {
                out.push(' ');
            }
            let end = out.len();
            tab_ranges.push(start..end);
            col += spaces;
        } else {
            out.push(ch);
            col += 1;
        }
    }

    if !truncated_input && out.len() <= MAX_DIFF_DISPLAY_BYTES {
        return (out, tab_ranges);
    }
    let mut end = out.len().min(MAX_DIFF_DISPLAY_BYTES);
    while end > 0 && !out.is_char_boundary(end) {
        end -= 1;
    }
    tab_ranges.retain(|r| r.end <= end);
    out.truncate(end);
    out.push_str(" …");
    (out, tab_ranges)
}

struct SplitSyntaxRowMeta {
    path: Option<PathBuf>,
    hunk_id: usize,
    left_unified: Option<usize>,
    right_unified: Option<usize>,
}

impl ParsedPatch {
    #[cfg(test)]
    pub(super) fn new(diff: &str) -> Self {
        Self::for_path(diff, None)
    }

    #[cfg(test)]
    pub(super) fn for_path(diff: &str, initial_path: Option<&Path>) -> Self {
        Self::for_path_with_tab_size(diff, initial_path, code_style::DEFAULT_TAB_SIZE)
    }

    #[cfg(test)]
    pub(super) fn for_path_with_tab_size(
        diff: &str,
        initial_path: Option<&Path>,
        tab_size: u8,
    ) -> Self {
        let (patch, job) = Self::for_path_async_with_tab_size(diff, initial_path, tab_size);
        if let Some(job) = job {
            *patch.syntax.borrow_mut() = Some(job.run());
        }
        patch
    }

    #[cfg(test)]
    pub(super) fn for_path_async(
        diff: &str,
        initial_path: Option<&Path>,
    ) -> (Self, Option<DiffSyntaxJob>) {
        Self::for_path_async_with_tab_size(diff, initial_path, code_style::tab_size())
    }

    pub(super) fn for_path_async_with_tab_size(
        diff: &str,
        initial_path: Option<&Path>,
        tab_size: u8,
    ) -> (Self, Option<DiffSyntaxJob>) {
        PatchData::parse(diff, initial_path, tab_size).finish()
    }
}

impl PatchData {
    pub(super) fn parse(diff: &str, initial_path: Option<&Path>, tab_size: u8) -> Self {
        // Keep the number of allocated unified/split cells bounded for dense
        // full-context diffs. Never invent a partial hunk or block index.
        let diff = if diff.len() > 120_000 && diff.match_indices('\n').nth(120_000).is_some() {
            tr!(DIFF_TOO_MANY_LINES)
        } else {
            diff
        };
        let multiple_files = initial_path.is_none()
            && diff
                .lines()
                .filter(|l| l.starts_with("diff --git "))
                .nth(1)
                .is_some();
        let normalized_tab = code_style::normalize_tab_size(tab_size);
        let tab_width = usize::from(normalized_tab);
        let mut longest = None;
        let mut max_columns = 0;
        let mut hunk: Option<(usize, usize, usize, usize)> = None;
        let mut split_rows = Vec::new();
        let mut split_syntax_meta: Vec<SplitSyntaxRowMeta> = Vec::new();
        type PendingSplitCell = (Option<usize>, String, Vec<Range<usize>>, usize);
        let mut pending_removed: Vec<PendingSplitCell> = Vec::new();
        let mut pending_added: Vec<PendingSplitCell> = Vec::new();
        let mut hunk_order: usize = 0;
        let mut current_hunk_id: usize = 0;
        let mut current_path: Option<PathBuf> = initial_path.map(Path::to_path_buf);

        let flush_block = |removed: &mut Vec<PendingSplitCell>,
                           added: &mut Vec<PendingSplitCell>,
                           rows: &mut Vec<SplitDiffRow>,
                           syntax_meta: &mut Vec<SplitSyntaxRowMeta>,
                           path: &Option<PathBuf>,
                           hunk_id: usize| {
            let count = removed.len().max(added.len());
            for i in 0..count {
                match (removed.get(i), added.get(i)) {
                    (
                        Some((old_no, old_text, old_tabs, old_uidx)),
                        Some((new_no, new_text, new_tabs, new_uidx)),
                    ) => {
                        let ((lp, lc, ls), (rp, rc, rs)) = inline_diff_spans(old_text, new_text);
                        rows.push(SplitDiffRow::Pair {
                            left: SplitCell::highlighted(
                                *old_no,
                                SplitCellKind::Removed,
                                lp,
                                lc,
                                ls,
                                old_tabs.clone(),
                            ),
                            right: SplitCell::highlighted(
                                *new_no,
                                SplitCellKind::Added,
                                rp,
                                rc,
                                rs,
                                new_tabs.clone(),
                            ),
                        });
                        syntax_meta.push(SplitSyntaxRowMeta {
                            path: path.clone(),
                            hunk_id,
                            left_unified: Some(*old_uidx),
                            right_unified: Some(*new_uidx),
                        });
                    }
                    (Some((old_no, old_text, old_tabs, old_uidx)), None) => {
                        rows.push(SplitDiffRow::Pair {
                            left: SplitCell::plain(
                                *old_no,
                                SplitCellKind::Removed,
                                old_text.clone(),
                                old_tabs.clone(),
                            ),
                            right: SplitCell::empty(),
                        });
                        syntax_meta.push(SplitSyntaxRowMeta {
                            path: path.clone(),
                            hunk_id,
                            left_unified: Some(*old_uidx),
                            right_unified: None,
                        });
                    }
                    (None, Some((new_no, new_text, new_tabs, new_uidx))) => {
                        rows.push(SplitDiffRow::Pair {
                            left: SplitCell::empty(),
                            right: SplitCell::plain(
                                *new_no,
                                SplitCellKind::Added,
                                new_text.clone(),
                                new_tabs.clone(),
                            ),
                        });
                        syntax_meta.push(SplitSyntaxRowMeta {
                            path: path.clone(),
                            hunk_id,
                            left_unified: None,
                            right_unified: Some(*new_uidx),
                        });
                    }
                    (None, None) => {}
                }
            }
            removed.clear();
            added.clear();
        };

        let mut prev_unified_new: Option<usize> = None;
        let lines: Vec<DiffLine> = diff
            .lines()
            .enumerate()
            .map(|(index, line)| {
                let mut old = None;
                let mut new = None;
                let mut omitted_target_line = None;
                let is_unified_code = hunk.is_some()
                    && line
                        .as_bytes()
                        .first()
                        .is_some_and(|b| matches!(b, b'+' | b'-' | b' '));
                let (text, tab_ranges) = format_diff_display_line(line, tab_width, is_unified_code);
                let tone = if line.starts_with("@@ ") {
                    flush_block(
                        &mut pending_removed,
                        &mut pending_added,
                        &mut split_rows,
                        &mut split_syntax_meta,
                        &current_path,
                        current_hunk_id,
                    );
                    hunk = hunk_range(line);
                    if let Some((_, new_start, _, _)) = hunk {
                        let omitted = match prev_unified_new {
                            Some(prev) if new_start > prev + 1 => new_start - prev - 1,
                            None if new_start > 1 => new_start - 1,
                            _ => 0,
                        };
                        if omitted > 0 {
                            omitted_target_line = Some(new_start);
                        }
                    }
                    let order = hunk_order;
                    hunk_order += 1;
                    current_hunk_id += 1;
                    split_rows.push(SplitDiffRow::Banner {
                        text: text.clone().into(),
                        tone: DiffLineTone::Hunk,
                        hunk_order: Some(order),
                    });
                    split_syntax_meta.push(SplitSyntaxRowMeta {
                        path: current_path.clone(),
                        hunk_id: current_hunk_id,
                        left_unified: Some(index),
                        right_unified: None,
                    });
                    DiffLineTone::Hunk
                } else if let Some((old_number, new_number, old_left, new_left)) = hunk.as_mut() {
                    let prefix = line.as_bytes().first().copied();
                    if *old_left > 0 && matches!(prefix, Some(b'-' | b' ')) {
                        old = Some(*old_number);
                        *old_number += 1;
                        *old_left -= 1;
                    }
                    if *new_left > 0 && matches!(prefix, Some(b'+' | b' ')) {
                        new = Some(*new_number);
                        *new_number += 1;
                        *new_left -= 1;
                    }
                    if *old_left == 0 && *new_left == 0 {
                        hunk = None;
                    }
                    let (stripped, stripped_tabs) = strip_diff_prefix_with_tabs(&text, &tab_ranges);
                    match (old.is_some(), new.is_some()) {
                        (true, false) => {
                            if !pending_added.is_empty() {
                                flush_block(
                                    &mut pending_removed,
                                    &mut pending_added,
                                    &mut split_rows,
                                    &mut split_syntax_meta,
                                    &current_path,
                                    current_hunk_id,
                                );
                            }
                            pending_removed.push((old, stripped, stripped_tabs, index));
                            DiffLineTone::Removed
                        }
                        (false, true) => {
                            pending_added.push((new, stripped, stripped_tabs, index));
                            DiffLineTone::Added
                        }
                        _ => {
                            if line.starts_with('\\') {
                                // Do not split a `-` / `+` modified block when `\ No newline at end of file`
                                // appears immediately after `-` lines before `+` lines in split view.
                                DiffLineTone::Subtle
                            } else {
                                flush_block(
                                    &mut pending_removed,
                                    &mut pending_added,
                                    &mut split_rows,
                                    &mut split_syntax_meta,
                                    &current_path,
                                    current_hunk_id,
                                );
                                split_rows.push(SplitDiffRow::Pair {
                                    left: SplitCell::plain(
                                        old,
                                        SplitCellKind::Context,
                                        stripped.clone(),
                                        stripped_tabs.clone(),
                                    ),
                                    right: SplitCell::plain(
                                        new,
                                        SplitCellKind::Context,
                                        stripped,
                                        stripped_tabs,
                                    ),
                                });
                                split_syntax_meta.push(SplitSyntaxRowMeta {
                                    path: current_path.clone(),
                                    hunk_id: current_hunk_id,
                                    left_unified: Some(index),
                                    right_unified: Some(index),
                                });
                                DiffLineTone::Context
                            }
                        }
                    }
                } else {
                    if line.starts_with('\\') {
                        DiffLineTone::Subtle
                    } else {
                        flush_block(
                            &mut pending_removed,
                            &mut pending_added,
                            &mut split_rows,
                            &mut split_syntax_meta,
                            &current_path,
                            current_hunk_id,
                        );
                        if let Some(detected) = extract_diff_header_path(line) {
                            current_path = Some(detected);
                            current_hunk_id += 1;
                        }
                        // A commit review can contain several files. Preserve file
                        // boundaries when there is no dedicated file header.
                        if (multiple_files || !line.starts_with("diff --git "))
                            && !line.starts_with("index ")
                            && !line.starts_with("--- ")
                            && !line.starts_with("+++ ")
                        {
                            split_rows.push(SplitDiffRow::Banner {
                                text: text.clone().into(),
                                tone: DiffLineTone::Meta,
                                hunk_order: None,
                            });
                            split_syntax_meta.push(SplitSyntaxRowMeta {
                                path: current_path.clone(),
                                hunk_id: current_hunk_id,
                                left_unified: Some(index),
                                right_unified: None,
                            });
                        }
                        DiffLineTone::Meta
                    }
                };
                if let Some(n) = new {
                    prev_unified_new = Some(n);
                }
                let columns = text.chars().count();
                if columns >= max_columns {
                    max_columns = columns;
                    longest = Some(index);
                }
                DiffLine {
                    old,
                    new,
                    tone,
                    text: text.into(),
                    tab_ranges,
                    omitted_target_line,
                }
            })
            .collect();
        flush_block(
            &mut pending_removed,
            &mut pending_added,
            &mut split_rows,
            &mut split_syntax_meta,
            &current_path,
            current_hunk_id,
        );

        let template = build_diff_syntax_template(&lines, &split_rows, &split_syntax_meta);
        let (split_meta, visible_split_rows, diff_blocks, visible_diff_blocks) =
            compute_split_diff_meta(&split_rows);
        let (unified_block_starts, unified_diff_blocks) = compute_unified_block_starts(&lines);
        let unified_block_rows: Vec<usize> = unified_block_starts
            .iter()
            .enumerate()
            .filter_map(|(row, entry)| entry.map(|_| row))
            .collect();
        let max_cols = max_split_visual_cols(&split_rows);

        let syntax_template = (!template.batches.is_empty()).then(|| Arc::new(template));
        Self {
            context: None,
            summary: None,
            line_index: PatchLineIndex {
                multi: multiple_files.then(|| LayoutRows::new(lines.len(), &split_syntax_meta)),
                split: LineIndex::build(&split_rows, split_number),
                unified: LineIndex::build(&lines, unified_number),
            },
            lines,
            longest,
            unified_block_starts,
            unified_block_rows,
            unified_diff_blocks,
            split_rows,
            split_meta,
            visible_split_rows,
            diff_blocks,
            visible_diff_blocks,
            max_cols,
            tab_size: normalized_tab,
            syntax_template,
        }
    }
}

fn visual_cols(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn max_split_visual_cols(split_rows: &[SplitDiffRow]) -> usize {
    let mut max_cols = 0usize;
    for row in split_rows {
        if let SplitDiffRow::Pair { left, right } = row {
            let l =
                visual_cols(&left.prefix) + visual_cols(&left.changed) + visual_cols(&left.suffix);
            let r = visual_cols(&right.prefix)
                + visual_cols(&right.changed)
                + visual_cols(&right.suffix);
            max_cols = max_cols.max(l).max(r);
        }
    }
    max_cols
}

fn compute_unified_block_starts(
    lines: &[DiffLine],
) -> (Vec<Option<(usize, DiffBlockKind)>>, Vec<DiffBlockMark>) {
    let mut starts = vec![None; lines.len()];
    let mut blocks = Vec::new();
    let mut block_idx = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        if !matches!(lines[i].tone, DiffLineTone::Removed | DiffLineTone::Added) {
            i += 1;
            continue;
        }
        let first = i;
        let mut last = i;
        let mut has_removed = false;
        let mut has_added = false;
        while i < lines.len() {
            match lines[i].tone {
                DiffLineTone::Removed => {
                    has_removed = true;
                    last = i;
                    i += 1;
                }
                DiffLineTone::Added => {
                    has_added = true;
                    last = i;
                    i += 1;
                }
                DiffLineTone::Subtle => {
                    // `\ No newline at end of file` inside a changed block does not split it.
                    i += 1;
                }
                _ => break,
            }
        }
        let kind = match (has_removed, has_added) {
            (true, true) => DiffBlockKind::Modified,
            (false, true) => DiffBlockKind::Added,
            _ => DiffBlockKind::Removed,
        };
        starts[first] = Some((block_idx, kind));
        blocks.push(DiffBlockMark {
            start_row: first,
            end_row: last,
            kind,
        });
        block_idx += 1;
    }
    (starts, blocks)
}

fn compute_split_diff_meta(
    split_rows: &[SplitDiffRow],
) -> (
    Vec<SplitRowMeta>,
    Vec<usize>,
    Vec<DiffBlockMark>,
    Vec<DiffBlockMark>,
) {
    let mut meta = vec![SplitRowMeta::default(); split_rows.len()];
    let mut blocks = Vec::new();

    // 1. Identify contiguous changed blocks and assign Modified / Added / Removed semantics.
    let mut i = 0;
    while i < split_rows.len() {
        let is_changed = matches!(
            &split_rows[i],
            SplitDiffRow::Pair { left, right }
                if left.kind != SplitCellKind::Context || right.kind != SplitCellKind::Context
        );
        if !is_changed {
            i += 1;
            continue;
        }
        let start = i;
        let mut left_len: usize = 0;
        let mut right_len: usize = 0;
        while i < split_rows.len() {
            if let SplitDiffRow::Pair { left, right } = &split_rows[i]
                && (left.kind != SplitCellKind::Context || right.kind != SplitCellKind::Context)
            {
                if left.kind != SplitCellKind::Empty {
                    left_len += 1;
                }
                if right.kind != SplitCellKind::Empty {
                    right_len += 1;
                }
                i += 1;
            } else {
                break;
            }
        }
        let end = i - 1;
        let kind = match (left_len > 0, right_len > 0) {
            (true, true) => DiffBlockKind::Modified,
            (false, true) => DiffBlockKind::Added,
            _ => DiffBlockKind::Removed,
        };
        let block_idx = blocks.len();
        blocks.push(DiffBlockMark {
            start_row: start,
            end_row: end,
            kind,
        });
        let len = end - start + 1;
        for (offset, item) in meta[start..=end].iter_mut().enumerate() {
            item.block_index = Some(block_idx);
            item.block_kind = Some(kind);
            item.block_offset = offset;
            item.block_len = len;
            item.left_len = left_len;
            item.right_len = right_len;
            item.is_first = offset == 0;
            item.is_last = offset + 1 == len;
        }
    }

    // 2. Replace raw `@@ -old,len +new,len @@ ctx` headers with clean omitted-lines indicators.
    let mut prev_new_end: Option<usize> = None;
    for (idx, row) in split_rows.iter().enumerate() {
        match row {
            SplitDiffRow::Banner {
                text,
                hunk_order: Some(_),
                ..
            } => {
                if let Some((_old_start, new_start, _old_len, _new_len)) = hunk_range(text) {
                    let context = text
                        .split_once("@@")
                        .and_then(|(_, rest)| rest.split_once("@@"))
                        .map(|(_, ctx)| ctx.trim())
                        .filter(|s| !s.is_empty());
                    let omitted = match prev_new_end {
                        Some(prev) if new_start > prev + 1 => new_start - prev - 1,
                        None if new_start > 1 => new_start - 1,
                        _ => 0,
                    };
                    let label = if omitted == 0 && context.is_none() {
                        String::new()
                    } else if omitted > 0 {
                        meta[idx].omitted_target_line = Some(new_start);
                        let base = tr_format!(LogUnchangedLinesOmitted, omitted);
                        match context {
                            Some(ctx) => format!("{base}  ·  {ctx}"),
                            None => base,
                        }
                    } else {
                        context.unwrap_or_default().to_owned()
                    };
                    meta[idx].omitted_hint = Some(label.into());
                }
            }
            SplitDiffRow::Pair { right, .. } => {
                if let Some(n) = right.line_no {
                    prev_new_end = Some(n);
                }
            }
            SplitDiffRow::Banner { .. } => {}
        }
    }

    // 3. Build visible row indices for read-only split view: skip redundant empty top `@@ -1,... @@` banners
    //    so row 0 is always a real full-height line (`uniform_list` measures row 0 for global row stride).
    let visible_rows: Vec<usize> = (0..split_rows.len())
        .filter(|&idx| {
            !matches!(
                (&split_rows[idx], meta[idx].omitted_hint.as_deref()),
                (
                    SplitDiffRow::Banner {
                        hunk_order: Some(_),
                        ..
                    },
                    Some("")
                )
            )
        })
        .collect();

    // 4. Precompute visible block ranges in O(blocks * log(rows)) once per patch so overview
    //    ruler rendering and next/prev jump are O(1) / O(log n) per frame.
    let visible_blocks: Vec<DiffBlockMark> = blocks
        .iter()
        .filter_map(|b| {
            let start = visible_rows.binary_search(&b.start_row).ok()?;
            let end = visible_rows.binary_search(&b.end_row).unwrap_or(start);
            Some(DiffBlockMark {
                start_row: start,
                end_row: end,
                kind: b.kind,
            })
        })
        .collect();

    (meta, visible_rows, blocks, visible_blocks)
}

fn extract_diff_header_path(line: &str) -> Option<PathBuf> {
    if let Some(rest) = line.strip_prefix("+++ ") {
        let trimmed = rest.trim().trim_matches('"');
        if trimmed == "/dev/null" {
            return None;
        }
        let cleaned = trimmed.strip_prefix("b/").unwrap_or(trimmed);
        return (!cleaned.is_empty()).then(|| PathBuf::from(cleaned));
    }
    if let Some(rest) = line.strip_prefix("--- ") {
        let trimmed = rest.trim().trim_matches('"');
        if trimmed == "/dev/null" {
            return None;
        }
        let cleaned = trimmed.strip_prefix("a/").unwrap_or(trimmed);
        return (!cleaned.is_empty()).then(|| PathBuf::from(cleaned));
    }
    if let Some(rest) = line.strip_prefix("diff --git ") {
        // Parse `a/path b/path`
        if let Some((_, b_part)) = rest.rsplit_once(" b/") {
            let cleaned = b_part.trim().trim_matches('"');
            return (!cleaned.is_empty()).then(|| PathBuf::from(cleaned));
        }
    }
    None
}

fn shift_spans_for_unified_meta(
    line_len: usize,
    has_prefix: bool,
    spans: &[SyntaxSpan],
) -> Vec<SyntaxSpan> {
    let offset = usize::from(has_prefix);
    spans
        .iter()
        .filter_map(|&s| {
            let start = s.start.saturating_add(offset);
            let end = s.end.saturating_add(offset).min(line_len);
            (start < end).then_some(SyntaxSpan { start, end, ..s })
        })
        .collect()
}

/// Collect old-file (left) and new-file (right) code segments per file with fresh parser state
/// flags at every hunk boundary into a reusable [`DiffSyntaxTemplate`] for background execution.
fn build_diff_syntax_template(
    lines: &[DiffLine],
    split_rows: &[SplitDiffRow],
    split_meta: &[SplitSyntaxRowMeta],
) -> DiffSyntaxTemplate {
    let unified_line_info = lines
        .iter()
        .map(|l| {
            let raw = l.text.as_ref();
            (raw.len(), raw.starts_with(['+', '-', ' ']))
        })
        .collect();
    let mut batches = Vec::new();
    let mut r = 0;
    while r < split_rows.len() {
        let Some(path) = split_meta[r].path.clone() else {
            r += 1;
            continue;
        };
        let mut left_targets: Vec<(usize, Option<usize>)> = Vec::new();
        let mut left_entries: Vec<(String, bool)> = Vec::new();
        let mut right_targets: Vec<(usize, Option<usize>)> = Vec::new();
        let mut right_entries: Vec<(String, bool)> = Vec::new();
        let mut last_left_hunk: Option<usize> = None;
        let mut last_right_hunk: Option<usize> = None;

        while r < split_rows.len() && split_meta[r].path.as_ref() == Some(&path) {
            if let SplitDiffRow::Pair { left, right } = &split_rows[r] {
                let hunk_id = split_meta[r].hunk_id;
                if left.kind != SplitCellKind::Empty {
                    let reset = last_left_hunk != Some(hunk_id);
                    last_left_hunk = Some(hunk_id);
                    left_targets.push((r, split_meta[r].left_unified));
                    left_entries.push((left.full_code(), reset));
                }
                if right.kind != SplitCellKind::Empty {
                    let reset = last_right_hunk != Some(hunk_id);
                    last_right_hunk = Some(hunk_id);
                    right_targets.push((r, split_meta[r].right_unified));
                    right_entries.push((right.full_code(), reset));
                }
            }
            r += 1;
        }

        if !left_entries.is_empty() || !right_entries.is_empty() {
            batches.push(DiffSyntaxBatch {
                path,
                left_targets,
                left_entries,
                right_targets,
                right_entries,
            });
        }
    }

    DiffSyntaxTemplate {
        unified_len: lines.len(),
        split_len: split_rows.len(),
        unified_line_info,
        batches,
    }
}

/// Merge `syntect` foreground syntax spans with optional inline word-diff background highlight,
/// Merge syntax colors, optional inline changed-word highlight, and active text selection
/// into flat highlight runs, guaranteeing sorted, non-overlapping ranges on valid UTF-8 boundaries.
fn merge_diff_highlights(
    text: &str,
    syntax_spans: &[SyntaxSpan],
    changed_range: Option<Range<usize>>,
    selection_range: Option<Range<usize>>,
    highlight_bg: u32,
    fallback_fg: u32,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let len = text.len();
    if len == 0 {
        return Vec::new();
    }
    let mut cuts = Vec::with_capacity(syntax_spans.len() * 2 + 6);
    cuts.push(0);
    cuts.push(len);
    for span in syntax_spans {
        let s = span.start.min(len);
        let e = span.end.min(len);
        if s < e && text.is_char_boundary(s) && text.is_char_boundary(e) {
            cuts.push(s);
            cuts.push(e);
        }
    }
    if let Some(ref r) = changed_range {
        let s = r.start.min(len);
        let e = r.end.min(len);
        if s < e && text.is_char_boundary(s) && text.is_char_boundary(e) {
            cuts.push(s);
            cuts.push(e);
        }
    }
    if let Some(ref r) = selection_range {
        let s = clamp_char_boundary(text, r.start);
        let e = clamp_char_boundary(text, r.end);
        if s < e {
            cuts.push(s);
            cuts.push(e);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();

    let sel_bg = theme().editor_selection_bg;
    let mut out = Vec::with_capacity(cuts.len().saturating_sub(1));
    let mut span_cursor = 0usize;
    for win in cuts.windows(2) {
        let (a, b) = (win[0], win[1]);
        if a >= b {
            continue;
        }
        while span_cursor < syntax_spans.len() && syntax_spans[span_cursor].end <= a {
            span_cursor += 1;
        }
        let span = syntax_spans
            .get(span_cursor)
            .filter(|s| s.start <= a && b <= s.end);
        let in_selected = selection_range
            .as_ref()
            .is_some_and(|r| r.start <= a && b <= r.end);
        let in_changed = changed_range
            .as_ref()
            .is_some_and(|r| r.start <= a && b <= r.end);
        let fg = span.map_or(fallback_fg, |s| s.color);
        let bg = if in_selected {
            Some(rgb(sel_bg).into())
        } else if in_changed {
            Some(rgb(highlight_bg).into())
        } else {
            None
        };
        let mut style = HighlightStyle {
            color: Some(rgb(fg).into()),
            background_color: bg,
            ..Default::default()
        };
        if let Some(s) = span {
            if s.bold {
                style.font_weight = Some(FontWeight::SEMIBOLD);
            }
            if s.italic {
                style.font_style = Some(FontStyle::Italic);
            }
        }
        out.push((a..b, style));
    }
    out
}

fn strip_diff_prefix(line: &str) -> String {
    line.strip_prefix(['+', '-', ' '])
        .unwrap_or(line)
        .to_owned()
}

fn strip_diff_prefix_with_tabs(
    line: &str,
    tab_ranges: &[Range<usize>],
) -> (String, Vec<Range<usize>>) {
    if line.starts_with(['+', '-', ' ']) {
        let shifted = tab_ranges
            .iter()
            .filter_map(|r| (r.start >= 1).then_some((r.start - 1)..(r.end - 1)))
            .collect();
        (line[1..].to_owned(), shifted)
    } else {
        (line.to_owned(), tab_ranges.to_vec())
    }
}

type HighlightSegments = (String, String, String);

/// Split a paired old/new line into `(prefix, changed, suffix)` spans aligned to identifier
/// boundaries so modified tokens (like `void` -> `string | undefined`) highlight cleanly.
fn inline_diff_spans(old: &str, new: &str) -> (HighlightSegments, HighlightSegments) {
    if old.len() > MAX_INLINE_DIFF_BYTES || new.len() > MAX_INLINE_DIFF_BYTES {
        return (
            (String::new(), old.to_owned(), String::new()),
            (String::new(), new.to_owned(), String::new()),
        );
    }
    let old_chars: Vec<char> = old.chars().collect();
    let new_chars: Vec<char> = new.chars().collect();
    let mut prefix_len = 0;
    while prefix_len < old_chars.len()
        && prefix_len < new_chars.len()
        && old_chars[prefix_len] == new_chars[prefix_len]
    {
        prefix_len += 1;
    }
    let mut old_end = old_chars.len();
    let mut new_end = new_chars.len();
    while old_end > prefix_len
        && new_end > prefix_len
        && old_chars[old_end - 1] == new_chars[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }
    // Avoid splitting inside an identifier word (`voi` + `d` vs `undefine` + `d`).
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    if prefix_len > 0
        && prefix_len < old_chars.len()
        && prefix_len < new_chars.len()
        && is_word(old_chars[prefix_len - 1])
        && (is_word(old_chars[prefix_len]) || is_word(new_chars[prefix_len]))
    {
        while prefix_len > 0 && is_word(old_chars[prefix_len - 1]) {
            prefix_len -= 1;
        }
    }
    if old_end < old_chars.len()
        && new_end < new_chars.len()
        && is_word(old_chars[old_end])
        && ((old_end > prefix_len && is_word(old_chars[old_end - 1]))
            || (new_end > prefix_len && is_word(new_chars[new_end - 1])))
    {
        while old_end < old_chars.len() && new_end < new_chars.len() && is_word(old_chars[old_end])
        {
            old_end += 1;
            new_end += 1;
        }
    }
    let slice = |chars: &[char], range: Range<usize>| chars[range].iter().collect::<String>();
    let left = (
        slice(&old_chars, 0..prefix_len),
        slice(&old_chars, prefix_len..old_end),
        slice(&old_chars, old_end..old_chars.len()),
    );
    let right = (
        slice(&new_chars, 0..prefix_len),
        slice(&new_chars, prefix_len..new_end),
        slice(&new_chars, new_end..new_chars.len()),
    );
    (left, right)
}

fn hunk_range(line: &str) -> Option<(usize, usize, usize, usize)> {
    let mut fields = line.split_whitespace().skip(1);
    fn span(field: &str, prefix: char) -> Option<(usize, usize)> {
        let field = field.strip_prefix(prefix)?;
        let (start, length) = field.split_once(',').unwrap_or((field, "1"));
        Some((start.parse().ok()?, length.parse().ok()?))
    }
    let (old, old_count) = span(fields.next()?, '-')?;
    let (new, new_count) = span(fields.next()?, '+')?;
    Some((old, new, old_count, new_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_header_reflects_the_current_preference_and_switches_both_ways() {
        let (icon, _, next) = commit_time_toggle(CommitTimeFormat::Relative);
        assert!(matches!(icon, Icon::HistoryClock));
        assert_eq!(next, CommitTimeFormat::Absolute);
        let (icon, _, next) = commit_time_toggle(next);
        assert!(matches!(icon, Icon::Calendar));
        assert_eq!(next, CommitTimeFormat::Relative);
    }

    #[test]
    fn commit_details_drag_uses_panel_height_and_reserves_both_panes() {
        let drag = CommitDetailsSplitDrag {
            origin_y: px(363.),
            geometry: CommitDetailsSplitGeometry {
                summary_height: px(286.),
                panel_height: px(720.),
            },
            split: None,
        };

        assert_eq!(drag.split_at(px(363.), px(16.)), None);
        assert_eq!(drag.split_at(px(467.), px(16.)), Some(542));
        assert_eq!(drag.split_at(px(0.), px(16.)), Some(122));
        assert_eq!(drag.split_at(px(900.), px(16.)), Some(858));
    }

    #[test]
    fn containing_refs_summary_pluralizes_each_kind_independently() {
        for (branches, tags, expected) in [
            (1, 0, "In 1 branch"),
            (2, 0, "In 2 branches"),
            (0, 1, "In 1 tag"),
            (0, 2, "In 2 tags"),
            (1, 1, "In 1 branch · 1 tag"),
            (1, 2, "In 1 branch · 2 tags"),
            (303, 1, "In 303 branches · 1 tag"),
            (2, 2, "In 2 branches · 2 tags"),
        ] {
            assert_eq!(
                containing_refs_summary(branches, tags, githalo::i18n::Locale::EnUs),
                expected
            );
        }
        assert_eq!(
            containing_refs_summary(1, 1, githalo::i18n::Locale::ZhCn),
            "所属分支 (1) · 标签 (1)"
        );
    }

    #[test]
    fn containing_refs_wrap_in_order_at_the_available_width() {
        let widths = [px(36.), px(60.), px(72.), px(300.), px(50.), px(46.)];

        assert_eq!(
            wrap_containing_refs(&widths, px(100.)),
            [0..2, 2..3, 3..4, 4..6]
        );
        assert_eq!(
            wrap_containing_refs(&widths, px(99.)),
            [0..1, 1..2, 2..3, 3..4, 4..5, 5..6]
        );
        assert_eq!(wrap_containing_refs(&widths, px(176.)), [0..3, 3..4, 4..6]);
        assert!(wrap_containing_refs(&[], px(100.)).is_empty());
    }

    fn file(path: impl Into<PathBuf>) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            status: "M".into(),
            previous_path: None,
        }
    }

    fn directory(path: &str, depth: usize, expanded: bool) -> ChangeRow {
        ChangeRow::Directory {
            path: path.into(),
            depth,
            expanded,
        }
    }

    fn file_row(source_index: usize, depth: usize) -> ChangeRow {
        ChangeRow::File {
            source_index,
            depth,
        }
    }

    #[test]
    fn file_navigation_uses_tree_order_and_keeps_parent_scopes_independent() {
        let files = [
            file("Cargo.lock"),
            file("Cargo.toml"),
            file("build.rs"),
            file("src/main.rs"),
        ];
        let mut tree = ChangeTree::default();
        tree.replace_files(
            &files,
            &[ParentChangesGroup {
                parent_oid: "base".into(),
                parent_index: 0,
                files: vec![file("build.rs"), file("src/main.rs")],
            }],
        );
        let order = &tree.order;
        assert_eq!(order.positions[Path::new("src/main.rs")], 0);
        assert_eq!(order.at(&files, 1), Some(&files[0]));
        assert_eq!(order.visible_row(0), Some(1));
        assert_eq!(order.visible_row(3), Some(4));
        assert!(order.at(&files, 4).is_none());
        let parent = &tree.parent_orders["base"].1;
        assert_eq!(parent.positions[Path::new("src/main.rs")], 1);
        assert_eq!(parent.visible_row(1), Some(7));
        tree.toggle(Path::new("src"));
        tree.toggle_parent("base");
        assert_eq!(tree.order.visible_row(0), None);
        assert_eq!(tree.order.visible_row(1), Some(1));
        assert_eq!(tree.parent_orders["base"].1.visible_row(1), None);
        assert_eq!(tree.order.at(&files, 0), Some(&files[3]));
    }

    #[test]
    fn first_file_click_only_claims_an_adjacent_second_left_press() {
        let mut event = MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(441.), px(104.)),
            click_count: 2,
            ..Default::default()
        };
        let first = Some(point(px(440.), px(100.)));
        assert!(is_file_double_click(first, &event));
        assert!(!is_file_double_click(None, &event));
        assert!(!is_file_double_click(
            Some(point(px(440.), px(126.))),
            &event
        ));
        event.button = MouseButton::Right;
        assert!(!is_file_double_click(first, &event));
        event.button = MouseButton::Left;
        event.click_count = 1;
        assert!(!is_file_double_click(first, &event));
    }

    #[test]
    fn history_selection_hides_the_left_diff_but_keeps_inline_previews() {
        let details = HistoryDetails::default();
        details
            .visible_diff
            .set(DiffPlace::Review.visible_unless_parked(true));
        assert!(!details.diff_visible());
        assert_eq!(details.preview_position(), None);
        details
            .visible_diff
            .set(DiffPlace::Review.visible_unless_parked(false));
        assert!(details.review_visible());
        assert_eq!(
            details.preview_position(),
            Some(CommitDetailsPosition::Right)
        );
        for place in [DiffPlace::Expanded, DiffPlace::Fullscreen] {
            details.visible_diff.set(Some(place));
            assert_eq!(details.preview_position(), None);
        }
        for place in [DiffPlace::Right, DiffPlace::Bottom, DiffPlace::Compact] {
            details.visible_diff.set(place.visible_unless_parked(true));
            assert!(details.diff_visible());
            assert!(!details.review_visible());
            assert_eq!(
                details.preview_position(),
                Some(if place == DiffPlace::Bottom {
                    CommitDetailsPosition::Bottom
                } else {
                    CommitDetailsPosition::Right
                })
            );
        }
    }

    #[test]
    fn moving_a_diff_requires_a_real_side_dock() {
        use CommitDetailsPosition::{Bottom, Right};
        for in_history in [false, true] {
            for (pos, width, scale, branches, expected) in [
                (Bottom, 1440., 1., false, DiffPlace::Bottom),
                (Right, 790., 1., true, DiffPlace::Bottom),
                (Right, 850., 1.2, true, DiffPlace::Bottom),
                (Right, 670., 1., false, DiffPlace::Compact),
                (Right, 710., 1.1, false, DiffPlace::Compact),
            ] {
                let place = DiffPlace::docked(pos, px(width), scale, branches, in_history);
                assert_eq!(place, expected);
                assert!(!place.can_move());
            }
            for branches in [false, true] {
                let place = DiffPlace::docked(Right, px(920.), 1., branches, in_history);
                assert!(place.can_move());
                assert_eq!(place == DiffPlace::Review, in_history);
                assert_eq!(place.inline(), !in_history);
            }
        }
        assert!(!DiffPlace::Expanded.can_move());
        assert!(!DiffPlace::Fullscreen.can_move());
    }

    #[test]
    fn toolbar_keeps_an_overflow_entry_until_every_tool_fits() {
        for place in [
            DiffPlace::Right,
            DiffPlace::Bottom,
            DiffPlace::Compact,
            DiffPlace::Review,
            DiffPlace::Expanded,
            DiffPlace::Fullscreen,
        ] {
            for scale in [0.9, 1., 1.3] {
                for width in (240..1800).step_by(10) {
                    let layout = CommitTools::for_width(place, px(width as f32), scale);
                    assert!(
                        !layout.file_tools
                            || layout.whitespace && layout.context && layout.two_modes
                    );
                    assert!(!layout.whitespace || layout.context);
                    assert!(!layout.context || layout.two_modes);
                }
            }
        }
        assert!(narrow_preview(px(311.)));
        assert!(!narrow_preview(px(560.)));
        assert!(!CommitTools::for_width(DiffPlace::Right, px(311.), 1.).two_modes);
        assert!(!CommitTools::for_width(DiffPlace::Expanded, px(942.), 1.).file_tools);
        assert!(CommitTools::for_width(DiffPlace::Expanded, px(1180.), 1.).file_tools);
    }

    #[test]
    fn change_tree_preserves_order_and_nested_collapses() {
        let files = [
            file("README.md"),
            file("src/z.rs"),
            file("tests/main.rs"),
            file("src/tools/a.rs"),
            file("src/a.rs"),
        ];
        let mut tree = ChangeTree::default();
        tree.replace_files(&files, &[]);
        assert_eq!(
            tree.rows,
            [
                directory("src", 0, true),
                directory("src/tools", 1, true),
                file_row(3, 2),
                file_row(1, 1),
                file_row(4, 1),
                directory("tests", 0, true),
                file_row(2, 1),
                file_row(0, 0),
            ]
        );

        tree.toggle(Path::new("src/tools"));
        tree.toggle(Path::new("src"));
        assert_eq!(
            tree.rows,
            [
                directory("src", 0, false),
                directory("tests", 0, true),
                file_row(2, 1),
                file_row(0, 0)
            ]
        );
        tree.toggle(Path::new("src"));
        assert_eq!(
            tree.rows[0..4],
            [
                directory("src", 0, true),
                directory("src/tools", 1, false),
                file_row(1, 1),
                file_row(4, 1)
            ]
        );
    }

    #[test]
    fn locate_file_reveals_only_its_ancestors_and_uses_the_full_path() {
        let files = [
            file("other/view.rs"),
            file("src/a/view.rs"),
            file("src/b/view.rs"),
        ];
        let mut tree = ChangeTree::default();
        tree.replace_files(&files, &[]);
        for dir in ["other", "src/a", "src/b", "src"] {
            tree.toggle(Path::new(dir));
        }
        assert_eq!(tree.reveal(Path::new("view.rs")), None);
        assert!(tree.hidden(Path::new("src/b/view.rs")));
        let (source, row) = tree.reveal(Path::new("src/b/view.rs")).unwrap();
        assert_eq!(source, 2);
        assert_eq!(tree.rows[row], file_row(2, 2));
        assert!(tree.hidden(Path::new("src/a/view.rs")));
        assert!(tree.hidden(Path::new("other/view.rs")));
        assert_eq!(tree.reveal(Path::new("src/b/view.rs")), Some((source, row)));
    }

    #[test]
    fn large_change_tree_indexes_viewport_rows_without_rebuilding() {
        let files: Vec<_> = (0..10_000)
            .map(|n| file(format!("bulk/file-{n}.rs")))
            .collect();
        let mut tree = ChangeTree::default();
        tree.replace_files(&files, &[]);
        assert_eq!(tree.rows.len(), files.len() + 1);
        assert_eq!(
            tree.rows[9120..9123],
            [file_row(9119, 1), file_row(9120, 1), file_row(9121, 1)]
        );
        tree.toggle(Path::new("bulk"));
        assert_eq!(tree.rows, [directory("bulk", 0, false)]);
        tree.toggle(Path::new("bulk"));
        assert_eq!(tree.rows.last(), Some(&file_row(9_999, 1)));
    }

    fn selection(revision: u64, commit: &str, file: Option<&str>) -> DetailSelection {
        DetailSelection {
            worktree: Some((WorktreeId::new(1).unwrap(), revision)),
            commits: vec![commit.into()],
            file: file.map(PathBuf::from),
            ..Default::default()
        }
    }

    fn multi_selection(revision: u64, commits: &[&str], file: Option<&str>) -> DetailSelection {
        DetailSelection {
            worktree: Some((WorktreeId::new(1).unwrap(), revision)),
            commits: commits.iter().map(|c| (*c).into()).collect(),
            file: file.map(PathBuf::from),
            ..Default::default()
        }
    }

    #[test]
    fn detail_cache_tracks_results_for_the_selected_worktree_commit_and_file() {
        let files = [file("src/lib.rs")];
        let path = Some("src/lib.rs");
        let patch = Some("@@ -1 +1 @@\n-old\n+new\n");
        let mut details = HistoryDetails::default();
        details.update_details(selection(1, "first", path), &files, patch);
        let parsed = details.patch.clone().unwrap();

        let reset = details.update_details(selection(1, "first", path), &files, patch);
        assert!(!reset.worktree && !reset.commit && !reset.file);
        assert!(Rc::ptr_eq(&parsed, details.patch.as_ref().unwrap()));
        let loading = DetailSelection {
            diff_loading: true,
            ..selection(1, "first", path)
        };
        let reset = details.update_details(loading, &files, None);
        assert!(!reset.file);
        assert!(details.patch.is_none());
        details.update_details(
            selection(1, "first", path),
            &files,
            Some("@@ -2 +3 @@\n-before\n+after\n"),
        );
        assert_eq!(details.patch.as_ref().unwrap().lines[2].new, Some(3));

        details.changes.toggle(Path::new("src"));
        let reset = details.update_details(selection(1, "first", None), &files, None);
        assert!(reset.file && !reset.commit);
        assert!(details.patch.is_none());
        assert_eq!(details.changes.rows, [directory("src", 0, false)]);

        let reset = details.update_details(selection(1, "second", None), &files, None);
        assert!(reset.commit && !reset.worktree);
        assert_eq!(details.changes.rows[0], directory("src", 0, true));
        details.changes.toggle(Path::new("src"));
        let reset = details.update_details(selection(2, "second", None), &[file("new.rs")], None);
        assert!(reset.worktree && reset.commit && reset.file);
        assert_eq!(details.changes.rows, [file_row(0, 0)]);

        let reset = details.update_details(
            multi_selection(2, &["second", "first"], None),
            &[file("a.rs"), file("b.rs")],
            None,
        );
        assert!(reset.commit && !reset.worktree);
        assert_eq!(details.changes.rows.len(), 2);
        let reset = details.update_details(
            multi_selection(2, &["second", "first"], None),
            &[file("a.rs"), file("b.rs")],
            None,
        );
        assert!(!reset.commit && !reset.file);
    }

    #[test]
    fn dense_patches_use_background_processing_and_bounded_fallback() {
        assert!(!large_patch("@@ -1 +1 @@\n-left\n+right\n"));
        assert!(large_patch(&"+a\n".repeat(3000)));
        let patch = ParsedPatch::new(&"+\n".repeat(120_001));
        assert_eq!(patch.lines.len(), 1);
        assert!(patch.diff_blocks.is_empty());
    }

    #[test]
    fn working_edit_uses_the_actual_new_line_and_skips_deletions_and_headers() {
        use DiffSelectionSide::*;
        let patch = ParsedPatch::new(
            "diff --git a/x b/x\n@@ -71,3 +18,2 @@\n context\n-old\n-removed\n+new\n",
        );
        let unified = patch
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, _)| patch.worktree_line(Unified, i))
            .collect::<Vec<_>>();
        let split = patch
            .split_rows
            .iter()
            .enumerate()
            .filter_map(|(i, _)| patch.worktree_line(SplitRight, i))
            .collect::<Vec<_>>();
        assert_eq!(unified, [18, 19]);
        assert_eq!(split, unified);
        assert!(
            patch
                .split_rows
                .iter()
                .enumerate()
                .all(|(i, _)| patch.worktree_line(SplitLeft, i).is_none())
        );
    }

    #[test]
    fn parsed_patch_keeps_hunk_line_numbers_and_the_longest_rendered_line() {
        let patch = ParsedPatch::new(
            "diff --git a/file.rs b/file.rs\n@@ -12,2 +19,2 @@\n context\n-old\n+\tAn added line with enough text to extend beyond the metadata\n\\ No newline at end of file\n@@ -45,0 +50 @@\n+tail\n",
        );
        let numbers: Vec<_> = patch
            .lines
            .iter()
            .map(|line| (line.old, line.new))
            .collect();
        assert_eq!(
            numbers,
            [
                (None, None),
                (None, None),
                (Some(12), Some(19)),
                (Some(13), None),
                (None, Some(20)),
                (None, None),
                (None, None),
                (None, Some(50))
            ]
        );
        assert_eq!(patch.longest, Some(4));
        assert!(patch.lines[4].text.starts_with("+    An added line"));
    }

    #[test]
    fn split_diff_pairs_changed_blocks_pads_extra_rows_and_highlights_utf8_spans() {
        let patch = ParsedPatch::new(
            "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -10,2 +10,3 @@\n const a = 1;\n-let checking: Promise<void> | undefined\n+let checking: Promise<string | undefined> | undefined\n+const extra = '中文新增';\n",
        );
        // Header lines (`diff --git`, `---`, `+++`) are omitted from split view; starts with @@ hunk banner.
        assert!(matches!(
            patch.split_rows[0],
            SplitDiffRow::Banner {
                hunk_order: Some(0),
                ..
            }
        ));
        // Context row aligned on both sides.
        match &patch.split_rows[1] {
            SplitDiffRow::Pair { left, right } => {
                assert_eq!(left.line_no, Some(10));
                assert_eq!(right.line_no, Some(10));
                assert_eq!(left.kind, SplitCellKind::Context);
                assert_eq!(right.kind, SplitCellKind::Context);
            }
            other => panic!("expected context pair, got {other:?}"),
        }
        // Paired modified line highlights only the differing middle fragment.
        match &patch.split_rows[2] {
            SplitDiffRow::Pair { left, right } => {
                assert_eq!(left.kind, SplitCellKind::Removed);
                assert_eq!(right.kind, SplitCellKind::Added);
                assert_eq!(left.prefix.as_ref(), "let checking: Promise<");
                assert_eq!(left.changed.as_ref(), "void");
                assert_eq!(left.suffix.as_ref(), "> | undefined");
                assert_eq!(right.prefix.as_ref(), "let checking: Promise<");
                assert_eq!(right.changed.as_ref(), "string | undefined");
                assert_eq!(right.suffix.as_ref(), "> | undefined");
            }
            other => panic!("expected modified pair, got {other:?}"),
        }
        // Extra added line pads left side with Empty cell.
        match &patch.split_rows[3] {
            SplitDiffRow::Pair { left, right } => {
                assert_eq!(left.kind, SplitCellKind::Empty);
                assert_eq!(right.kind, SplitCellKind::Added);
                assert_eq!(right.line_no, Some(12));
                assert_eq!(right.prefix.as_ref(), "const extra = '中文新增';");
                let (_, right_syntax) = patch.split_syntax_cloned(3);
                assert!(!right_syntax.is_empty());
                let merged = merge_diff_highlights(
                    &right.full_code(),
                    &right_syntax,
                    None,
                    None,
                    theme().diff_added_word_bg,
                    theme().diff_added_fg,
                );
                assert!(!merged.is_empty());
                for (range, _) in &merged {
                    assert!(right.prefix.is_char_boundary(range.start));
                    assert!(right.prefix.is_char_boundary(range.end));
                }
            }
            other => panic!("expected padded add pair, got {other:?}"),
        }
        // Verify Rebased-style block metadata: paired modify + trailing add merges into one Modified block.
        assert_eq!(patch.diff_blocks.len(), 1);
        assert_eq!(patch.diff_blocks[0].kind, DiffBlockKind::Modified);
        assert_eq!(patch.diff_blocks[0].start_row, 2);
        assert_eq!(patch.diff_blocks[0].end_row, 3);
        assert_eq!(patch.split_meta[2].left_len, 1);
        assert_eq!(patch.split_meta[2].right_len, 2);
        assert!(patch.split_meta[2].is_first && !patch.split_meta[2].is_last);
        assert!(!patch.split_meta[3].is_first && patch.split_meta[3].is_last);
        assert!(
            patch.split_meta[0]
                .omitted_hint
                .as_deref()
                .is_some_and(|s| s.contains('9'))
        );

        // Verify top `@@ -1,... @@` banner is stripped from `visible_split_rows` so row 0 is always a code line.
        let top_patch = ParsedPatch::new(
            "diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1,1 +1,2 @@\n fn main() {}\n+let x = 1;\n",
        );
        assert_eq!(top_patch.split_meta[0].omitted_hint.as_deref(), Some(""));
        assert_eq!(top_patch.visible_split_rows, vec![1, 2]);

        // Verify synchronized horizontal scrolling clamps within [0, max_scroll].
        patch.h_scroll.set_pane_width(120.0);
        assert!(patch.h_scroll.max_scroll() > 0.0);
        assert!(patch.h_scroll.scroll_by(80.0));
        assert!((patch.h_scroll.offset() - 80.0).abs() < 0.5);
        assert!(patch.h_scroll.scroll_by(9999.0));
        assert!((patch.h_scroll.offset() - patch.h_scroll.max_scroll()).abs() < 0.5);
    }

    #[test]
    fn parsed_patch_handles_many_unclosed_js_hunks_and_precomputes_visible_blocks() {
        let mut diff = String::from(
            "diff --git a/pages/room/index.js b/pages/room/index.js\n--- a/pages/room/index.js\n+++ b/pages/room/index.js\n",
        );
        for i in 0..40 {
            let line_no = 100 + i * 200;
            diff.push_str(&format!(
                "@@ -{line_no},4 +{line_no},5 @@ class AiAgent {{\n"
            ));
            diff.push_str("   render() {\n");
            diff.push_str(&format!("-    if (oldCond_{i} && check({i})) {{\n"));
            diff.push_str(&format!("+    if (newCond_{i} && check({i})) {{\n"));
            diff.push_str(&format!("+      const fn_{i} = (arg = {{}}) => {{\n"));
            diff.push_str("       return this.doWork(\n");
        }
        diff.push_str("@@ -16110,4 +16179,4 @@ class AiAgent {\n");
        diff.push_str("     const quickButtonMessage = useMemo(\n");
        diff.push_str("-      () => oldFlag && this.getMessage(validMessages),\n");
        diff.push_str("+      () => newFlag && this.getMessage(validMessages),\n");
        diff.push_str("       [validMessages]\n");

        let started = std::time::Instant::now();
        let patch = ParsedPatch::for_path(&diff, Some(Path::new("pages/room/index.js")));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "ParsedPatch took too long: {:?}",
            started.elapsed()
        );
        assert_eq!(patch.diff_blocks.len(), 41);
        assert_eq!(patch.visible_diff_blocks.len(), patch.diff_blocks.len());
        // Unified and split rows both receive syntax spans without cross-hunk corruption.
        assert!((0..patch.lines.len()).any(|i| !patch.unified_syntax_cloned(i).is_empty()));
        assert!((0..patch.split_rows.len()).any(|i| {
            let (l, r) = patch.split_syntax_cloned(i);
            !l.is_empty() && !r.is_empty()
        }));
    }

    #[test]
    fn parsed_patch_async_defers_syntax_work_to_background_thread() {
        let diff = "diff --git a/demo.rs b/demo.rs\n--- a/demo.rs\n+++ b/demo.rs\n@@ -1,2 +1,2 @@\n-fn old_name() -> usize { 1 }\n+fn new_name() -> usize { 2 }\n";
        let (patch, job) = ParsedPatch::for_path_async(diff, Some(Path::new("demo.rs")));
        // Immediately after sync parse, structure is ready and syntax is not yet populated.
        assert_eq!(patch.diff_blocks.len(), 1);
        assert_eq!(patch.unified_block_rows.len(), 1);
        assert!(patch.syntax.borrow().is_none());
        assert!(patch.unified_syntax_cloned(4).is_empty());

        let job = job.expect("expected background syntax job");
        let syntax_result = std::thread::spawn(move || job.run())
            .join()
            .expect("background highlight thread panicked");
        *patch.syntax.borrow_mut() = Some(syntax_result);

        assert!(!patch.unified_syntax_cloned(4).is_empty());
        let (left_spans, right_spans) = patch.split_syntax_cloned(1);
        assert!(!left_spans.is_empty());
        assert!(!right_spans.is_empty());

        // Rehighlight keeps ParsedPatch intact and regenerates syntax spans for theme changes.
        let rejob = patch.prepare_rehighlight().expect("rehighlight job");
        let refreshed = rejob.run();
        *patch.syntax.borrow_mut() = Some(refreshed);
        assert!(!patch.unified_syntax_cloned(4).is_empty());
    }

    #[test]
    fn parsed_patch_truncates_huge_minified_lines_safely() {
        let huge = "const a = \"中文\";".repeat(400);
        let diff = format!(
            "diff --git a/bundle.js b/bundle.js\n--- a/bundle.js\n+++ b/bundle.js\n@@ -1,1 +1,1 @@\n-{huge}\n+{huge}1\n"
        );
        let patch = ParsedPatch::for_path(&diff, Some(Path::new("bundle.js")));
        assert!(
            patch
                .lines
                .iter()
                .all(|l| l.text.len() <= MAX_DIFF_DISPLAY_BYTES + 16)
        );
    }

    #[test]
    fn middle_truncate_branch_preserves_prefix_and_trailing_segment() {
        assert_eq!(middle_truncate_branch("origin/0.3", 26), "origin/0.3");
        assert_eq!(
            middle_truncate_branch("origin/feature/0.3_gfz_entFlash", 26),
            "origin/…/0.3_gfz_entFlash"
        );
        assert_eq!(
            middle_truncate_branch("origin/feature/0.3_gfz_dtRoute", 26),
            "origin/…/0.3_gfz_dtRoute"
        );
        // Very long first segment still keeps the complete trailing branch identifier.
        let shortened = middle_truncate_branch("company-remote/feature/0.3_gfz_dtRoute", 24);
        assert!(shortened.ends_with("/0.3_gfz_dtRoute"));
        assert!(shortened.chars().count() <= 24);
        // Single-segment long names keep most of the trailing part and stay UTF-8 safe.
        let zh = middle_truncate_branch("release_2026_全链路订单优化_最终版", 14);
        assert!(zh.ends_with("订单优化_最终版"));
        assert!(zh.chars().count() <= 14);
    }

    #[test]
    fn parsed_patch_block_indices_match_diff_apply_blocks_one_to_one() {
        let diff = concat!(
            "diff --git a/sample.js b/sample.js\n",
            "--- a/sample.js\n",
            "+++ b/sample.js\n",
            "@@ -1,5 +1,6 @@\n",
            " const a = 1;\n",
            "-const b = 2;\n",
            "+const b = 20;\n",
            "+const c = 30;\n",
            " const d = 4;\n",
            "-const removed = true;\n",
            " const e = 5;\n",
            "@@ -20,2 +21,2 @@\n",
            " keep();\n",
            "-oldEnd()\n",
            "\\ No newline at end of file\n",
            "+newEnd()\n",
            "\\ No newline at end of file\n",
        );
        let patch = ParsedPatch::for_path(diff, Some(Path::new("sample.js")));
        let apply_blocks = githalo::diff_apply::parse_diff_blocks(diff);
        assert_eq!(patch.diff_blocks.len(), apply_blocks.len());
        assert_eq!(patch.diff_blocks.len(), 3);

        for (idx, (mark, blk)) in patch
            .diff_blocks
            .iter()
            .zip(apply_blocks.iter())
            .enumerate()
        {
            assert_eq!(blk.index, idx);
            let mapped_kind = match blk.kind {
                githalo::diff_apply::DiffBlockKind::Modified => DiffBlockKind::Modified,
                githalo::diff_apply::DiffBlockKind::Added => DiffBlockKind::Added,
                githalo::diff_apply::DiffBlockKind::Removed => DiffBlockKind::Removed,
            };
            assert_eq!(mark.kind, mapped_kind);
            assert_eq!(patch.split_meta[mark.start_row].block_index, Some(idx));
            assert!(patch.split_meta[mark.start_row].is_first);
        }

        let unified_blocks: Vec<_> = patch
            .unified_block_starts
            .iter()
            .filter_map(|entry| *entry)
            .collect();
        assert_eq!(unified_blocks.len(), apply_blocks.len());
        for (idx, (u_idx, u_kind)) in unified_blocks.iter().enumerate() {
            assert_eq!(*u_idx, idx);
            assert_eq!(*u_kind, patch.diff_blocks[idx].kind);
        }
    }

    #[test]
    fn diff_scroll_uses_code_rows_not_viewport_heights() {
        let scroll = gpui::UniformListScrollHandle::new();
        let row = code_style::row_height_px();
        scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(-65.5 * row)));
        for height in [240., 780.] {
            scroll
                .0
                .borrow_mut()
                .last_item_size
                .get_or_insert_default()
                .item
                .height = px(height);
            assert_eq!(first_visible_diff_row(&scroll), 65);
        }
    }

    #[test]
    fn layout_switch_preserves_source_line_and_top_of_diff() {
        let (patch, _) = PatchData::parse(
            "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -51,4 +51,4 @@\n one\n-old\n+new\n three\n four\n",
            None, 4
        ).finish();
        let unified = patch.row_for_new_line(53, false, false).unwrap();
        let split = patch.row_for_new_line(53, true, true).unwrap();
        assert_eq!(patch.map_layout_row(unified, false, true), Some(split));
        assert_eq!(patch.map_layout_row(split, true, false), Some(unified));
        assert_eq!(patch.map_layout_row(0, true, false), Some(0));
        assert_eq!(patch.map_layout_row(usize::MAX, false, true), None);
    }

    #[test]
    fn fullscreen_line_index_matches_linear_lookup_across_deletions_and_headers() {
        // Deletions can send the next line number backwards, even at a chunk boundary.
        let mut diff = String::from("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1,220 +1,160 @@\n");
        for row in 1..=220 {
            diff.push_str(if (50..110).contains(&row) {
                "-gone\n"
            } else {
                " same\n"
            });
        }
        diff.push_str("@@ -260,2 +200,3 @@\n same\n+new\n same\n");
        let (patch, _) = PatchData::parse(&diff, None, 4).finish();
        for line in 1..=275 {
            let full = patch
                .visible_split_rows
                .iter()
                .position(|&i| split_number(&patch.split_rows[i]).is_some_and(|n| n >= line))
                .or_else(|| patch.visible_split_rows.len().checked_sub(1));
            let split = patch
                .split_rows
                .iter()
                .position(|r| split_number(r).is_some_and(|n| n >= line))
                .or_else(|| patch.split_rows.len().checked_sub(1));
            let unified = patch
                .lines
                .iter()
                .position(|r| unified_number(r).is_some_and(|n| n >= line))
                .or_else(|| patch.lines.len().checked_sub(1));
            assert_eq!(patch.row_for_new_line(line, true, true), full);
            assert_eq!(patch.row_for_new_line(line, true, false), split);
            assert_eq!(patch.row_for_new_line(line, false, false), unified);
        }
        assert_eq!(patch.row_for_new_line(0, true, false), None);
    }

    #[test]
    fn fullscreen_prefers_the_change_at_or_after_the_current_viewport() {
        let (patch, _) = PatchData::parse(
            "@@ -36,2 +36,3 @@\n a\n+first\n b\n@@ -77,1 +78,2 @@\n c\n+second\n",
            None,
            4,
        )
        .finish();
        for split in [true, false] {
            assert_eq!(patch.change_line_at(0, split), Some(37));
            assert_eq!(patch.change_line_at(usize::MAX, split), Some(79));
        }
    }

    #[test]
    fn omitted_target_lines_and_row_lookup_work_across_full_and_compact_diffs() {
        let compact = concat!(
            "diff --git a/demo.rs b/demo.rs\n",
            "--- a/demo.rs\n",
            "+++ b/demo.rs\n",
            "@@ -10,3 +10,3 @@ fn alpha()\n",
            " ctx10\n",
            "-old11\n",
            "+new11\n",
            " ctx12\n",
            "@@ -30,3 +30,3 @@ fn beta()\n",
            " ctx30\n",
            "-old31\n",
            "+new31\n",
            " ctx32\n",
        );
        let compact_patch = ParsedPatch::for_path(compact, Some(Path::new("demo.rs")));
        let omitted_split_lines: Vec<usize> = compact_patch
            .split_meta
            .iter()
            .filter_map(|m| m.omitted_target_line)
            .collect();
        assert_eq!(omitted_split_lines, vec![10, 30]);

        let omitted_unified_lines: Vec<usize> = compact_patch
            .lines
            .iter()
            .filter_map(|l| l.omitted_target_line)
            .collect();
        assert_eq!(omitted_unified_lines, vec![10, 30]);

        let full = concat!(
            "diff --git a/demo.rs b/demo.rs\n",
            "--- a/demo.rs\n",
            "+++ b/demo.rs\n",
            "@@ -1,6 +1,6 @@\n",
            " line1\n",
            " line2\n",
            "-old3\n",
            "+new3\n",
            " line4\n",
            " line5\n",
            " line6\n",
        );
        let full_patch = ParsedPatch::for_path(full, Some(Path::new("demo.rs")));
        // 顶行 `@@ -1,6 +1,6 @@` 在 visible_split_rows 中被隐藏，第 0 行即为源码第 1 行。
        let first_vis = full_patch.visible_split_rows[0];
        assert!(matches!(
            full_patch.split_rows[first_vis],
            SplitDiffRow::Pair { ref right, .. } if right.line_no == Some(1)
        ));
        assert!(
            full_patch
                .split_meta
                .iter()
                .all(|m| m.omitted_target_line.is_none())
        );

        let split_vis_row = full_patch.row_for_new_line(4, true, true).unwrap();
        let raw_idx = full_patch.visible_split_rows[split_vis_row];
        assert!(matches!(
            full_patch.split_rows[raw_idx],
            SplitDiffRow::Pair { ref right, .. } if right.line_no == Some(4)
        ));

        let unified_row = full_patch.row_for_new_line(4, false, false).unwrap();
        assert_eq!(full_patch.lines[unified_row].new, Some(4));
        // 超出总行数的目标行回退末行。
        assert_eq!(
            full_patch.row_for_new_line(999, true, true),
            Some(full_patch.visible_split_rows.len() - 1)
        );
    }

    #[test]
    fn unified_blocks_cover_all_change_kinds() {
        // Unified 标尺块覆盖修改、新增、删除三类差异，并与起始行索引一一对应。
        let raw = concat!(
            "diff --git a/demo.rs b/demo.rs\n",
            "--- a/demo.rs\n",
            "+++ b/demo.rs\n",
            "@@ -1,8 +1,8 @@\n",
            " ctx1\n",
            "-old2\n",
            "+new2a\n",
            "+new2b\n",
            " ctx3\n",
            "+added4\n",
            " ctx5\n",
            "-removed6\n",
            " ctx7\n",
        );
        let patch = ParsedPatch::for_path(raw, Some(Path::new("demo.rs")));
        assert_eq!(patch.unified_diff_blocks.len(), 3);
        assert_eq!(
            patch
                .unified_diff_blocks
                .iter()
                .map(|b| b.kind)
                .collect::<Vec<_>>(),
            vec![
                DiffBlockKind::Modified,
                DiffBlockKind::Added,
                DiffBlockKind::Removed,
            ]
        );
        assert_eq!(
            patch
                .unified_diff_blocks
                .iter()
                .map(|b| b.start_row)
                .collect::<Vec<_>>(),
            patch.unified_block_rows
        );
        assert!(patch.unified_diff_blocks[0].end_row > patch.unified_diff_blocks[0].start_row);
    }

    #[test]
    fn diff_text_selection_and_copy_extraction_work_across_modes() {
        let raw = concat!(
            "diff --git a/demo.rs b/demo.rs\n",
            "--- a/demo.rs\n",
            "+++ b/demo.rs\n",
            "@@ -1,4 +1,6 @@\n",
            " let header = \"标题\";\n",
            "-let old_val = 1;\n",
            "+let new_val = \"你好世界\";\n",
            "+let extra_one = 2;\n",
            "+let extra_two = 3;\n",
            " let tail = 9;\n",
        );
        let patch = ParsedPatch::for_path(raw, Some(Path::new("demo.rs")));

        // 1. 分侧选区：左栏跨过对侧新增的 2 行 Empty 对齐占位，复制时自动过滤空行且正确切分 UTF-8。
        let split_first = patch.visible_split_rows[0];
        let split_last = *patch.visible_split_rows.last().unwrap();
        let right_end = patch
            .text_for_row(DiffSelectionSide::SplitRight, split_last)
            .unwrap()
            .len();
        patch.selection.set_range(
            DiffSelectionSide::SplitLeft,
            DiffTextPos {
                row: split_first,
                byte: 0,
            },
            DiffTextPos {
                row: split_last,
                byte: patch
                    .text_for_row(DiffSelectionSide::SplitLeft, split_last)
                    .unwrap()
                    .len(),
            },
        );
        assert_eq!(
            patch.selected_text().as_deref(),
            Some("let header = \"标题\";\nlet old_val = 1;\nlet tail = 9;")
        );

        // 反向全选右侧（anchor > head）也应按顺序完整提取。
        patch.selection.set_range(
            DiffSelectionSide::SplitRight,
            DiffTextPos {
                row: split_last,
                byte: right_end,
            },
            DiffTextPos {
                row: split_first,
                byte: 0,
            },
        );
        assert_eq!(
            patch.selected_text().as_deref(),
            Some(
                "let header = \"标题\";\nlet new_val = \"你好世界\";\nlet extra_one = 2;\nlet extra_two = 3;\nlet tail = 9;"
            )
        );

        // 右侧选中包含中文的单行局部切片。
        let chinese_row = patch
            .visible_split_rows
            .iter()
            .copied()
            .find(|&r| {
                patch
                    .text_for_row(DiffSelectionSide::SplitRight, r)
                    .is_some_and(|t| t.contains("你好世界"))
            })
            .unwrap();
        let line_str = patch
            .text_for_row(DiffSelectionSide::SplitRight, chinese_row)
            .unwrap();
        let cn_start = line_str.find("你好").unwrap();
        let cn_end = cn_start + "你好世界".len();
        patch.selection.set_range(
            DiffSelectionSide::SplitRight,
            DiffTextPos {
                row: chinese_row,
                byte: cn_start,
            },
            DiffTextPos {
                row: chinese_row,
                byte: cn_end,
            },
        );
        assert_eq!(patch.selected_text().as_deref(), Some("你好世界"));

        // 2. Unified 单行部分选、单行从头选与跨多行选（跳过 diff 头与行首 `+`/`-`/` ` 标记）。
        let u_first_code = patch
            .lines
            .iter()
            .position(|l| l.text.as_ref() == " let header = \"标题\";")
            .unwrap();
        let u_last_code = patch.lines.len() - 1;
        // 从第 0 字节开始选中整行：自动剥离前导 `' '`。
        patch.selection.set_range(
            DiffSelectionSide::Unified,
            DiffTextPos {
                row: u_first_code,
                byte: 0,
            },
            DiffTextPos {
                row: u_first_code,
                byte: patch.lines[u_first_code].text.len(),
            },
        );
        assert_eq!(
            patch.selected_text().as_deref(),
            Some("let header = \"标题\";")
        );

        // 单行行中子串提取：保留精确切片。
        let header_pos = patch.lines[u_first_code].text.find("header").unwrap();
        patch.selection.set_range(
            DiffSelectionSide::Unified,
            DiffTextPos {
                row: u_first_code,
                byte: header_pos,
            },
            DiffTextPos {
                row: u_first_code,
                byte: header_pos + "header".len(),
            },
        );
        assert_eq!(patch.selected_text().as_deref(), Some("header"));

        // 全选 Unified。
        assert!(patch.select_all_for_side(DiffSelectionSide::Unified));
        assert_eq!(
            patch.selected_text().as_deref(),
            Some(
                "let header = \"标题\";\nlet old_val = 1;\nlet new_val = \"你好世界\";\nlet extra_one = 2;\nlet extra_two = 3;\nlet tail = 9;"
            )
        );
        assert!(u_last_code > u_first_code);

        // 全选左右侧并验证 Empty 跳过。
        assert!(patch.select_all_for_side(DiffSelectionSide::SplitLeft));
        assert_eq!(
            patch.selected_text().as_deref(),
            Some("let header = \"标题\";\nlet old_val = 1;\nlet tail = 9;")
        );

        // 3. 分词边界检测（英文、中文、空白与标点）。
        let sample = "let 值_one = 42;";
        assert_eq!(
            &sample[diff_word_bounds_at(sample, 1).0..diff_word_bounds_at(sample, 1).1],
            "let"
        );
        let cn_idx = sample.find("值_one").unwrap();
        assert_eq!(
            &sample[diff_word_bounds_at(sample, cn_idx).0..diff_word_bounds_at(sample, cn_idx).1],
            "值_one"
        );
        let eq_idx = sample.find('=').unwrap();
        assert_eq!(
            &sample[diff_word_bounds_at(sample, eq_idx).0..diff_word_bounds_at(sample, eq_idx).1],
            "="
        );

        // 4. 选区与语法/词差异高亮融合：有序不重叠且选区背景优先。
        let text = "fn demo_fn()";
        let spans = vec![SyntaxSpan {
            start: 0,
            end: 2,
            color: 0xff0000,
            bold: true,
            italic: false,
        }];
        let runs = merge_diff_highlights(
            text,
            &spans,
            Some(3..10),
            Some(1..8),
            theme().diff_added_word_bg,
            theme().text,
        );
        let mut cursor = 0usize;
        for (range, style) in &runs {
            assert_eq!(range.start, cursor);
            assert!(range.end > range.start);
            assert!(text.is_char_boundary(range.start) && text.is_char_boundary(range.end));
            if range.start >= 1 && range.end <= 8 {
                assert_eq!(
                    style.background_color,
                    Some(rgb(theme().editor_selection_bg).into())
                );
            }
            cursor = range.end;
        }
        assert_eq!(cursor, text.len());
    }

    #[test]
    fn tab_size_expands_tabs_and_records_ranges_while_copy_stays_clean() {
        let diff = "diff --git a/tab.rs b/tab.rs\n--- a/tab.rs\n+++ b/tab.rs\n@@ -1,1 +1,2 @@\n \tfn a() {}\n+\tlet\tx = 1;  \n";

        let p2 = ParsedPatch::for_path_with_tab_size(diff, Some(Path::new("tab.rs")), 2);
        assert_eq!(p2.tab_size, 2);
        assert_eq!(
            p2.text_for_row(DiffSelectionSide::SplitRight, 1).as_deref(),
            Some("  fn a() {}")
        );
        assert_eq!(
            p2.text_for_row(DiffSelectionSide::SplitRight, 2).as_deref(),
            Some("  let x = 1;  ")
        );
        let SplitDiffRow::Pair { right, .. } = &p2.split_rows[2] else {
            panic!("expected split pair row");
        };
        assert_eq!(right.tab_ranges, vec![0..2, 5..6]);
        // Unified 行首前导 `+` 之后从列 0 计算制表位，对应字节平移 +1。
        assert_eq!(p2.lines[5].tab_ranges, vec![1..3, 6..7]);

        let p8 = ParsedPatch::for_path_with_tab_size(diff, Some(Path::new("tab.rs")), 8);
        assert_eq!(p8.tab_size, 8);
        assert_eq!(
            p8.text_for_row(DiffSelectionSide::SplitRight, 2).as_deref(),
            Some("        let     x = 1;  ")
        );

        // 即使全局开启空白符可视化，选中复制文本也绝不包含装饰圆点或箭头。
        let _guard = code_style::test_lock();
        let mut snap = code_style::CodeStyleSnapshot {
            show_whitespace: true,
            ..Default::default()
        };
        code_style::apply_code_style(&snap);
        assert!(p2.select_all_for_side(DiffSelectionSide::SplitRight));
        let copied = p2.selected_text().unwrap();
        assert!(!copied.contains('·'));
        assert!(!copied.contains('→'));
        assert_eq!(copied, "  fn a() {}\n  let x = 1;  ");

        // 字号增大时 SplitHScroll 的最大滚动距离同步扩大，无需重建 ParsedPatch。
        p2.h_scroll.set_pane_width(60.0);
        let max_at_13 = p2.h_scroll.max_scroll();
        snap.font_size = 20;
        code_style::apply_code_style(&snap);
        let max_at_20 = p2.h_scroll.max_scroll();
        assert!(max_at_20 > max_at_13);
        code_style::apply_code_style(&code_style::CodeStyleSnapshot::default());
    }
}
