//! Group badges and a transient explanation attached to the affected worktree.
//! The active repository and the saved group expansion state are independent.
use super::*;
use githalo::tr;
use githalo::tr_format;
use githalo::workspace::ComparisonIssue;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BadgeKind {
    Sync,
    Issue,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Inspection {
    pub group: Option<GroupId>,
    pub kind: BadgeKind,
    pub target: WorktreeId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Detail {
    pub inspection: Inspection,
    index: usize,
    count: usize,
    previous: WorktreeId,
    next: WorktreeId,
}

#[derive(Default, Debug, Clone, Eq, PartialEq)]
pub(super) struct GroupSummary {
    sync: Vec<WorktreeId>,
    issues: Vec<WorktreeId>,
    common_issue: Option<ComparisonIssue>,
}

impl GroupSummary {
    pub fn add(&mut self, repo: &RepoRow) {
        let issue = repo.comparison_issue();
        if issue.is_some() {
            if self.issues.is_empty() {
                self.common_issue = issue;
            } else if self.common_issue != issue {
                self.common_issue = None;
            }
            self.issues.push(repo.target.id);
        }
        if repo_is_live_diverged(repo) {
            self.sync.push(repo.target.id);
        }
    }

    fn targets(&self, kind: BadgeKind) -> &[WorktreeId] {
        match kind {
            BadgeKind::Issue => &self.issues,
            BadgeKind::Sync => &self.sync,
        }
    }

    pub fn count(&self, kind: BadgeKind) -> usize {
        self.targets(kind).len()
    }

    pub fn detail(&self, inspection: Inspection) -> Option<Detail> {
        let targets = self.targets(inspection.kind);
        let index = targets.iter().position(|id| *id == inspection.target)?;
        let count = targets.len();
        Some(Detail {
            inspection,
            index,
            count,
            previous: targets[(index + count - 1) % count],
            next: targets[(index + 1) % count],
        })
    }

    pub fn label(&self, kind: BadgeKind) -> String {
        let count = self.count(kind);
        let label = match kind {
            BadgeKind::Sync => tr!(GROUP_STATUS_SYNC),
            BadgeKind::Issue => issue_label(self.common_issue),
        };
        format!("{count} {label}")
    }
}

fn issue_label(issue: Option<ComparisonIssue>) -> &'static str {
    match issue {
        Some(ComparisonIssue::NoUpstream) => tr!(GROUP_STATUS_NO_UPSTREAM),
        Some(ComparisonIssue::MissingUpstream) => tr!(GROUP_STATUS_UPSTREAM_MISSING),
        Some(ComparisonIssue::DeletedUpstream) => tr!(GROUP_STATUS_UPSTREAM_DELETED),
        Some(ComparisonIssue::Detached) => tr!(GROUP_STATUS_DETACHED),
        Some(ComparisonIssue::Unborn) => tr!(GROUP_STATUS_EMPTY),
        Some(ComparisonIssue::Unavailable) => tr!(GROUP_STATUS_UNAVAILABLE),
        Some(ComparisonIssue::FetchFailed) => tr!(GROUP_STATUS_FETCH_FAILED),
        Some(ComparisonIssue::ReadFailed) => tr!(GROUP_STATUS_READ_FAILED),
        None => tr!(GROUP_STATUS_UNAVAILABLE_GROUP_STATUS),
    }
}

fn explanation(repo: &RepoRow, kind: BadgeKind) -> String {
    if kind == BadgeKind::Sync
        && let Some(counts) = repo.repository_counts()
    {
        return tr_format!(
            SyncRepositoryDetails,
            behind = counts.behind,
            ahead = counts.ahead
        );
    }
    match repo.comparison_issue() {
        Some(ComparisonIssue::NoUpstream) => {
            tr!(GROUP_STATUS_SET_UPSTREAM_BRANCH_COMPARE_COMMITS_AHEAD_BEHIND)
        }
        Some(ComparisonIssue::MissingUpstream) => {
            tr!(GROUP_STATUS_UPSTREAM_REF_MISSING_FETCH_UPDATES_OR_CHECK)
        }
        Some(ComparisonIssue::DeletedUpstream) => {
            tr!(GROUP_STATUS_UPSTREAM_BRANCH_WAS_DELETED_CHOOSE_NEW_ONE_TRACK)
        }
        Some(ComparisonIssue::Detached) => {
            tr!(GROUP_STATUS_HEAD_DETACHED_SWITCH_BRANCH_COMPARE_ITS_UPSTREAM)
        }
        Some(ComparisonIssue::Unborn) => tr!(GROUP_STATUS_BRANCH_HAS_NO_COMMITS_COMPARE_YET),
        Some(ComparisonIssue::Unavailable) => {
            tr!(GROUP_STATUS_CANNOT_OPEN_WORKTREE_CHECK_ITS_PATH_PERMISSIONS)
        }
        Some(ComparisonIssue::FetchFailed) => {
            tr!(GROUP_STATUS_FETCH_FAILED_CHECK_CONNECTION_RETRY_REFRESH_COUNTS)
        }
        Some(ComparisonIssue::ReadFailed) => {
            tr!(GROUP_STATUS_CANNOT_READ_BRANCH_STATUS_CHECK_REPOSITORY_TRY_AGAIN)
        }
        None => {
            let Some(counts) = repo.counts else {
                return tr!(GROUP_STATUS_READING_SYNC_STATUS_ACTION).into();
            };
            let upstream = repo
                .upstream
                .as_deref()
                .unwrap_or(tr!(GROUP_STATUS_UPSTREAM));
            return tr_format!(
                GroupStatusBehindAhead,
                upstream,
                behind = counts.behind,
                ahead = counts.ahead
            );
        }
    }
    .into()
}

impl DesktopView {
    pub(crate) fn dismiss_group_inspection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sidebar_board_cache.inspection.take().is_none() {
            return false;
        }
        self.set_hovered_hint(None, cx);
        cx.notify();
        true
    }

    fn inspect_group(&mut self, request: Inspection, window: &mut Window, cx: &mut Context<Self>) {
        self.set_hovered_hint(None, cx);
        self.sidebar_board_cache.inspection = Some(request);
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn status_badge(
        &self,
        group: Option<GroupId>,
        summary: &GroupSummary,
        kind: BadgeKind,
        tight: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let &first = summary.targets(kind).first()?;
        let active = self
            .sidebar_board_cache
            .inspection
            .is_some_and(|current| current.group == group && current.kind == kind);
        let t = theme();
        let (id, fg, bg, border, glyph) = match kind {
            BadgeKind::Sync => ("group-sync", t.brand_text, t.brand_bg, t.brand_border, "↕"),
            BadgeKind::Issue => ("group-issues", t.warning, t.warn_bg, t.warn_border, "!"),
        };
        let label = summary.label(kind);
        let count = summary.count(kind);
        let action = if active {
            tr!(GROUP_STATUS_HIDE_DETAILS_ESC)
        } else {
            tr!(GROUP_STATUS_LOCATE_SHOW_DETAILS)
        };
        let tip = if count == 1
            && let Some(repo) = self.workspace.repo(first)
        {
            format!(
                "{} · {}\n{}\n{action}",
                repo.name,
                repo.branch,
                explanation(repo, kind)
            )
        } else {
            format!("{label} · {action}")
        };
        let text = if tight {
            format!("{glyph}{}", format_badge_count(count))
        } else {
            label.clone()
        };
        Some(
            pill(text, bg, if active { fg } else { border }, fg)
                .id((id, group_order_key(group) as usize))
                .role(Role::Button)
                .aria_label(label)
                .aria_description(tip.clone())
                .aria_expanded(active)
                .tab_index(0)
                .cursor_pointer()
                .text_size(rems(0.64))
                .hover(move |s| s.border_color(rgb(fg)))
                .focus_visible(move |s| s.border_color(rgb(t.link)))
                .tooltip(tooltip(tip))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(window.listener_for(
                    entity,
                    move |view, event: &gpui::ClickEvent, window, cx| {
                        cx.stop_propagation();
                        if event.click_count() > 1 {
                            return;
                        }
                        if active {
                            view.dismiss_group_inspection(cx);
                        } else {
                            view.inspect_group(
                                Inspection {
                                    group,
                                    kind,
                                    target: first,
                                },
                                window,
                                cx,
                            );
                        }
                    },
                ))
                .into_any_element(),
        )
    }

    pub(super) fn inspected_repo(
        &self,
        row: AnyElement,
        repo: &RepoRow,
        detail: Detail,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let Inspection {
            group,
            kind,
            target,
        } = detail.inspection;
        let (bg, border, fg) = if kind == BadgeKind::Issue {
            (theme().warn_bg, theme().warn_border, theme().warning)
        } else {
            (theme().brand_bg, theme().brand_border, theme().brand_text)
        };
        let message = explanation(repo, kind);
        let key = scoped_repo_element_key(group, target, false);
        let mut controls = div().flex().items_center().gap(px(3.)).min_w_0();
        if self.active_worktree() != Some(&repo.target) {
            let label = tr!(GROUP_STATUS_OPEN_REPO);
            controls = controls.child(
                div()
                    .id(("inspect-open", key))
                    .role(Role::Button)
                    .aria_label(label)
                    .tab_index(0)
                    .cursor_pointer()
                    .text_color(rgb(fg))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|s| s.underline())
                    .focus_visible(|s| s.underline())
                    .child(label)
                    .on_click(window.listener_for(entity, move |view, _, window, cx| {
                        view.focus.focus(window, cx);
                        view.select_repo(target, Some(group), window, cx);
                    })),
            );
        } else if repo.comparison_issue() == Some(ComparisonIssue::NoUpstream)
            && self.daily_can_write()
            && let Some(snapshot) = self.active_branch_snapshot()
            && snapshot.worktree() == &repo.target
            && let Some(reference) = snapshot.branch_ref().map(OsString::from)
            && reference == OsString::from(format!("refs/heads/{}", repo.branch))
        {
            let label = tr!(GROUP_STATUS_SET_UPSTREAM_ACTION);
            let branch = repo.branch.clone();
            controls = controls.child(
                div()
                    .id(("inspect-upstream", key))
                    .role(Role::Button)
                    .aria_label(label)
                    .tab_index(0)
                    .cursor_pointer()
                    .text_color(rgb(fg))
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|s| s.underline())
                    .focus_visible(|s| s.underline())
                    .child(label)
                    .on_click(window.listener_for(entity, move |view, _, window, cx| {
                        if view.daily_can_write()
                            && let Some(current) = view.active_branch_snapshot()
                            && current.worktree() == snapshot.worktree()
                            && current.branch_ref() == Some(reference.as_os_str())
                            && view.workspace.repo(target).is_some_and(|r| {
                                r.comparison_issue() == Some(ComparisonIssue::NoUpstream)
                            })
                        {
                            view.open_set_upstream_dialog(
                                current,
                                reference.clone(),
                                branch.clone(),
                                None,
                                window,
                                cx,
                            );
                        }
                    })),
            );
        }
        controls = controls.child(div().flex_1());
        if detail.count > 1 {
            let step = |name: &'static str, icon, label: &'static str, target| {
                icon_button((name, key), icon, label)
                    .size(rems(1.22))
                    .on_click(window.listener_for(entity, move |view, _, window, cx| {
                        view.inspect_group(
                            Inspection {
                                target,
                                ..detail.inspection
                            },
                            window,
                            cx,
                        );
                    }))
            };
            controls = controls
                .child(step(
                    "group-prev",
                    Icon::ChevronLeft,
                    tr!(GROUP_STATUS_PREVIOUS_REPOSITORY),
                    detail.previous,
                ))
                .child(div().text_color(rgb(theme().muted)).child(format!(
                    "{}/{}",
                    detail.index + 1,
                    detail.count
                )))
                .child(step(
                    "group-next",
                    Icon::ChevronRight,
                    tr!(GROUP_STATUS_NEXT_REPOSITORY),
                    detail.next,
                ));
        }
        controls = controls.child(
            icon_button(
                ("close-group-status", key),
                Icon::Close,
                tr!(GROUP_STATUS_HIDE_DETAILS_ESC),
            )
            .size(rems(1.22))
            .on_click(window.listener_for(entity, |view, _, _, cx| {
                view.dismiss_group_inspection(cx);
            })),
        );
        let tip = repo
            .issue
            .as_ref()
            .filter(|_| repo_has_blocking_issue(repo))
            .cloned()
            .unwrap_or_else(|| message.clone());
        div()
            .w_full()
            .min_w_0()
            .border_1()
            .border_color(rgb(border))
            .rounded(px(6.))
            .bg(rgb(bg))
            .child(row)
            .child(
                div()
                    .id(("group-status-explanation", key))
                    .role(Role::Status)
                    .aria_label(format!("{} · {message}", repo.name))
                    .tooltip(tooltip(tip))
                    .pt(px(2.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .pb(px(4.))
                    .text_size(rems(0.7))
                    .line_height(rems(1.04))
                    .text_color(rgb(theme().text))
                    .child(div().line_clamp(2).text_ellipsis().child(message))
                    .child(controls),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use githalo::worktree::{SyncCounts, WorktreeTarget};

    fn row(id: i64) -> RepoRow {
        RepoRow::test_stub(WorktreeTarget {
            id: WorktreeId::new(id).unwrap(),
            root: format!("/repo-{id}").into(),
            path_revision: 1,
        })
    }

    #[test]
    fn cached_counts_and_loading_do_not_create_live_sync_targets() {
        let mut summary = GroupSummary::default();
        let mut pending = row(1);
        pending.loading = true;
        summary.add(&pending);
        assert_eq!(summary.count(BadgeKind::Issue), 0);
        let mut failed = row(2);
        failed.historical = true;
        failed.counts = Some(SyncCounts::from_left_right(3, 1));
        summary.add(&failed);
        assert_eq!(summary.common_issue, Some(ComparisonIssue::FetchFailed));
        assert_eq!(summary.count(BadgeKind::Sync), 0);
        let mut unreadable = row(3);
        unreadable.issue = Some("invalid HEAD".into());
        summary.add(&unreadable);
        assert_eq!(summary.common_issue, None);
        assert_eq!(summary.count(BadgeKind::Issue), 2);
        let mut current = row(4);
        current.counts = Some(SyncCounts::from_left_right(0, 0));
        summary.add(&current);
        assert_eq!(summary.count(BadgeKind::Sync), 0);
    }

    #[test]
    fn navigation_uses_visible_member_order_and_resolves_by_identity() {
        let mut summary = GroupSummary::default();
        for id in [4, 3, 7] {
            let mut repo = row(id);
            repo.counts = Some(SyncCounts::from_left_right(1, 2));
            summary.add(&repo);
        }
        let first = Inspection {
            group: None,
            kind: BadgeKind::Sync,
            target: WorktreeId::new(4).unwrap(),
        };
        let detail = summary.detail(first).unwrap();
        assert_eq!(detail.index, 0);
        assert_eq!(detail.count, 3);
        assert_eq!(detail.next.get(), 3);
        assert_eq!(detail.previous.get(), 7);
        assert!(
            summary
                .detail(Inspection {
                    kind: BadgeKind::Issue,
                    ..first
                })
                .is_none()
        );
        summary.sync.reverse();
        let moved = summary.detail(first).unwrap();
        assert_eq!(moved.index, 2);
        assert_eq!(moved.next.get(), 7);
        summary.sync.pop();
        assert!(summary.detail(first).is_none());
    }

    #[test]
    fn no_upstream_appears_once_in_the_status_bar() {
        let mut repo = row(1);
        repo.issue = Some(tr!(COMMON_NO_UPSTREAM).into());
        repo.branch = "topic".into();
        let text = repo_hover_summary(&repo, false);
        assert_eq!(text.matches(repo.issue.as_deref().unwrap()).count(), 1);
        assert!(!text.contains("topic →"));
        assert!(!text.contains(tr!(SIDEBAR_AUTO_FETCH_FAILED)));
        assert!(repo_hover_summary(&repo, true).contains(tr!(SIDEBAR_AUTO_FETCH_FAILED)));
    }
}
