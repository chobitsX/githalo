//! Local commit lists in the Pull and sidebar reviews. The panel keeps its size while
//! reads finish or the branch changes, so the actions below it never move.
use super::branch_compare::{BranchPair, comparison_link};
use super::components::*;
use super::overlay::{Dialog, Overlay};
use super::scrollbar::ListScrollbar;
use super::{DesktopView, history::mono_font};
use githalo::branch_ops::{IncomingCommits, RemoteOperation};
use githalo::workspace::Incoming;
use githalo::{tr, tr_format};
use gpui::{
    AnyElement, Context, Div, FontWeight, Keystroke, Pixels, Role, ScrollHandle,
    UniformListScrollHandle, div, point, prelude::*, px, rgb, uniform_list,
};
use std::sync::Arc;
use std::time::Duration;

const ROW_HEIGHT: f32 = 24.;
const MIN_ROWS: usize = 2;
const MAX_ROWS: usize = 6;
const PADDING: f32 = 4.;
const HEADING_HEIGHT: f32 = 18.;

const GAP: f32 = 4.;
/// Everything in the panel except its rows, with a border on both sides.
const CHROME: f32 = HEADING_HEIGHT + GAP + 2. * (PADDING + 1.);

#[derive(Clone, Copy)]
pub(super) enum Placement {
    Popup(usize),
    /// Under the details, as a list of this many rows that scrolls by itself.
    Below(usize),
    /// A bounded viewport at the end of the details in short windows.
    Inline,
}

/// Scroll position and loading delay for the branch being reviewed.
#[derive(Default)]
pub(super) struct IncomingList {
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
    slow: bool,
    timer: Option<gpui::Task<()>>,
}

impl IncomingList {
    /// Scroll back to the latest commit when another branch is selected.
    pub(super) fn reset_scroll(&mut self) {
        self.scroll = UniformListScrollHandle::new();
        self.scrollbar = ListScrollbar::default();
    }

    /// Delay the loading label. Most reads finish before it shows.
    pub(super) fn restart(&mut self, cx: &mut Context<DesktopView>) {
        self.slow = false;
        self.timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = view.update(cx, |view, cx| {
                let list = match &mut view.overlay {
                    Some(Overlay::Dialog(Dialog::GitReview {
                        picker: Some(picker),
                        ..
                    })) => &mut picker.incoming,
                    Some(Overlay::Dialog(Dialog::GitReview {
                        remote: Some(state),
                        ..
                    })) => &mut state.incoming,
                    _ => return,
                };
                list.slow = true;
                cx.notify();
            });
        }));
    }
}

/// Rows that fit once the rest of the dialog has `reserved` pixels.
pub(super) fn visible_rows(viewport: Pixels, reserved: Pixels) -> usize {
    let preferred = (viewport * 0.2 / px(ROW_HEIGHT)).floor() as usize;
    let free = ((viewport - reserved - px(CHROME)) / px(ROW_HEIGHT)).floor();
    preferred
        .min(free.max(0.) as usize)
        .clamp(MIN_ROWS, MAX_ROWS)
}

pub(super) fn panel_height(rows: usize) -> Pixels {
    px(CHROME + ROW_HEIGHT * rows as f32)
}

fn heading(commits: Option<&IncomingCommits>, known: u64, op: RemoteOperation) -> String {
    let pull = op == RemoteOperation::Pull;
    if let Some(c) = commits {
        let count = c.latest.len();
        match c.total {
            None if pull => return tr_format!(ReviewIncomingPage, count),
            None => return tr_format!(ReviewOutgoingLatest, count),
            Some(total) if total > count as u64 && pull => {
                return tr_format!(
                    WorktreeIncomingCommitsTotalShowingLatest,
                    behind_count = total,
                    count
                );
            }
            Some(total) if total > count as u64 => {
                return tr_format!(ReviewOutgoingPage, total, count);
            }
            _ => {}
        }
    }
    let count = commits.and_then(|c| c.total).unwrap_or(known);
    match (pull, count) {
        (true, 0) => tr!(REVIEW_INCOMING_COMMITS).to_owned(),
        (false, 0) => tr!(REVIEW_OUTGOING_COMMITS).to_owned(),
        (true, _) => tr_format!(WorktreeIncomingCommits, behind_count = count),
        (false, _) => tr_format!(ReviewOutgoingCount, count),
    }
}

