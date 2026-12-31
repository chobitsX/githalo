//! A repository total opens a single-branch review. The list is a read-only
//! snapshot; every selection requests a separate, validated Git preview.
use super::components::*;
use super::incoming_commits::{self, IncomingList, Placement};
use super::operations::ReviewDialog;
use super::overlay::{Dialog, Overlay, dialog_heading};
use super::scrollbar::ListScrollbar;
use super::{DesktopView, TextField, text_field};
use githalo::branch_ops::{
    PullStrategy, RemoteOperation,
    sync::{BranchDelta, BranchSummary},
};
use githalo::i18n::msg;
use githalo::workspace::{Action, DailyAction, ReviewKind};
use githalo::worktree::WorktreeTarget;
use githalo::{tr, tr_format};
use gpui::{
    AnyElement, Context, Div, Entity, FontWeight, Pixels, Role, UniformListScrollHandle, Window,
    div, prelude::*, px, rgb, uniform_list,
};
use std::sync::Arc;

const MAX_VISIBLE_ROWS: usize = 5;
const ROW_HEIGHT: f32 = 35.;
const COUNT_WIDTH: f32 = 75.;
const SCROLLBAR_WIDTH: f32 = 12.;

fn count_label(op: RemoteOperation) -> &'static str {
    match op {
        RemoteOperation::Pull => tr!(SYNC_PICKER_PULL),
        RemoteOperation::Push => tr!(SYNC_PICKER_PUSH),
    }
}

struct Matches {
    indices: Vec<usize>,
    commits: u64,
}

pub(super) struct BranchPicker {
    summary: Arc<BranchSummary>,
    direction: RemoteOperation,
    selected: Option<usize>,
    search: Entity<TextField>,
    matches: Option<Arc<Matches>>,
    filtering: Option<gpui::Task<()>>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
    pub(super) incoming: IncomingList,
    details: gpui::ScrollHandle,
}

fn kind_for(
    op: RemoteOperation,
    selected: Option<&BranchDelta>,
    default: PullStrategy,
) -> ReviewDialog {
    let branch_ref = selected.filter(|b| !b.current).map(|b| b.reference.clone());
    match op {
        RemoteOperation::Pull => ReviewDialog::Pull {
            strategy: default,
            branch_ref,
        },
        RemoteOperation::Push => ReviewDialog::Push {
            force_with_lease: false,
            up_to: None,
            branch_ref,
        },
    }
}

impl BranchPicker {
    fn reset_scroll(&mut self) {
        self.scroll = UniformListScrollHandle::new();
        self.scrollbar = ListScrollbar::default();
    }

    fn selected(&self) -> Option<&BranchDelta> {
        self.selected.and_then(|i| self.summary.branches.get(i))
    }

    pub(super) fn can_confirm(&self, view: &DesktopView, kind: &ReviewDialog) -> bool {
        if self.filtering.is_some()
            || !view.daily_can_write()
            || !view.workspace.can_review_summary(&self.summary)
        {
            return false;
        }
        let Some(entry) = self.selected() else {
            return false;
        };
        let Some(review) = view.workspace.daily.review.as_ref() else {
            return false;
        };
        let ReviewKind::Remote(preview) = &review.kind else {
            return false;
        };
        preview.kind() == self.direction
            && !entry.occupied
            && !(self.direction == RemoteOperation::Push && entry.push_diverged)
            && kind.matches(&self.summary.target, review)
            && entry.matches(preview)
            && !kind.blocked_fast_forward(review)
            && (preview.is_current_branch() || !preview.is_known_diverged())
    }

    fn indices(&self) -> &[usize] {
        self.matches
            .as_ref()
            .map_or_else(|| self.summary.candidates(self.direction), |m| &m.indices)
    }
}

fn filter_branches(summary: &BranchSummary, op: RemoteOperation, query: &str) -> Matches {
    let mut commits = 0u64;
    let indices = summary
        .candidates(op)
        .iter()
        .copied()
        .filter(|&i| {
            let b = &summary.branches[i];
            let found = b.name.to_lowercase().contains(query)
                || b.destination(op)
                    .is_some_and(|d| d.label.to_lowercase().contains(query));
            if found {
                commits = commits.saturating_add(b.count(op));
            }
            found
        })
        .collect();
    Matches { indices, commits }
}

