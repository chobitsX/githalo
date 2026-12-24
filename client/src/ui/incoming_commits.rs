//! The incoming commits in both Pull reviews. The panel keeps its size while
//! reads finish or the branch changes, so the actions below it never move.
use super::components::*;
use super::overlay::{Dialog, Overlay};
use super::scrollbar::ListScrollbar;
use super::{DesktopView, history::mono_font};
use githalo::branch_ops::IncomingCommits;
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
const NOTE_HEIGHT: f32 = 16.;
const GAP: f32 = 4.;
/// Everything in the panel except its rows, with a border on both sides.
const CHROME: f32 = HEADING_HEIGHT + NOTE_HEIGHT + 2. * (GAP + PADDING + 1.);

#[derive(Clone, Copy)]
pub(super) enum Placement<'a> {
    /// Under the details, as a list of this many rows that scrolls by itself.
    Below(usize),
    /// Last in the scrolling details of a short window, with every row.
    Inline(&'a ScrollHandle),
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

fn heading(commits: Option<&IncomingCommits>, known: u64) -> String {
    match commits {
        Some(commits) if commits.total > commits.latest.len() as u64 => tr_format!(
            WorktreeIncomingCommitsTotalShowingLatest,
            behind_count = commits.total,
            count = commits.latest.len()
        ),
        Some(IncomingCommits { total: 0, .. }) => tr!(REVIEW_INCOMING_COMMITS).to_owned(),
        Some(commits) => tr_format!(WorktreeIncomingCommits, behind_count = commits.total),
        None if known > 0 => tr_format!(WorktreeIncomingCommits, behind_count = known),
        None => tr!(REVIEW_INCOMING_COMMITS).to_owned(),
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

fn commit_row(commits: &IncomingCommits, index: usize) -> Option<AnyElement> {
    let commit = commits.latest.get(index)?;
    let t = theme();
    let short = commit.oid.get(..8).unwrap_or(&commit.oid);
    Some(
        div()
            .id(("incoming-commit", index))
            .role(Role::ListItem)
            .aria_label(format!("{short} · {} · {}", commit.subject, commit.author))
            .tooltip(tooltip(format!("{}\n{}", commit.subject, commit.author)))
            .h(px(ROW_HEIGHT))
            .w_full()
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(9.))
            .text_size(px(11.5))
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(mono_font())
                    .text_color(rgb(t.link))
                    .child(short.to_owned()),
            )
            .child(elide(commit.subject.clone()).flex_1())
            .child(
                elide(commit.author.clone())
                    .flex_shrink_0()
                    .max_w(px(150.))
                    .text_size(px(11.))
                    .text_color(rgb(t.subtle)),
            )
            .into_any_element(),
    )
}

fn commit_rows(commits: &Arc<IncomingCommits>, list: &IncomingList, rows: usize) -> AnyElement {
    let count = commits.latest.len();
    let data = commits.clone();
    div()
        .size_full()
        .flex()
        .child(
            uniform_list("incoming-commit-list", count, move |range, _, _| {
                range
                    .filter_map(|index| commit_row(&data, index))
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
fn scroll_by_key(scroll: &ScrollHandle, key: &Keystroke) -> bool {
    if key.modifiers.modified() {
        return false;
    }
    let offset = scroll.offset();
    let bottom = scroll.max_offset().y.max(px(0.));
    let page = scroll.bounds().size.height;
    let top = -offset.y;
    let next = match key.key.as_str() {
        "up" => top - px(ROW_HEIGHT),
        "down" => top + px(ROW_HEIGHT),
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
pub(super) fn panel(
    state: Option<Incoming<'_>>,
    known: Option<u64>,
    fetches: bool,
    list: &IncomingList,
    placement: Placement<'_>,
) -> Div {
    let commits = match state {
        Some(Incoming::Ready(commits)) => Some(commits),
        _ => None,
    };
    let count = commits.map_or(0, |commits| commits.latest.len());
    // The keyboard moves whatever scrolls the rows.
    let (rows, scroll, scrollable) = match placement {
        Placement::Below(rows) => {
            let scroll = list.scroll.0.borrow().base_handle.clone();
            (rows, scroll, count > rows)
        }
        Placement::Inline(details) => (count.max(MIN_ROWS), details.clone(), count > 0),
    };
    let body = match state {
        Some(Incoming::Ready(commits)) if commits.latest.is_empty() => {
            message(tr!(REVIEW_NO_INCOMING_COMMITS), None)
        }
        Some(Incoming::Ready(commits)) => commit_rows(commits, list, rows),
        Some(Incoming::Unavailable) => message(tr!(REVIEW_INCOMING_NO_TRACKING_REF), None),
        Some(Incoming::Failed(reason)) => message(tr!(REVIEW_INCOMING_UNAVAILABLE), Some(reason)),
        Some(Incoming::Loading) if list.slow => {
            message(tr!(REVIEW_LOADING_INCOMING_COMMITS_ACTION), None)
        }
        // The details above explain why there is no preview.
        None if known.is_some() => message(tr!(REVIEW_INCOMING_UNAVAILABLE), None),
        Some(Incoming::Loading) | None => div().into_any_element(),
    };
    let from_tracking_ref =
        fetches && matches!(state, Some(Incoming::Ready(_) | Incoming::Loading));
    let t = theme();
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .h(panel_height(rows))
        .gap(px(GAP))
        .child(
            elide(heading(commits.map(Arc::as_ref), known.unwrap_or(0)))
                .h(px(HEADING_HEIGHT))
                .line_height(px(HEADING_HEIGHT))
                .flex_shrink_0()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(t.muted)),
        )
        .child(
            div()
                .id("incoming-commits")
                .role(Role::List)
                .aria_label(tr!(REVIEW_INCOMING_COMMITS))
                .h(px(ROW_HEIGHT * rows as f32 + 2. * (PADDING + 1.)))
                .flex_shrink_0()
                .overflow_hidden()
                .py(px(PADDING))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(t.border))
                .bg(rgb(t.sidebar_bg))
                .when(scrollable, |body| {
                    body.tab_index(0)
                        .focus_visible(move |s| s.border_color(rgb(t.brand)))
                        .on_key_down(move |event, window, cx| {
                            if scroll_by_key(&scroll, &event.keystroke) {
                                window.refresh();
                                cx.stop_propagation();
                            }
                        })
                })
                .child(body),
        )
        .child(
            div()
                .h(px(NOTE_HEIGHT))
                .line_height(px(NOTE_HEIGHT))
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(rgb(t.subtle))
                .when(from_tracking_ref, |note| {
                    note.child(elide(tr!(REVIEW_INCOMING_LOCAL_REF_NOTE)))
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::repo_admin::SyncCommitItem;

    fn commits(total: u64, listed: usize) -> IncomingCommits {
        IncomingCommits {
            total,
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
        let pending = heading(None, 3);
        assert_eq!(pending, heading(Some(&commits(3, 3)), 0));
        assert!(pending.contains('3'));
        let long = heading(Some(&commits(165, 50)), 165);
        assert!(long.contains("165") && long.contains("50"));
        assert_eq!(heading(Some(&commits(0, 0)), 4), heading(None, 0));
    }

    #[test]
    fn short_windows_keep_two_rows_and_tall_ones_stop_growing() {
        assert_eq!(visible_rows(px(428.), px(320.)), 2);
        assert_eq!(visible_rows(px(620.), px(301.)), 5);
        assert_eq!(visible_rows(px(2000.), px(301.)), MAX_ROWS);
        assert_eq!(visible_rows(px(620.), px(500.)), 2);
        assert_eq!(panel_height(4) - panel_height(3), px(ROW_HEIGHT));
    }
}