fn message(text: &str, detail: Option<&str>) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(2.))
        .px(px(10.))
        .text_size(px(11.5))
        .text_color(rgb(theme().muted))
        .child(elide(text.to_owned()).max_w_full())
        .children(detail.map(|detail| {
            elide(detail.lines().next().unwrap_or_default().to_owned())
                .id("incoming-error")
                .tooltip(tooltip(detail.to_owned()))
                .max_w_full()
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
        }))
        .into_any_element()
}

fn commit_row(
    commits: &IncomingCommits,
    index: usize,
    popup: bool,
    source: Option<&BranchPair>,
    view: &gpui::WeakEntity<DesktopView>,
) -> Option<AnyElement> {
    let commit = commits.latest.get(index)?;
    let t = theme();
    let oid = commit.oid.clone();
    let short = oid.get(..8).unwrap_or(&oid).to_owned();
    let hash = div()
        .flex_shrink_0()
        .id(("copy-sync-oid", index))
        .role(Role::Button)
        .aria_label(format!("{} {short}", tr!(SETTINGS_COPY_HASH)))
        .tooltip(tooltip(tr!(SETTINGS_COPY_HASH).to_owned()))
        .cursor_pointer()
        .hover(|s| s.underline())
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(oid.clone()));
            cx.stop_propagation();
        })
        .font_family(mono_font())
        .text_size(px(11.))
        .text_color(rgb(t.link))
        .child(short.clone());
    let author = elide(commit.author.clone())
        .max_w(px(145.))
        .text_size(px(11.))
        .text_color(rgb(t.subtle));
    let subject = elide(commit.subject.clone());
    let mut row = div()
        .id(("incoming-commit", index))
        .role(if source.is_some() {
            Role::Button
        } else {
            Role::ListItem
        })
        .aria_label(if source.is_some() {
            format!(
                "{} · {short} · {} · {}",
                tr!(COMPARE_REVIEW_COMMIT),
                commit.subject,
                commit.author
            )
        } else {
            format!("{short} · {} · {}", commit.subject, commit.author)
        })
        .tooltip(tooltip(format!("{}\n{}", commit.subject, commit.author)))
        .h(px(if popup { 45. } else { ROW_HEIGHT }))
        .w_full()
        .px(px(7.))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(11.5));
    if popup {
        row = row
            .border_b_1()
            .border_color(rgb(t.border))
            .child(
                div()
                    .size(px(7.))
                    .flex_shrink_0()
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(t.remote_text)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .line_height(px(17.))
                    .text_size(px(12.))
                    .child(subject)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(hash)
                            .child(author),
                    ),
            );
    } else {
        row = row
            .child(hash)
            .child(subject.flex_1())
            .child(author.flex_shrink_0());
    }
    if let Some(pair) = source.cloned() {
        let weak = view.clone();
        let id = commit.oid.clone();
        row = row
            .cursor_pointer()
            .child(icon(Icon::ChevronRight, t.muted))
            .on_click(move |_, w, cx| {
                let _ = weak.update(cx, |v, cx| {
                    v.compare_pull(
                        pair.clone(),
                        super::branch_compare::ReviewFocus::Commit(id.clone()),
                        w,
                        cx,
                    )
                });
                cx.stop_propagation();
            });
    }
    Some(if source.is_some() {
        Control::menu(row).into_any_element()
    } else {
        row.into_any_element()
    })
}