impl DesktopView {
    pub(super) fn open_branch_sync(
        &mut self,
        summary: Arc<BranchSummary>,
        direction: RemoteOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.workspace.can_review_summary(&summary) || summary.candidates(direction).is_empty()
        {
            return;
        }
        let search =
            cx.new(|cx| TextField::search(msg::SYNC_PICKER_FILTER, cx).with_char_limit(120));
        cx.subscribe(&search, |view, field, _: &text_field::Changed, cx| {
            let Some(Overlay::Dialog(Dialog::GitReview {
                picker: Some(p), ..
            })) = &mut view.overlay
            else {
                return;
            };
            if p.search != field {
                return;
            }
            let query = field.read(cx).text().trim().to_lowercase();
            p.filtering = None;
            p.selected = None;
            p.reset_scroll();
            view.workspace
                .dispatch(Action::Daily(DailyAction::CancelReview));
            if query.is_empty() {
                p.matches = None;
            } else {
                let snapshot = p.summary.clone();
                let op = p.direction;
                p.filtering = Some(cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(70))
                        .await;
                    let results = cx
                        .background_spawn(async move { filter_branches(&snapshot, op, &query) })
                        .await;
                    let _ = weak.update(cx, |view, cx| {
                        if let Some(Overlay::Dialog(Dialog::GitReview {
                            picker: Some(p), ..
                        })) = &mut view.overlay
                            && p.search == field
                            && p.direction == op
                        {
                            p.matches = Some(Arc::new(results));
                            p.filtering = None;
                            cx.notify();
                        }
                    });
                }));
            }
            cx.notify();
        })
        .detach();
        let target = summary.target.clone();
        let picker = BranchPicker {
            summary,
            direction,
            selected: None,
            search,
            matches: None,
            filtering: None,
            scroll: UniformListScrollHandle::new(),
            scrollbar: ListScrollbar::default(),
            incoming: IncomingList::default(),
            details: gpui::ScrollHandle::default(),
        };
        self.open_confirmation(
            Dialog::GitReview {
                kind: kind_for(direction, None, self.default_pull_strategy),
                target,
                picker: Some(Box::new(picker)),
                remote: None,
            },
            window,
            cx,
        );
        self.choose_sync_direction(direction, cx);
    }

    fn choose_sync_direction(&mut self, op: RemoteOperation, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            picker: Some(p),
            kind,
            ..
        })) = &mut self.overlay
        else {
            return;
        };
        if p.summary.candidates(op).is_empty() {
            return;
        }
        self.workspace
            .dispatch(Action::Daily(DailyAction::CancelReview));
        p.direction = op;
        p.selected = None;
        p.filtering = None;
        p.matches = None;
        p.reset_scroll();
        p.details.set_offset(Default::default());
        p.search
            .update(cx, |s, cx| s.restore_text(String::new(), cx));
        *kind = kind_for(op, None, self.default_pull_strategy);
        if let [index] = p.summary.candidates(op) {
            let i = *index;
            self.select_sync_branch(i, cx);
        }
        cx.notify();
    }

    fn select_sync_branch(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            picker: Some(p),
            kind,
            ..
        })) = &mut self.overlay
        else {
            return;
        };
        let Some(entry) = p.summary.branches.get(index) else {
            return;
        };
        if p.filtering.is_some()
            || !self.workspace.can_review_summary(&p.summary)
            || entry.count(p.direction) == 0
        {
            return;
        }
        self.workspace
            .dispatch(Action::Daily(DailyAction::CancelReview));
        if p.selected.replace(index) != Some(index) {
            p.incoming.reset_scroll();
            p.details.set_offset(Default::default());
        }
        p.incoming.restart(cx);
        *kind = kind_for(p.direction, Some(entry), self.default_pull_strategy);
        if !entry.occupied && !(p.direction == RemoteOperation::Push && entry.push_diverged) {
            self.workspace
                .dispatch(Action::Daily(DailyAction::PrepareBranchSync {
                    summary: p.summary.clone(),
                    index,
                    kind: p.direction,
                }));
        }
        self.workspace
            .dispatch(Action::Daily(DailyAction::ReadSyncCommits {
                kind: p.direction,
                summary: p.summary.clone(),
                index,
            }));
        cx.notify();
    }

    fn sync_table_row(
        &self,
        entry: &BranchDelta,
        index: usize,
        op: RemoteOperation,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme();
        let Some(dest) = entry.destination(op) else {
            return div().into_any_element();
        };
        let count = entry.count(op);
        let (sign, color) = match op {
            RemoteOperation::Pull => ("↓", t.link),
            RemoteOperation::Push => ("↑", t.success),
        };
        let hint = tr_format!(
            SyncPickerRow,
            name = entry.name,
            destination = dest.label,
            direction = count_label(op),
            count
        );
        div()
            .id(("repo-branch-choice", index))
            .role(Role::Button)
            .aria_label(hint.clone())
            .aria_selected(selected)
            .when(entry.name.len() > 19 || dest.label.len() > 24, |row| {
                row.tooltip(tooltip(hint))
            })
            .h(px(ROW_HEIGHT))
            .w_full()
            .px(px(8.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_l_2()
            .border_color(gpui::transparent_black())
            .text_size(px(12.5))
            .cursor_pointer()
            .tab_index(0)
            .when(selected, |row| {
                row.bg(rgb(t.brand_bg)).border_color(rgb(t.brand))
            })
            .map(|b| Control::new(b, true, Tone::choice(selected)))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .items_center()
                    .child(
                        elide(entry.name.clone())
                            .text_ellipsis_middle()
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .when(entry.current, |row| {
                        row.child(pill(
                            tr!(COMMON_CURRENT_REVIEW),
                            t.brand_bg,
                            t.brand_border,
                            t.brand_text,
                        ))
                    })
                    .when(entry.occupied, |row| {
                        row.child(pill(
                            tr!(SYNC_PICKER_TAKEN),
                            t.warn_bg,
                            t.warn_border,
                            t.warning,
                        ))
                    }),
            )
            .child(
                elide(dest.label.clone())
                    .text_ellipsis_middle()
                    .flex_1()
                    .text_color(rgb(t.muted)),
            )
            .child(
                div()
                    .w(px(COUNT_WIDTH))
                    .flex_shrink_0()
                    .text_right()
                    .text_color(rgb(color))
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{sign}{count}")),
            )
            .on_click(cx.listener(move |view, _, _, cx| view.select_sync_branch(index, cx)))
            .into_any_element()
    }

    pub(super) fn branch_sync_dialog(
        &self,
        kind: &ReviewDialog,
        target: &WorktreeTarget,
        p: &BranchPicker,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let summary = &p.summary;
        let pull = p.direction == RemoteOperation::Pull;
        let current = self.workspace.can_review_summary(summary);
        let ready = current && p.can_confirm(self, kind);
        let title = if pull {
            tr!(REVIEW_PULL_PREVIEW)
        } else {
            tr!(REVIEW_PUSH_PREVIEW)
        };
        let op_button = |op, n, label: &'static str, sign: &'static str, cx: &mut Context<Self>| {
            let active = p.direction == op;
            let text = format!("{label}  {sign}{n}");
            div()
                .id(("sync-direction", op as usize))
                .role(Role::Button)
                .aria_label(text.clone())
                .aria_selected(active)
                .border_b_2()
                .px(px(10.))
                .py(px(7.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if active {
                    t.brand_text
                } else if n == 0 {
                    t.subtle
                } else {
                    t.muted
                }))
                .border_color(if active {
                    rgb(t.brand).into()
                } else {
                    gpui::transparent_black()
                })
                .map(|b| Control::new(b, n > 0 && !active, Tone::choice(active)))
                .when(n > 0 && !active, |tab| {
                    tab.tab_index(0).cursor_pointer().on_click(
                        cx.listener(move |view, _, _, cx| view.choose_sync_direction(op, cx)),
                    )
                })
                .child(text)
        };
        let count = p.indices().len();
        let total = summary.candidates(p.direction).len();
        // Keep both tabs, the search field and the confirmation controls
        // stationary when changing direction or narrowing a search.
        let capacity = summary
            .candidates(RemoteOperation::Pull)
            .len()
            .max(summary.candidates(RemoteOperation::Push).len());
        let available_rows = ((height * 0.27) / px(ROW_HEIGHT)).floor() as usize;
        let rows = capacity.min(available_rows.clamp(2, MAX_VISIBLE_ROWS));
        let list_height = px(ROW_HEIGHT * rows as f32);
        let reserve_scrollbar = capacity > rows;
        let commits = if pull {
            summary.totals.behind
        } else {
            summary.totals.ahead
        };
        let stats = if let Some(m) = &p.matches {
            tr_format!(SyncPickerMatched, count, total, commits = m.commits)
        } else {
            tr_format!(SyncPickerTotal, count, commits)
        };
        let op = p.direction;
        let matched = p.matches.clone();
        let selected = p.selected;
        let data = p.summary.clone();
        let list = uniform_list(
            "branch-sync-list",
            count,
            cx.processor(move |view, range: std::ops::Range<usize>, _, cx| {
                let keys = matched
                    .as_ref()
                    .map_or_else(|| data.candidates(op), |m| &m.indices);
                range
                    .filter_map(|i| {
                        let &idx = keys.get(i)?;
                        Some(view.sync_table_row(
                            &data.branches[idx],
                            idx,
                            op,
                            Some(idx) == selected,
                            cx,
                        ))
                    })
                    .collect()
            }),
        )
        .track_scroll(&p.scroll)
        .h_full()
        .flex_1()
        .min_w_0();
        let list = div()
            .flex()
            .h(list_height)
            .flex_shrink_0()
            .child(list)
            // The details around this list can scroll too. Move only the list.
            .when(count > rows, |row| {
                row.on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            })
            .when(reserve_scrollbar, |row| {
                let track = div().w(px(SCROLLBAR_WIDTH)).flex_shrink_0().h_full();
                if count > rows {
                    row.child(p.scrollbar.render(
                        track.id("branch-sync-scrollbar"),
                        p.scroll.clone(),
                        |_, _| {},
                        |_| None,
                    ))
                } else {
                    row.child(track)
                }
            });
        let name = target
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .flex_shrink_0()
            .child(dialog_heading(title))
            .child(
                elide(name)
                    .text_ellipsis_middle()
                    .flex_1()
                    .text_color(rgb(t.muted)),
            )
            .child(
                div()
                    .text_color(rgb(t.subtle))
                    .text_size(px(11.))
                    .child(tr!(SYNC_PICKER_LOCAL)),
            )
            .child(
                icon_button("close-branch-sync", Icon::Close, tr!(COMMON_CLOSE))
                    .size(px(24.))
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
            );
        let table = div()
            .flex()
            .flex_col()
            .min_w_0()
            .flex_shrink_0()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .border_b_1()
                    .border_color(rgb(t.border))
                    .child(op_button(
                        RemoteOperation::Pull,
                        summary.totals.behind,
                        tr!(COMMON_PULL),
                        "↓",
                        cx,
                    ))
                    .child(op_button(
                        RemoteOperation::Push,
                        summary.totals.ahead,
                        tr!(COMMON_PUSH),
                        "↑",
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(elide(stats).text_size(px(11.5)).text_color(rgb(t.muted))),
            )
            .when(capacity > MAX_VISIBLE_ROWS, |body| {
                body.child(p.search.clone())
            })
            .child(
                div()
                    .flex()
                    .when(reserve_scrollbar, |header| header.mr(px(SCROLLBAR_WIDTH)))
                    .px(px(8.))
                    .gap(px(8.))
                    .py(px(3.))
                    .text_color(rgb(t.muted))
                    .text_size(px(11.))
                    .child(div().flex_1().child(tr!(REVIEW_LOCAL_BRANCH)))
                    .child(div().flex_1().child(if pull {
                        tr!(SYNC_PICKER_UPSTREAM)
                    } else {
                        tr!(SYNC_PICKER_DESTINATION)
                    }))
                    .child(
                        div()
                            .w(px(COUNT_WIDTH))
                            .flex_shrink_0()
                            .text_right()
                            .child(count_label(op)),
                    ),
            )
            .when(count > 0, |body| body.child(list))
            .when(count == 0, |body| {
                body.child(
                    div()
                        .h(list_height)
                        .p(px(14.))
                        .text_color(rgb(t.subtle))
                        .child(tr!(SYNC_PICKER_EMPTY)),
                )
            });
        let entry = p.selected();
        let chosen = entry.and_then(|e| e.destination(op).map(|d| (e, d)));
        let daily = &self.workspace.daily;
        let (line, note, warning) = if !current {
            (
                tr!(SYNC_PICKER_STALE).to_owned(),
                tr!(SYNC_PICKER_LOCAL).to_owned(),
                true,
            )
        } else if let Some((entry, dest)) = chosen {
            let route = if pull {
                format!("{}  →  {}", dest.label, entry.name)
            } else {
                format!("{}  →  {}", entry.name, dest.label)
            };
            let (note, warn) = if entry.occupied {
                (tr!(SYNC_PICKER_OCCUPIED).to_owned(), true)
            } else if !pull && entry.push_diverged {
                (tr!(SYNC_PICKER_PUSH_DIVERGED).to_owned(), true)
            } else if daily.preparing {
                (
                    tr!(REVIEW_LOADING_OPERATION_PREVIEW_ACTION).to_owned(),
                    false,
                )
            } else if let Some(error) = &daily.error {
                (error.clone(), true)
            } else if let Some(ReviewKind::Remote(preview)) = daily.review.as_ref().map(|r| &r.kind)
            {
                if !pull {
                    (
                        tr_format!(
                            SyncPickerPushNote,
                            destination = dest.label,
                            count = entry.counts.ahead
                        ),
                        false,
                    )
                } else if !entry.current && preview.is_known_diverged() {
                    (tr!(SYNC_PICKER_BRANCH_DIVERGED).to_owned(), true)
                } else if !entry.current {
                    (tr_format!(SyncPickerFf, name = entry.name), false)
                } else if preview.is_known_diverged() {
                    (
                        if ready {
                            tr!(REVIEW_DIVERGED)
                        } else {
                            tr!(REVIEW_FF_DIVERGED)
                        }
                        .to_owned(),
                        true,
                    )
                } else {
                    (tr!(SYNC_PICKER_CURRENT).to_owned(), false)
                }
            } else {
                (
                    tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).to_owned(),
                    true,
                )
            };
            (route, note, warn)
        } else {
            (
                tr!(SYNC_PICKER_CHOOSE).to_owned(),
                tr!(SYNC_PICKER_HINT).to_owned(),
                false,
            )
        };
        let compact = height < px(560.);
        let details = div()
            .flex()
            .flex_col()
            .justify_center()
            .min_h(px(if compact { 48. } else { 88. }))
            .p(px(if compact { 5. } else { 10. }))
            .gap(px(if compact { 2. } else { 5. }))
            .rounded(px(7.))
            .border_1()
            .border_color(rgb(if warning { t.warn_border } else { t.border }))
            .bg(rgb(if warning { t.warn_bg } else { t.card }))
            .child(
                elide(line)
                    .text_ellipsis_middle()
                    .when(compact, |line| line.text_size(px(12.)))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(if warning { t.warning } else { t.muted }))
                    .child(note),
            );
        // Below the branch details if both fit. In a short window it follows them
        // in the scrolling area instead, so it cannot hide a warning. Both tabs
        // keep the same height either way, so the footer does not move.
        let content_height = height - px(152.);
        let search = if capacity > MAX_VISIBLE_ROWS { 34. } else { 0. };
        let partial = if summary.incomplete { 8. } else { 0. };
        // Text around the branch rows, with three lines for the note.
        let lines = if summary.incomplete { 7. } else { 6. };
        let text = px(lines * 1.22 * 16. * self.ui_scale as f32 / 100.);
        let reserved = list_height + text + px(152. + 66. + 10. + search + partial);
        let incoming_rows = incoming_commits::visible_rows(height, reserved);
        let incoming_height = incoming_commits::panel_height(incoming_rows);
        let below = reserved + incoming_height <= height;
        let incoming = {
            let range = entry.and_then(|e| e.review_range(op));
            incoming_commits::panel(
                range.and_then(|range| daily.incoming_range(&range)),
                incoming_commits::PanelSource {
                    known: entry.map(|e| e.count(op)),
                    op,
                    fetches: chosen.is_some_and(|(_, dest)| dest.remote != "."),
                    compare: entry
                        .filter(|_| pull)
                        .and_then(|e| super::branch_compare::BranchPair::picker(target.clone(), e)),
                },
                &p.incoming,
                cx,
                if below {
                    Placement::Below(incoming_rows)
                } else {
                    Placement::Inline
                },
            )
        };
        let (inline, incoming) = if below {
            (None, Some(incoming))
        } else {
            (Some(incoming), None)
        };
        let strategy = pull && entry.is_some_and(|e| e.current);
        let footer = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .min_h(px(31.))
            .when(strategy, |bar| bar.child(sync_strategies(kind, cx)))
            .when_some(
                entry.filter(|e| !pull && !e.occupied && current),
                |bar, e| {
                    let branch = (!e.current).then(|| e.reference.clone());
                    let summary = p.summary.clone();
                    bar.child(
                        text_button("change-sync-remote", tr!(PUSH_TARGET_CHANGE), false).on_click(
                            cx.listener(move |v, _, w, cx| {
                                if v.workspace.can_review_summary(&summary) {
                                    v.workspace
                                        .dispatch(Action::Daily(DailyAction::CancelReview));
                                    v.prepare_remote_for_branch(
                                        RemoteOperation::Push,
                                        branch.clone(),
                                        w,
                                        cx,
                                    );
                                }
                            }),
                        ),
                    )
                },
            )
            .when_some(entry.filter(|_| !strategy), |bar, e| {
                bar.child(
                    elide(tr_format!(
                        SyncPickerSelection,
                        name = e.name,
                        count = e.count(op)
                    ))
                    .text_ellipsis_middle()
                    .text_color(rgb(t.muted))
                    .text_size(px(11.5)),
                )
            })
            .child(div().flex_1())
            .child(
                text_button("cancel-git-dialog", tr!(COMMON_CANCEL), false)
                    .cursor_pointer()
                    .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
            )
            .child(
                command_button("confirm-git-review", kind.confirm_label(), true, ready).when(
                    ready,
                    |b| {
                        b.cursor_pointer()
                            .on_click(cx.listener(|view, _, w, cx| view.confirm_git_review(w, cx)))
                    },
                ),
            );
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(header)
            .child(
                div()
                    .id("sync-review-content")
                    .track_scroll(&p.details)
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .when(below, |body| {
                        body.max_h(content_height - incoming_height - px(10.))
                    })
                    .when(!below, |body| body.max_h(content_height))
                    .when(!below, |body| body.h(content_height))
                    .overflow_y_scroll()
                    .gap(px(8.))
                    .child(table)
                    .child(details.flex_shrink_0())
                    .when(summary.incomplete && !compact, |body| {
                        body.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(t.subtle))
                                .child(tr!(SYNC_COUNTS_PARTIAL)),
                        )
                    })
                    .children(inline)
                    .when(summary.incomplete && compact, |body| {
                        body.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(t.subtle))
                                .child(tr!(SYNC_COUNTS_PARTIAL)),
                        )
                    }),
            )
            .children(incoming)
            .child(footer)
    }
}