fn commit_rows(
    commits: &Arc<IncomingCommits>,
    list: &IncomingList,
    rows: usize,
    popup: bool,
    source: Option<BranchPair>,
    cx: &mut Context<DesktopView>,
) -> AnyElement {
    let weak = cx.weak_entity();
    let count = commits.latest.len();
    let data = commits.clone();
    div()
        .size_full()
        .flex()
        .child(
            uniform_list("incoming-commit-list", count, move |range, _, _| {
                range
                    .filter_map(|index| commit_row(&data, index, popup, source.as_ref(), &weak))
                    .collect::<Vec<_>>()
            })
            .track_scroll(&list.scroll)
            .h_full()
            .flex_1()
            .min_w_0(),
        )
        .when(count > rows, |body| {
            body.child(
                list.scrollbar.render(
                    div()
                        .id("incoming-commit-scrollbar")
                        .w(px(12.))
                        .h_full()
                        .flex_shrink_0(),
                    list.scroll.clone(),
                    |_, _| {},
                    |_| None,
                ),
            )
        })
        .into_any_element()
}

/// Returns whether the key scrolls the commits, even at either end.
fn scroll_by_key(scroll: &ScrollHandle, key: &Keystroke, row_h: f32) -> bool {
    if key.modifiers.modified() {
        return false;
    }
    let offset = scroll.offset();
    let bottom = scroll.max_offset().y.max(px(0.));
    let page = scroll.bounds().size.height;
    let top = -offset.y;
    let next = match key.key.as_str() {
        "up" => top - px(row_h),
        "down" => top + px(row_h),
        "pageup" => top - page,
        "pagedown" => top + page,
        "home" => px(0.),
        "end" => bottom,
        _ => return false,
    };
    scroll.set_offset(point(offset.x, -next.clamp(px(0.), bottom)));
    true
}

/// `known` is the count from the last status read, or `None` when no branch
/// is selected. `fetches` is false for an upstream in the same repository,
/// which Pull reads without fetching.
pub(super) struct PanelSource {
    pub known: Option<u64>,
    pub op: RemoteOperation,
    pub fetches: bool,
    pub compare: Option<BranchPair>,
}

pub(super) fn panel(
    state: Option<Incoming<'_>>,
    input: PanelSource,
    list: &IncomingList,
    cx: &mut Context<DesktopView>,
    placement: Placement,
) -> Div {
    let PanelSource {
        known,
        op,
        fetches,
        compare,
    } = input;
    let popup = matches!(placement, Placement::Popup(_));
    let row_h = if popup { 45. } else { ROW_HEIGHT };
    let commits = match state {
        Some(Incoming::Ready(commits)) => Some(commits),
        _ => None,
    };
    let count = commits.map_or(0, |commits| commits.latest.len());
    let rows = match placement {
        Placement::Below(n) | Placement::Popup(n) => n,
        Placement::Inline => 4,
    };
    let scroll = list.scroll.0.borrow().base_handle.clone();
    let scrollable = count > rows;
    let pull = op == RemoteOperation::Pull;
    let body = match state {
        Some(Incoming::Ready(commits)) if commits.latest.is_empty() => message(
            if pull {
                tr!(REVIEW_NO_INCOMING_COMMITS)
            } else {
                tr!(REVIEW_NO_OUTGOING_COMMITS)
            },
            None,
        ),
        Some(Incoming::Ready(commits)) => {
            commit_rows(commits, list, rows, popup, compare.clone(), cx)
        }
        Some(Incoming::Unavailable) => message(tr!(REVIEW_INCOMING_NO_TRACKING_REF), None),
        Some(Incoming::Failed(reason)) => message(tr!(REVIEW_INCOMING_UNAVAILABLE), Some(reason)),
        Some(Incoming::Loading) if list.slow => message(
            if pull {
                tr!(REVIEW_LOADING_INCOMING_COMMITS_ACTION)
            } else {
                tr!(REVIEW_LOADING_OUTGOING)
            },
            None,
        ),
        // The details above explain why there is no preview.
        None if known.is_some() => message(tr!(REVIEW_INCOMING_UNAVAILABLE), None),
        Some(Incoming::Loading) => div().into_any_element(),
        None => message(tr!(SYNC_PICKER_CHOOSE), None),
    };
    let from_tracking_ref =
        fetches && matches!(state, Some(Incoming::Ready(_) | Incoming::Loading));
    let t = theme();
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .h(px(CHROME + row_h * rows as f32))
        .gap(px(GAP))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(HEADING_HEIGHT))
                .flex_shrink_0()
                .child(
                    elide(heading(commits.map(Arc::as_ref), known.unwrap_or(0), op))
                        .line_height(px(HEADING_HEIGHT))
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(t.muted)),
                )
                .child(div().flex_1())
                .when(!popup && compare.is_some(), |row| {
                    row.child(comparison_link(compare, cx))
                })
                .when(!popup && from_tracking_ref, |row| {
                    let hint = if pull {
                        tr!(REVIEW_TRACKING_HINT)
                    } else {
                        tr!(REVIEW_PUSH_TRACKING_HINT)
                    };
                    let detail = if pull {
                        tr!(REVIEW_INCOMING_LOCAL_REF_NOTE)
                    } else {
                        hint
                    };
                    row.child(
                        elide(hint)
                            .id("sync-list-source")
                            .tooltip(tooltip(detail.to_owned()))
                            .text_size(px(11.))
                            .text_color(rgb(t.subtle)),
                    )
                })
                .when(matches!(state, Some(Incoming::Failed(_))), |row| {
                    row.child(
                        text_button("retry-sync-commits", tr!(COMMON_RETRY), false)
                            .h(px(HEADING_HEIGHT))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.dispatch_daily(
                                    githalo::workspace::DailyAction::RetrySyncCommits,
                                    cx,
                                )
                            })),
                    )
                }),
        )
        .child(
            div()
                .id("incoming-commits")
                .role(Role::List)
                .aria_label(if pull {
                    tr!(REVIEW_INCOMING_COMMITS)
                } else {
                    tr!(REVIEW_OUTGOING_COMMITS)
                })
                .h(px(row_h * rows as f32 + 2. * (PADDING + 1.)))
                .flex_shrink_0()
                .overflow_hidden()
                .py(px(PADDING))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(t.border))
                .bg(rgb(if popup { t.panel } else { t.sidebar_bg }))
                .when(scrollable, |body| {
                    body.tab_index(0)
                        .focus_visible(move |s| s.border_color(rgb(t.brand)))
                        .on_key_down(move |event, window, cx| {
                            if scroll_by_key(&scroll, &event.keystroke, row_h) {
                                window.refresh();
                                cx.stop_propagation();
                            }
                        })
                })
                .child(body),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::repo_admin::SyncCommitItem;

    fn commits(total: u64, listed: usize) -> IncomingCommits {
        IncomingCommits {
            total: Some(total),
            latest: vec![
                SyncCommitItem {
                    oid: "0".repeat(40),
                    subject: "subject".into(),
                    author: "author".into(),
                };
                listed
            ],
        }
    }

    #[test]
    fn the_heading_keeps_the_known_count_until_the_list_arrives() {
        let heading = |page: Option<&IncomingCommits>, known| {
            super::heading(page, known, RemoteOperation::Pull)
        };
        let pending = heading(None, 3);
        assert_eq!(pending, heading(Some(&commits(3, 3)), 0));
        assert!(pending.contains('3'));
        let long = heading(Some(&commits(165, 50)), 165);
        assert!(long.contains("165") && long.contains("50"));
        assert_eq!(heading(Some(&commits(0, 0)), 4), heading(None, 0));
    }

    #[test]
    fn a_page_without_a_total_does_not_claim_there_are_only_fifty_commits() {
        let mut page = commits(51, 50);
        page.total = None;
        for op in [RemoteOperation::Pull, RemoteOperation::Push] {
            let label = heading(Some(&page), 0, op);
            assert!(label.contains("50"));
            assert_ne!(label, heading(Some(&commits(50, 50)), 0, op));
        }
    }

    #[test]
    fn short_windows_keep_two_rows_and_tall_ones_stop_growing() {
        assert_eq!(visible_rows(px(428.), px(320.)), 3);
        assert_eq!(visible_rows(px(620.), px(301.)), 5);
        assert_eq!(visible_rows(px(2000.), px(301.)), MAX_ROWS);
        assert_eq!(visible_rows(px(620.), px(500.)), 3);
        assert_eq!(visible_rows(px(460.), px(400.)), MIN_ROWS);
        assert_eq!(panel_height(4) - panel_height(3), px(ROW_HEIGHT));
    }
}