fn sync_strategies(kind: &ReviewDialog, cx: &mut Context<DesktopView>) -> Div {
    let t = theme();
    let mut choices = div().flex().items_center().gap(px(6.)).flex_shrink_0();
    for (i, item) in [
        PullStrategy::FastForwardOnly,
        PullStrategy::Merge,
        PullStrategy::Rebase,
    ]
    .into_iter()
    .enumerate()
    {
        let selected = matches!(kind, ReviewDialog::Pull { strategy, .. } if *strategy == item);
        choices = choices.child(
            div()
                .id(("sync-strategy", i))
                .tab_index(0)
                .role(Role::Button)
                .aria_selected(selected)
                .aria_label(item.label())
                .tooltip(tooltip(item.description().to_owned()))
                .cursor_pointer()
                .rounded(px(5.))
                .border_1()
                .border_color(rgb(if selected { t.active_border } else { t.border }))
                .text_size(px(11.5))
                .text_color(rgb(if selected { t.brand_text } else { t.text }))
                .px(px(8.))
                .py(px(4.))
                .when(selected, |b| b.bg(rgb(t.active)))
                .map(|b| Control::new(b, true, Tone::choice(selected)))
                .child(item.label())
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(Overlay::Dialog(Dialog::GitReview {
                        kind: ReviewDialog::Pull { strategy, .. },
                        ..
                    })) = &mut view.overlay
                    {
                        *strategy = item;
                        cx.notify()
                    }
                })),
        );
    }
    choices
}
