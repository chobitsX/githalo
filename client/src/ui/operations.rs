pub(super) mod direct;

use githalo::i18n::is_zh;
use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::ffi::{OsStr, OsString};
use std::sync::Arc;

use githalo::branch_ops::{
    BranchSnapshot, LocalBranch, PullStrategy, PushOptions, RemoteOperation, RemotePreview,
};
use githalo::workspace::{DailyAction, DailyReview, Incoming, RepoOpAction, ReviewKind};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, ListHorizontalSizingBehavior, Pixels,
    Point, Role, SharedString, Toggled, Window, div, prelude::*, px, rems, rgb, uniform_list,
};

use super::components::*;
use super::daily::{check_indicator, path_label};
use super::incoming_commits::{self, IncomingList, Placement};
use super::overlay::{Dialog, MenuKind, Overlay, dialog_heading, menu_item, menu_rule};
use super::{Confirm, DesktopView, TextField};

#[derive(Clone)]
pub(super) enum ReviewDialog {
    Commit {
        push_after: bool,
    },
    Pull {
        strategy: PullStrategy,
        branch_ref: Option<OsString>,
    },
    Push {
        force_with_lease: bool,
        up_to: Option<(String, String)>,
        branch_ref: Option<OsString>,
    },
}

fn upstream_label(branch: &LocalBranch) -> Option<String> {
    let up = branch.upstream.as_ref()?.to_string_lossy();
    Some(up.strip_prefix("refs/remotes/").unwrap_or(&up).to_owned())
}

fn branch_matches_preview(expected: Option<&OsStr>, preview: &RemotePreview) -> bool {
    match expected {
        Some(reference) => preview.branch_ref() == reference,
        None => preview.is_current_branch(),
    }
}

impl ReviewDialog {
    pub(super) fn blocked_fast_forward(&self, review: &DailyReview) -> bool {
        matches!(
            self,
            Self::Pull {
                strategy: PullStrategy::FastForwardOnly,
                ..
            }
        ) && matches!(&review.kind, ReviewKind::Remote(preview) if preview.is_current_branch() && preview.is_known_diverged())
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Commit { push_after: true } => tr!(REVIEW_CONFIRM_COMMIT_PUSH),
            Self::Commit { push_after: false } => tr!(REVIEW_CONFIRM_COMMIT),
            Self::Pull {
                branch_ref: Some(_),
                ..
            } => tr!(REVIEW_FAST_FORWARD_BRANCH),
            Self::Pull { .. } => tr!(REVIEW_PULL_PREVIEW),
            Self::Push {
                force_with_lease: true,
                ..
            } => tr!(REVIEW_CONFIRM_FORCE_PUSH_FORCE_LEASE),
            Self::Push { up_to: Some(_), .. } => tr!(REVIEW_PUSH_UP_COMMIT),
            Self::Push { .. } => tr!(REVIEW_PUSH_PREVIEW),
        }
    }

    pub(super) fn confirm_label(&self) -> &'static str {
        match self {
            Self::Commit { push_after: true } => tr!(REVIEW_COMMIT_OPEN_PUSH),
            Self::Commit { push_after: false } => tr!(REVIEW_COMMIT),
            Self::Pull {
                branch_ref: Some(_),
                ..
            } => tr!(REVIEW_FAST_FORWARD),
            Self::Pull { .. } => tr!(COMMON_PULL),
            Self::Push {
                force_with_lease: true,
                ..
            } => tr!(REVIEW_FORCE_PUSH),
            Self::Push { .. } => tr!(COMMON_PUSH),
        }
    }

    pub(super) fn matches(&self, target: &WorktreeTarget, review: &DailyReview) -> bool {
        match (self, &review.kind) {
            (Self::Commit { .. }, ReviewKind::Commit { preview, .. }) => {
                &preview.worktree == target
            }
            (Self::Pull { branch_ref, .. }, ReviewKind::Remote(preview)) => {
                preview.kind() == RemoteOperation::Pull
                    && preview.worktree() == target
                    && branch_matches_preview(branch_ref.as_deref(), preview)
            }
            (Self::Push { branch_ref, .. }, ReviewKind::Remote(preview)) => {
                preview.kind() == RemoteOperation::Push
                    && preview.worktree() == target
                    && branch_matches_preview(branch_ref.as_deref(), preview)
            }
            _ => false,
        }
    }
}

/// The switcher lives as long as its dialog. Only the four visible choices
/// are retained, in their original order, regardless of which one is active.
#[derive(Default)]
pub(super) struct RemoteReviewState {
    pub(super) popup_rows: Option<usize>,
    reason: Option<String>,
    choices: std::cell::OnceCell<Vec<RemoteChoice>>,
    expanded: bool,
    scroll: gpui::ScrollHandle,
    show_progress: bool,
    progress_timer: Option<gpui::Task<()>>,
    pub(super) incoming: IncomingList,
}

struct RemoteChoice {
    branch: LocalBranch,
    current: bool,
    count: usize,
    destination: Option<String>,
    // For display during revalidation only. Confirm always reads DailyReview.
    last: Option<Arc<RemotePreview>>,
    // Only for painting a warm dialog. Never used to enable confirmation.
    range: Option<githalo::branch_ops::IncomingRange>,
}

impl RemoteChoice {
    fn diverged(&self) -> bool {
        self.last.as_deref().map_or(
            self.branch.ahead > 0 && self.branch.behind > 0,
            RemotePreview::is_known_diverged,
        )
    }

    fn matches(&self, requested: Option<&OsStr>) -> bool {
        requested.map_or(self.current, |r| r == self.branch.reference)
    }
}

impl RemoteReviewState {
    pub(super) fn new(cx: &mut Context<DesktopView>) -> Box<Self> {
        let mut state = Box::<Self>::default();
        state.start_validation(cx);
        state
    }

    fn start_validation(&mut self, cx: &mut Context<DesktopView>) {
        self.show_progress = false;
        self.incoming.restart(cx);
        // Replacing the task cancels the old delay, including on dismissal.
        self.progress_timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(160))
                .await;
            let _ = view.update(cx, |v, cx| {
                if v.workspace.daily.preparing
                    && let Some(Overlay::Dialog(Dialog::GitReview {
                        remote: Some(state),
                        ..
                    })) = &mut v.overlay
                {
                    state.show_progress = true;
                    cx.notify();
                }
            });
        }));
    }

    fn active(&self, kind: &ReviewDialog) -> Option<&RemoteChoice> {
        self.choices
            .get()?
            .iter()
            .find(|row| row.matches(kind.branch()))
    }

    fn accepts(&self, kind: &ReviewDialog, review: &DailyReview) -> bool {
        let ReviewKind::Remote(preview) = &review.kind else {
            return false;
        };
        self.active(kind).is_none_or(|row| {
            preview.branch_ref() == row.branch.reference
                && preview.is_current_branch() == row.current
        })
    }
}

impl ReviewDialog {
    fn branch(&self) -> Option<&OsStr> {
        match self {
            Self::Pull { branch_ref, .. } | Self::Push { branch_ref, .. } => branch_ref.as_deref(),
            Self::Commit { .. } => None,
        }
    }
}

pub(super) struct BranchForm {
    snapshot: Arc<BranchSnapshot>,
    input: Entity<TextField>,
    checkout: bool,
    error: Option<SharedString>,
}

pub(super) struct SetUpstreamForm {
    pub(super) snapshot: Arc<BranchSnapshot>,
    pub(super) reference: OsString,
    pub(super) branch_name: String,
    pub(super) current_upstream: Option<String>,
    pub(super) input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

impl DesktopView {
    pub(super) fn open_branches(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.daily_can_write() {
            self.open_menu(MenuKind::Branches, anchor, window, cx);
            if !self.workspace.daily.branches_loading {
                self.dispatch_daily(DailyAction::LoadBranches, cx);
            }
        }
    }

    pub(super) fn branch_menu_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let daily = &self.workspace.daily;
        let snapshot = daily
            .branches
            .as_ref()
            .filter(|snapshot| Some(snapshot.worktree()) == self.active_worktree());
        if daily.branches_loading && snapshot.is_none() {
            return vec![menu_label(tr!(REVIEW_LOADING_LOCAL_BRANCHES_ACTION), None)];
        }
        let Some(snapshot) = snapshot else {
            return vec![menu_label(
                daily
                    .error
                    .as_deref()
                    .unwrap_or(tr!(REVIEW_NO_LOCAL_BRANCHES_LOADED)),
                None,
            )];
        };
        let enabled = self.daily_can_write() && !daily.branches_loading;
        let create_snapshot = snapshot.clone();
        let create = if enabled && snapshot.head_oid().is_some() {
            menu_item(
                "new-branch",
                tr!(COMMON_NEW_BRANCH_ACTION),
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_branch_form(create_snapshot.clone(), window, cx);
                },
            )
        } else {
            menu_label(
                tr!(COMMON_NEW_BRANCH_ACTION),
                snapshot
                    .head_oid()
                    .is_none()
                    .then(|| tr!(REVIEW_NO_COMMITS_YET).into()),
            )
        };
        let mut items = vec![
            create,
            menu_rule(),
            menu_label(tr!(REVIEW_LOCAL_BRANCHES), None),
        ];
        const MAX_MENU_BRANCHES: usize = 120;
        let current = snapshot.branch_ref();
        let all_branches = snapshot.branches();
        for (index, branch) in all_branches.iter().take(MAX_MENU_BRANCHES).enumerate() {
            let label = branch.name.to_string_lossy().into_owned();
            let is_current = current == Some(branch.reference.as_os_str());
            let occupied_path = branch
                .worktree_path
                .as_ref()
                .filter(|path| *path != &snapshot.worktree().root);
            let occupied = occupied_path.is_some();
            let subtitle = if is_current {
                Some(tr!(COMMON_CURRENT_BRANCH).into())
            } else if let Some(path) = occupied_path {
                Some(tr_format!(ReviewCheckedOut, path = path.display()))
            } else {
                branch.upstream.as_ref().map(|upstream| {
                    format!("{}  {}", tr!(COMMON_UPSTREAM), upstream.to_string_lossy())
                })
            };
            let primary = if is_current {
                menu_label(format!("✓  {label}"), subtitle)
            } else if occupied || !enabled {
                menu_label(label.clone(), subtitle)
            } else {
                let snapshot = snapshot.clone();
                let reference = branch.reference.clone();
                menu_item(
                    ("switch-branch", index),
                    label.clone(),
                    subtitle,
                    cx,
                    move |view, _, window, cx| {
                        if view.daily_can_write()
                            && view.active_worktree() == Some(snapshot.worktree())
                        {
                            view.close_overlay(window, cx);
                            view.dispatch_daily(
                                DailyAction::SwitchBranch {
                                    snapshot: snapshot.clone(),
                                    reference: reference.clone(),
                                },
                                cx,
                            );
                        }
                    },
                )
            };
            let action_snapshot = snapshot.clone();
            let action_ref = branch.reference.clone();
            let action_name = label.clone();
            let row = div()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(div().flex_1().min_w_0().child(primary))
                .when(enabled, |row| {
                    row.child(
                        icon_button(
                            ("branch-more", index),
                            Icon::More,
                            &tr_format!(ReviewActions, label),
                        )
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.replace_menu(
                                MenuKind::BranchActions {
                                    snapshot: action_snapshot.clone(),
                                    reference: action_ref.clone(),
                                    name: action_name.clone(),
                                    is_current,
                                    occupied,
                                },
                                cx,
                            );
                        })),
                    )
                })
                .into_any_element();
            items.push(row);
        }
        if all_branches.len() > MAX_MENU_BRANCHES {
            let omitted = all_branches.len() - MAX_MENU_BRANCHES;
            items.push(menu_rule());
            items.push(menu_label(
                tr_format!(ReviewMoreBranchesHidden, omitted),
                Some(tr!(REVIEW_SEARCH_BRANCH_BRANCHES_PANEL).to_owned()),
            ));
        }
        items
    }

    pub(super) fn branch_action_items(
        &self,
        snapshot: &Arc<BranchSnapshot>,
        reference: &OsStr,
        name: &str,
        is_current: bool,
        occupied: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = vec![
            menu_item(
                "back-to-branches",
                tr!(REVIEW_BACK_BRANCHES),
                None,
                cx,
                |view, _, _, cx| {
                    view.replace_menu(MenuKind::Branches, cx);
                },
            ),
            menu_rule(),
            menu_label(
                name.to_owned(),
                is_current.then(|| tr!(COMMON_CURRENT_BRANCH).into()),
            ),
        ];
        let enabled = self.daily_can_write() && self.active_worktree() == Some(snapshot.worktree());
        if enabled && !is_current && !occupied {
            let snap = snapshot.clone();
            let reference = reference.to_os_string();
            items.push(menu_item(
                "branch-action-switch",
                tr!(REVIEW_CHECKOUT_BRANCH),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch_daily(
                        DailyAction::SwitchBranch {
                            snapshot: snap.clone(),
                            reference: reference.clone(),
                        },
                        cx,
                    );
                },
            ));
        }
        if enabled && !is_current && self.can_start_repo_op() {
            let reference = reference.to_os_string();
            let rebase_ref = reference.clone();
            items.push(menu_item(
                "branch-action-merge",
                tr!(REVIEW_MERGE_INTO_CURRENT_ACTION),
                Some(tr_format!(ReviewMergeIntoCurrentHead, name)),
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_merge_dialog(reference.clone(), window, cx);
                },
            ));
            items.push(menu_item(
                "branch-action-rebase",
                tr!(REVIEW_REBASE_CURRENT_ONTO_ACTION),
                Some(tr_format!(ReviewReplayCurrentCommitsOnto, name)),
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_rebase_dialog(rebase_ref.clone(), window, cx);
                },
            ));
        }
        if enabled {
            let snap = snapshot.clone();
            let reference = reference.to_os_string();
            let current_name = name.to_owned();
            let up_snap = snapshot.clone();
            let up_ref = reference.clone();
            let up_name = current_name.clone();
            let branch_meta = snapshot.local_branch(&up_ref);
            let current_upstream = branch_meta.and_then(upstream_label);
            let ahead = branch_meta.map_or(0, |b| b.ahead);
            let behind = branch_meta.map_or(0, |b| b.behind);
            let upstream_gone = branch_meta.is_some_and(|b| b.upstream_gone);
            if !occupied && let Some(up) = current_upstream.as_deref() {
                let pull_ref = (!is_current).then(|| up_ref.clone());
                let pull_sub = if upstream_gone {
                    tr_format!(CommonUpstreamGone, up)
                } else if is_current {
                    if behind > 0 {
                        tr_format!(ReviewPullBehind, up, behind)
                    } else {
                        tr_format!(ReviewPull, up)
                    }
                } else if behind > 0 {
                    tr_format!(CommonFastForwardBehindNoCheckout, up, behind)
                } else {
                    tr_format!(CommonFastForwardWithoutCheckout, up)
                };
                let pull = self
                    .sync_button(RemoteOperation::Pull, pull_ref)
                    .bind(&up_ref, branch_meta.map_or("", |b| &b.oid));
                items.push(menu_item(
                    "branch-action-pull",
                    pull.label(),
                    Some(pull_sub),
                    cx,
                    move |view, event, window, cx| {
                        view.close_overlay(window, cx);
                        pull.invoke(view, event.modifiers().shift, window, cx);
                    },
                ));
            }
            let push_ref = (!is_current).then(|| up_ref.clone());
            let push_sub = if is_current {
                (ahead > 0).then(|| tr_format!(ReviewCommitAheadPush, ahead))
            } else if ahead > 0 {
                Some(tr_format!(CommonPushAheadNoCheckout, name, ahead))
            } else {
                Some(tr_format!(CommonPushRemoteWithoutCheckout, name))
            };
            let push = self
                .sync_button(RemoteOperation::Push, push_ref)
                .bind(&up_ref, branch_meta.map_or("", |b| &b.oid));
            items.push(menu_item(
                "branch-action-push",
                push.label(),
                push_sub,
                cx,
                move |view, event, window, cx| {
                    view.close_overlay(window, cx);
                    push.invoke(view, event.modifiers().shift, window, cx);
                },
            ));
            items.push(menu_rule());
            items.push(menu_item(
                "branch-action-upstream",
                tr!(COMMON_SET_UPSTREAM_BRANCH_ACTION),
                current_upstream
                    .clone()
                    .map(|u| tr_format!(CommonCurrent, upstream = u))
                    .or_else(|| Some(tr!(REVIEW_BIND_OR_UNSET_REMOTE_TRACKING_BRANCH).into())),
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_set_upstream_dialog(
                        up_snap.clone(),
                        up_ref.clone(),
                        up_name.clone(),
                        current_upstream.clone(),
                        window,
                        cx,
                    );
                },
            ));
            items.push(menu_item(
                "branch-action-rename",
                tr!(REVIEW_RENAME_BRANCH_ACTION),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_rename_branch_dialog(
                        snap.clone(),
                        reference.clone(),
                        current_name.clone(),
                        window,
                        cx,
                    );
                },
            ));
        }
        if enabled && !is_current && !occupied {
            items.push(menu_rule());
            let snap = snapshot.clone();
            let reference = reference.to_os_string();
            let delete_name = name.to_owned();
            items.push(menu_item(
                "branch-action-delete",
                tr!(REVIEW_DELETE_BRANCH_ACTION),
                Some(tr!(REVIEW_SAFE_DELETE_OR_FORCE_DELETE).into()),
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_delete_branch_dialog(
                        snap.clone(),
                        reference.clone(),
                        delete_name.clone(),
                        window,
                        cx,
                    );
                },
            ));
        }
        items
    }

    pub(super) fn open_branch_form(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_worktree() != Some(snapshot.worktree()) {
            return;
        }
        let input = cx.new(|cx| TextField::new(msg::COMMON_BRANCH_NAME, String::new(), false, cx));
        self.open_confirmation(
            Dialog::NewBranch(BranchForm {
                snapshot,
                input: input.clone(),
                checkout: true,
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    fn create_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::NewBranch(form))) = &mut self.overlay else {
            return;
        };
        if target.as_ref() != Some(form.snapshot.worktree()) {
            form.error = Some(tr!(REVIEW_SELECTED_REPOSITORY_CHANGED_REOPEN_BRANCH_MENU).into());
            cx.notify();
            return;
        }
        let input = form.input.read(cx);
        if input.is_composing() {
            return;
        }
        let name = input.text().trim().to_owned();
        if name.is_empty() {
            form.error = Some(tr!(COMMON_ENTER_BRANCH_NAME).into());
            form.input.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let action = DailyAction::CreateBranch {
            snapshot: form.snapshot.clone(),
            name,
            checkout: form.checkout,
        };
        self.close_overlay(window, cx);
        self.dispatch_daily(action, cx);
    }

    pub(super) fn new_branch_dialog(&self, form: &BranchForm, cx: &mut Context<Self>) -> Div {
        let source = format!(
            "{}  {}",
            branch_label(form.snapshot.branch_ref(), form.snapshot.head_oid()),
            form.snapshot.head_oid().unwrap_or_default()
        );
        let current = self.active_worktree() == Some(form.snapshot.worktree());
        let enabled = current && self.daily_can_write();
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|view, _: &Confirm, window, cx| view.create_branch(window, cx)))
            .child(dialog_heading(tr!(COMMON_NEW_BRANCH)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&form.snapshot.worktree().root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(tr!(REVIEW_START_POINT), source))
            .child(form.input.clone())
            .child(
                div()
                    .id("checkout-new-branch")
                    .role(Role::CheckBox)
                    .aria_label(tr!(REVIEW_SWITCH_AFTER_CREATION))
                    .aria_toggled(if form.checkout {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(3.))
                    .px(px(4.))
                    .py(px(3.))
                    .focus_visible(|row| row.bg(rgb(theme().hover)))
                    .child(check_indicator(form.checkout))
                    .child(tr!(REVIEW_SWITCH_AFTER_CREATION))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(Overlay::Dialog(Dialog::NewBranch(form))) = &mut view.overlay {
                            form.checkout = !form.checkout;
                            cx.notify();
                        }
                    })),
            )
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "create-branch",
                if form.checkout {
                    tr!(REVIEW_CREATE_SWITCH)
                } else {
                    tr!(COMMON_CREATE_BRANCH)
                },
                enabled,
                Self::create_branch,
                cx,
            ))
    }

    pub(super) fn open_set_upstream_dialog(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        branch_name: String,
        current_upstream: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = snapshot.worktree().clone();
        if self.active_worktree() != Some(&target) {
            return;
        }
        let initial = current_upstream.clone().unwrap_or_default();
        let input = cx
            .new(|cx| TextField::new(msg::REVIEW_REMOTE_BRANCH_E_G_ORIGIN_MAIN, initial, true, cx));
        self.open_confirmation(
            Dialog::SetUpstream(SetUpstreamForm {
                snapshot,
                reference,
                branch_name,
                current_upstream,
                input: input.clone(),
                error: None,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::LoadRemoteBranches { target }, cx);
        input.focus_handle(cx).focus(window, cx);
    }

    fn confirm_set_upstream(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::SetUpstream(form))) = &mut self.overlay else {
            return;
        };
        if target.as_ref() != Some(form.snapshot.worktree()) {
            form.error = Some(tr!(REVIEW_SELECTED_REPOSITORY_CHANGED_PLEASE_REOPEN).into());
            cx.notify();
            return;
        }
        let field = form.input.read(cx);
        if field.is_composing() {
            return;
        }
        let upstream = field.text().trim().to_owned();
        if upstream.is_empty() {
            form.error = Some(tr!(REVIEW_ENTER_REMOTE_BRANCH_NAME_OR_CLICK_UNSET_UPSTREAM).into());
            form.input.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let snapshot = form.snapshot.clone();
        let reference = form.reference.clone();
        self.close_overlay(window, cx);
        self.dispatch_repo_op(
            RepoOpAction::SetBranchUpstream {
                snapshot,
                reference,
                upstream: Some(upstream),
            },
            cx,
        );
    }

    pub(super) fn set_upstream_dialog(
        &self,
        form: &SetUpstreamForm,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled =
            self.daily_can_write() && self.active_worktree() == Some(form.snapshot.worktree());
        let remote_branches = self
            .workspace
            .repo_ops
            .remote_branches
            .as_ref()
            .filter(|(t, _)| t == form.snapshot.worktree())
            .map(|(_, list)| list.as_slice());
        let loading = self.workspace.repo_ops.remote_branches_loading;
        let unset_snap = form.snapshot.clone();
        let unset_ref = form.reference.clone();
        let has_upstream = form.current_upstream.is_some();

        let branch_chips = match remote_branches {
            _ if loading => div()
                .text_size(px(11.5))
                .text_color(rgb(theme().subtle))
                .child(tr!(REVIEW_LOADING_REMOTE_TRACKING_BRANCHES_ACTION))
                .into_any_element(),
            Some(list) if !list.is_empty() => {
                let input_entity = form.input.clone();
                div()
                    .id("upstream-remote-list")
                    .max_h((viewport_height * 0.28).clamp(px(90.), px(200.)))
                    .overflow_y_scroll()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(list.iter().enumerate().map(|(idx, name)| {
                        let pick = name.clone();
                        let input = input_entity.clone();
                        div()
                            .id(("pick-upstream", idx))
                            .role(Role::Button)
                            .tab_index(0)
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(4.))
                            .hover(|s| s.bg(rgb(theme().active)))
                            .text_size(px(12.))
                            .child(name.clone())
                            .on_click(cx.listener(move |_, _, _, cx| {
                                input.update(cx, |field, cx| field.set_text(pick.clone(), cx));
                                cx.notify();
                            }))
                    }))
                    .into_any_element()
            }
            _ => div()
                .text_size(px(11.5))
                .text_color(rgb(theme().subtle))
                .child(tr!(REVIEW_NO_REMOTE_TRACKING_BRANCHES_FOUND_FETCH_FIRST))
                .into_any_element(),
        };

        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| view.confirm_set_upstream(window, cx)),
            )
            .child(dialog_heading(tr!(COMMON_SET_UPSTREAM_BRANCH)))
            .child(review_detail(
                tr!(REVIEW_LOCAL_BRANCH),
                form.branch_name.clone(),
            ))
            .child(review_detail(
                tr!(REVIEW_CURRENT_UPSTREAM),
                form.current_upstream
                    .clone()
                    .unwrap_or_else(|| tr!(REVIEW_NOT_SET).into()),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted))
                            .child(tr!(
                                REVIEW_SELECT_UPSTREAM_BRANCH_BELOW_OR_ENTER_ONE_MANUALLY
                            )),
                    )
                    .child(form.input.clone())
                    .child(branch_chips),
            )
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(has_upstream, |row| {
                        row.child(
                            danger_button(
                                "unset-upstream-btn",
                                tr!(REVIEW_UNSET_UPSTREAM),
                                enabled,
                            )
                            .when(enabled, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.dispatch_repo_op(
                                        RepoOpAction::SetBranchUpstream {
                                            snapshot: unset_snap.clone(),
                                            reference: unset_ref.clone(),
                                            upstream: None,
                                        },
                                        cx,
                                    );
                                }))
                            }),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        text_button("cancel-set-upstream", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button(
                            "confirm-set-upstream",
                            tr!(REVIEW_SAVE_UPSTREAM),
                            true,
                            enabled,
                        )
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(|view, _, window, cx| {
                                view.confirm_set_upstream(window, cx);
                            }))
                        }),
                    ),
            )
    }

    pub(super) fn prepare_pull_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_remote(RemoteOperation::Pull, window, cx);
        if let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            ..
        })) = &mut self.overlay
        {
            if self.file_viewer_ui.has_dirty_editors(cx) {
                state.reason = Some(tr!(DIRECT_SYNC_UNSAVED).into());
                return;
            }
            // Freeze the size at open so a late log cannot move the Pull button.
            state.popup_rows = Some(
                self.workspace
                    .active_sync_counts()
                    .and_then(|(status, issue, stale)| {
                        if issue.is_some() || stale {
                            None
                        } else {
                            status
                        }
                    })
                    .map_or(5, |s| s.behind.clamp(2, 6) as usize),
            );
        }
    }

    pub(super) fn can_show_pull_popup(&self, kind: &ReviewDialog, target: &WorktreeTarget) -> bool {
        self.active_worktree() == Some(target)
            && (self.workspace.daily.preparing
                || self
                    .workspace
                    .daily
                    .review
                    .as_ref()
                    .is_some_and(|r| kind.matches(target, r)))
    }

    pub(super) fn pull_popup(
        &self,
        kind: &ReviewDialog,
        state: &RemoteReviewState,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let daily = &self.workspace.daily;
        let preview = daily.review.as_ref().and_then(|r| match &r.kind {
            ReviewKind::Remote(p) if !daily.preparing => Some(p.as_ref()),
            _ => None,
        });
        let source = preview.and_then(super::branch_compare::BranchPair::pull);
        let diverged = preview.is_some_and(RemotePreview::is_known_diverged);
        let quick = matches!(
            kind,
            ReviewDialog::Pull {
                strategy: PullStrategy::FastForwardOnly,
                ..
            }
        ) && !diverged;
        let ready =
            preview.is_some() && self.daily_can_write() && !self.daily_ui.review_loader.pending();
        let incoming = preview
            .and_then(|p| daily.incoming(p))
            .or(daily.preparing.then_some(Incoming::Loading));
        let remote = preview.is_none_or(|p| p.remote() != ".");
        let max_rows = state.popup_rows.unwrap_or(6);
        let rows = (((height - px(246.)) / px(45.)).floor() as usize).clamp(2, max_rows);
        let empty = matches!(incoming,Some(Incoming::Ready(c)) if c.latest.is_empty());
        let local_name = preview
            .map(|p| {
                p.branch_ref()
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned()
            })
            .or_else(|| self.workspace.active_branch().map(str::to_owned))
            .unwrap_or_default();
        let upstream = preview
            .map(super::branch_compare::upstream_name)
            .or_else(|| {
                self.workspace
                    .active_upstream()
                    .map(|(name, _)| name.to_owned())
            })
            .unwrap_or_else(|| "…".into());
        let options = |view: &mut DesktopView,
                       _: &gpui::ClickEvent,
                       _: &mut Window,
                       cx: &mut Context<DesktopView>| {
            if let Some(Overlay::Dialog(Dialog::GitReview {
                remote: Some(state),
                ..
            })) = &mut view.overlay
            {
                state.popup_rows = None;
                cx.notify();
            }
        };
        div()
            .flex()
            .flex_col()
            .text_size(px(12.))
            .gap(px(8.))
            .py(px(10.))
            .px(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(dialog_heading(tr!(REVIEW_PULL_PREVIEW)))
                    .child(div().flex_1())
                    .child(
                        icon_button("pull-options", Icon::More, tr!(COMPARE_OPTIONS))
                            .cursor_pointer()
                            .on_click(cx.listener(options)),
                    )
                    .child(
                        icon_button("close-pull-popup", Icon::Close, tr!(COMMON_CLOSE))
                            .cursor_pointer()
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    ),
            )
            .child(super::branch_compare::route(upstream, local_name))
            .child(incoming_commits::panel(
                incoming,
                incoming_commits::PanelSource {
                    known: Some(0),
                    op: RemoteOperation::Pull,
                    fetches: remote,
                    compare: source.clone(),
                },
                &state.incoming,
                cx,
                Placement::Popup(rows),
            ))
            .when(diverged || remote, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(5.))
                        .p(px(7.))
                        .text_size(px(11.5))
                        .bg(rgb(if diverged { t.warn_bg } else { t.accent_bg }))
                        .text_color(rgb(if diverged { t.warning } else { t.muted }))
                        .child(if diverged {
                            tr!(COMPARE_DIVERGED)
                        } else {
                            tr!(COMPARE_PREVIEW_NOTE)
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(super::branch_compare::comparison_link(source.clone(), cx))
                    .child(div().flex_1())
                    .when_some(source.filter(|_| empty && quick), |b, pair| {
                        b.child(
                            text_button("pull-compare-tree", tr!(COMPARE_CURRENT_TREE), false)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.compare_pull(
                                        pair.clone(),
                                        super::branch_compare::ReviewFocus::Tree,
                                        w,
                                        cx,
                                    )
                                })),
                        )
                    })
                    .when(quick, |bar| {
                        bar.child(
                            command_button("confirm-popup-pull", tr!(COMMON_PULL), true, ready)
                                .when(ready, |b| {
                                    b.on_click(
                                        cx.listener(|v, _, w, cx| v.confirm_git_review(w, cx)),
                                    )
                                }),
                        )
                    })
                    .when(!quick, |bar| {
                        bar.child(
                            text_button("expand-pull-options", tr!(COMPARE_OPTIONS), true)
                                .on_click(cx.listener(options)),
                        )
                    }),
            )
    }

    pub(super) fn prepare_remote(
        &mut self,
        kind: RemoteOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prepare_remote_for_branch(kind, None, window, cx);
    }

    pub(super) fn prepare_remote_for_branch(
        &mut self,
        kind: RemoteOperation,
        branch_ref: Option<OsString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.daily_can_write()
            && let Some(target) = self.active_worktree().cloned()
        {
            let dialog_kind = match kind {
                RemoteOperation::Pull => ReviewDialog::Pull {
                    strategy: self.default_pull_strategy,
                    branch_ref: branch_ref.clone(),
                },
                RemoteOperation::Push => ReviewDialog::Push {
                    force_with_lease: false,
                    up_to: None,
                    branch_ref: branch_ref.clone(),
                },
            };
            self.open_git_review(
                dialog_kind,
                target.clone(),
                DailyAction::PrepareRemote {
                    target,
                    kind,
                    branch_ref,
                },
                window,
                cx,
            );
        }
    }

    fn switch_remote_review_branch(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            kind,
            target,
            remote: Some(state),
            ..
        })) = self.overlay.as_mut()
        else {
            return;
        };
        if self.workspace.active_target() != Some(target)
            || self.workspace.writing(target.id)
            || self
                .workspace
                .repo(target.id)
                .is_none_or(|row| row.fetching)
        {
            return;
        }
        let Some(rows) = state.choices.get_mut() else {
            return;
        };
        let Some(next) = rows.get(index) else { return };
        if next.matches(kind.branch()) {
            return;
        }
        let branch_ref = (!next.current).then(|| next.branch.reference.clone());
        if let Some(review) = self.workspace.daily.review.as_ref()
            && kind.matches(target, review)
            && let ReviewKind::Remote(preview) = &review.kind
            && let Some(row) = rows
                .iter_mut()
                .find(|r| r.branch.reference == preview.branch_ref())
        {
            row.last = Some(preview.clone());
        }
        let operation = match kind {
            ReviewDialog::Pull {
                branch_ref: selected,
                ..
            } => {
                *selected = branch_ref.clone();
                RemoteOperation::Pull
            }
            ReviewDialog::Push {
                branch_ref: selected,
                force_with_lease,
                up_to: None,
            } => {
                *selected = branch_ref.clone();
                // Consent to overwrite history is specific to one destination.
                *force_with_lease = false;
                RemoteOperation::Push
            }
            _ => return,
        };
        state.reason = None;
        state.scroll.set_offset(gpui::Point::default());
        state.incoming.reset_scroll();
        state.start_validation(cx);
        // Replace the read in place. This invalidates the old confirmation
        // immediately without reopening the dialog or resyncing other panels.
        self.workspace.dispatch(githalo::workspace::Action::Daily(
            DailyAction::PrepareRemote {
                target: target.clone(),
                kind: operation,
                branch_ref,
            },
        ));
        cx.notify();
    }

    fn checkout_and_pull_review_branch(
        &mut self,
        branch_ref: OsString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        if !matches!(self.workspace.daily.review.as_ref().map(|review| &review.kind),
            Some(ReviewKind::Remote(p)) if p.worktree() == &target
                && p.kind() == RemoteOperation::Pull && !p.is_current_branch()
                && p.branch_ref() == branch_ref && p.is_known_diverged())
        {
            return;
        }
        let Some(snapshot) = self
            .active_branch_snapshot()
            .filter(|s| s.worktree() == &target)
        else {
            return;
        };
        self.pending_pull_after_switch = Some((target, branch_ref.clone()));
        self.close_overlay(window, cx);
        self.dispatch_daily(
            DailyAction::SwitchBranch {
                snapshot,
                reference: branch_ref,
            },
            cx,
        );
    }

    pub(super) fn prepare_push_up_to(
        &mut self,
        oid: String,
        subject: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.daily_can_write()
            && let Some(target) = self.active_worktree().cloned()
        {
            self.open_git_review(
                ReviewDialog::Push {
                    force_with_lease: false,
                    up_to: Some((oid, subject)),
                    branch_ref: None,
                },
                target.clone(),
                DailyAction::PrepareRemote {
                    target,
                    kind: RemoteOperation::Push,
                    branch_ref: None,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn open_git_review(
        &mut self,
        kind: ReviewDialog,
        target: WorktreeTarget,
        action: DailyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let remote =
            (!matches!(kind, ReviewDialog::Commit { .. })).then(|| RemoteReviewState::new(cx));
        self.open_confirmation(
            Dialog::GitReview {
                kind,
                target,
                picker: None,
                remote,
            },
            window,
            cx,
        );
        self.dispatch_daily(action, cx);
    }

    pub(super) fn confirm_git_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            kind,
            target,
            picker,
            remote,
        })) = self.overlay.as_ref()
        else {
            return;
        };
        if let Some(picker) = picker
            && !picker.can_confirm(self, kind)
        {
            return;
        }
        let kind = kind.clone();
        let target = target.clone();
        if !self.daily_can_write() || self.active_worktree() != Some(&target) {
            return;
        }
        let Some(review_ref) = self
            .workspace
            .daily
            .review
            .as_ref()
            .filter(|review| kind.matches(&target, review))
        else {
            return;
        };
        if remote
            .as_ref()
            .is_some_and(|r| !r.accepts(&kind, review_ref))
            || self.daily_ui.review_loader.pending()
            || kind.blocked_fast_forward(review_ref)
        {
            return;
        }
        let review_id = review_ref.id;
        let preview_is_current = match &review_ref.kind {
            ReviewKind::Remote(preview) => preview.is_current_branch(),
            ReviewKind::Commit { .. } => true,
        };
        match kind {
            ReviewDialog::Commit { push_after } => {
                if push_after {
                    self.pending_push_commit = Some(target);
                } else {
                    self.pending_push_commit = None;
                }
                self.dispatch_daily(
                    DailyAction::ConfirmCommit {
                        id: review_id,
                        options: self.commit_options(),
                    },
                    cx,
                );
            }
            ReviewDialog::Pull { strategy, .. } => {
                let effective_strategy = if preview_is_current {
                    self.default_pull_strategy = strategy;
                    self.save_preferences();
                    strategy
                } else {
                    PullStrategy::FastForwardOnly
                };
                self.dispatch_daily(
                    DailyAction::ConfirmRemote {
                        id: review_id,
                        pull: effective_strategy,
                        push: PushOptions::default(),
                    },
                    cx,
                );
            }
            ReviewDialog::Push {
                force_with_lease,
                up_to,
                ..
            } => {
                self.dispatch_daily(
                    DailyAction::ConfirmRemote {
                        id: review_id,
                        pull: PullStrategy::FastForwardOnly,
                        push: PushOptions {
                            force_with_lease,
                            up_to_oid: up_to.map(|(oid, _)| oid),
                        },
                    },
                    cx,
                );
            }
        }
        self.dismiss_overlay_after_submit(window, cx);
    }

    // Follow the target bound to the failed preview, including a non-HEAD
    // branch. Opening the existing form never submits it.
    fn inspect_review_branch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview { kind, target, .. })) = &self.overlay else {
            return;
        };
        let Some(snapshot) = self
            .active_branch_snapshot()
            .filter(|s| s.worktree() == target)
        else {
            return;
        };
        if self.active_worktree() != Some(target)
            || self.workspace.daily.preparing
            || self.workspace.daily.error.is_none()
        {
            return;
        }
        let requested = match kind {
            ReviewDialog::Pull { branch_ref, .. } | ReviewDialog::Push { branch_ref, .. } => {
                branch_ref.as_deref().or(snapshot.branch_ref())
            }
            _ => None,
        };
        let Some(branch) = requested.and_then(|r| snapshot.local_branch(r)) else {
            self.notice =
                Some(tr!(REVIEW_SELECTED_REPOSITORY_CHANGED_REOPEN_BRANCH_MENU).to_owned());
            cx.notify();
            return;
        };
        let reference = branch.reference.clone();
        let name = branch.name.to_string_lossy().into_owned();
        let upstream = upstream_label(branch);
        self.open_set_upstream_dialog(snapshot, reference, name, upstream, w, cx);
    }

    pub(super) fn git_review_dialog(
        &self,
        kind: &ReviewDialog,
        target: &WorktreeTarget,
        remote: Option<&RemoteReviewState>,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let daily = &self.workspace.daily;
        if let Some(state) = remote {
            self.populate_remote_choices(state, kind, target);
        }
        let current = self.active_worktree() == Some(target);
        let review = daily.review.as_ref().filter(|review| {
            current
                && kind.matches(target, review)
                && remote.is_none_or(|state| state.accepts(kind, review))
        });
        let ready = review.is_some_and(|r| !kind.blocked_fast_forward(r))
            && self.daily_can_write()
            && !self.daily_ui.review_loader.pending();
        let path = githalo::platform::display_path(&target.root)
            .display()
            .to_string();
        let content = match (review, remote) {
            (
                Some(DailyReview {
                    id: review_id,
                    kind:
                        ReviewKind::Commit {
                            preview,
                            message,
                            scope,
                        },
                }),
                None,
            ) => {
                let push_after = matches!(kind, ReviewDialog::Commit { push_after: true });
                let files = preview
                    .files
                    .iter()
                    .map(path_label)
                    .collect::<Vec<_>>()
                    .join("\n");
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(review_detail(
                        tr!(REVIEW_LOCAL_BRANCH),
                        branch_label(
                            preview.head.branch_ref.as_deref(),
                            preview.head.oid.as_deref(),
                        ),
                    ))
                    .child(review_detail(tr!(REVIEW_COMMIT_SCOPE), scope.clone()))
                    .child(review_detail(tr!(COMMON_COMMIT_MESSAGE), message.clone()))
                    .when(self.commit_no_verify, |pane| {
                        pane.child(super::daily::skipped_checks_notice())
                    })
                    .child(review_detail(tr!(COMMON_CHANGED_FILES), files))
                    .child(
                        div()
                            .id("commit-push-after-toggle")
                            .role(Role::CheckBox)
                            .aria_label(tr!(REVIEW_OPEN_PUSH_CONFIRMATION_AFTER_COMMITTING))
                            .aria_toggled(if push_after {
                                Toggled::True
                            } else {
                                Toggled::False
                            })
                            .tab_index(0)
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .rounded(px(4.))
                            .px(px(6.))
                            .py(px(4.))
                            .hover(|s| s.bg(rgb(theme().hover)))
                            .child(check_indicator(push_after))
                            .child(tr!(REVIEW_PREVIEW_PUSH_AFTER_COMMITTING_COMMIT_PUSH))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::GitReview {
                                    kind: ReviewDialog::Commit { push_after },
                                    ..
                                })) = &mut view.overlay
                                {
                                    *push_after = !*push_after;
                                    cx.notify();
                                }
                            })),
                    )
                    .when(self.daily_ui.review_loader.pending(), |body| {
                        body.child(
                            div()
                                .h((viewport_height * 0.35).clamp(px(100.), px(270.)))
                                .child(empty(tr!(LOG_LOADING_DIFF_ACTION))),
                        )
                    })
                    .children(
                        self.daily_ui
                            .review_patch
                            .as_ref()
                            .filter(|(id, _)| id == review_id)
                            .map(|(_, patch)| {
                                let patch = patch.clone();
                                let count = patch.lines.len();
                                let longest = patch.longest;
                                uniform_list("commit-preview-lines", count, move |range, _, _| {
                                    let syntax_guard = patch.borrow_syntax();
                                    range
                                        .filter_map(|index| {
                                            let line = patch.lines.get(index)?;
                                            let spans = syntax_guard
                                                .as_ref()
                                                .map_or(&[][..], |s| s.unified_at(index));
                                            Some(line.row(spans))
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .with_width_from_item(longest)
                                .with_horizontal_sizing_behavior(
                                    ListHorizontalSizingBehavior::Unconstrained,
                                )
                                .h((viewport_height * 0.35).clamp(px(100.), px(270.)))
                                .bg(rgb(theme().panel))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(theme().border))
                            }),
                    )
            }
            (
                Some(DailyReview {
                    kind: ReviewKind::Remote(preview),
                    ..
                }),
                Some(state),
            ) => self.remote_review(Some(preview), kind, state, cx),
            (None, Some(state)) if current && daily.preparing => {
                let cached = state.active(kind).and_then(|choice| choice.last.as_deref());
                self.remote_review(cached, kind, state, cx)
            }
            _ => {
                let (message, color) = if !current {
                    (
                        tr!(REVIEW_SELECTED_REPOSITORY_CHANGED_SELECT_OPERATION_AGAIN),
                        theme().error,
                    )
                } else if daily.preparing {
                    (tr!(REVIEW_LOADING_OPERATION_PREVIEW_ACTION), theme().subtle)
                } else if let Some(error) = &daily.error {
                    (error.as_str(), theme().error)
                } else {
                    (
                        tr!(REVIEW_PREVIEW_CHANGED_SELECT_OPERATION_AGAIN),
                        theme().subtle,
                    )
                };
                let can_inspect = current
                    && !daily.preparing
                    && daily.error.is_some()
                    && matches!(kind, ReviewDialog::Push { .. } | ReviewDialog::Pull { .. })
                    && self
                        .active_branch_snapshot()
                        .is_some_and(|s| s.worktree() == target);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .items_start()
                    .child(
                        div()
                            .w_full()
                            .rounded(px(7.))
                            .p(px(12.))
                            .bg(rgb(if current && daily.preparing {
                                theme().card
                            } else {
                                theme().danger_bg
                            }))
                            .text_color(rgb(color))
                            .child(message.to_owned()),
                    )
                    .when(can_inspect, |d| {
                        d.child(
                            text_button(
                                "review-branch-settings",
                                tr!(REVIEW_BRANCH_SETTINGS),
                                false,
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.inspect_review_branch(w, cx))),
                        )
                    })
            }
        };
        let is_force_push = matches!(
            kind,
            ReviewDialog::Push {
                force_with_lease: true,
                ..
            }
        );
        let diverged_switch_ref = review.and_then(|r| match &r.kind {
            ReviewKind::Remote(p)
                if p.kind() == RemoteOperation::Pull
                    && !p.is_current_branch()
                    && p.is_known_diverged() =>
            {
                let target_ref = p.branch_ref();
                let can_switch = self
                    .active_branch_snapshot()
                    .filter(|snap| snap.worktree() == target)
                    .is_some_and(|snap| {
                        snap.local_branch(target_ref).is_some_and(|b| {
                            b.worktree_path
                                .as_ref()
                                .is_none_or(|wp| wp == &snap.worktree().root)
                        })
                    });
                can_switch.then(|| target_ref.to_os_string())
            }
            _ => None,
        });
        let checking = remote.is_some() && current && daily.preparing;
        let show_progress = checking && remote.is_some_and(|state| state.show_progress);
        let known_blocked = matches!(
            kind,
            ReviewDialog::Pull {
                strategy: PullStrategy::FastForwardOnly,
                branch_ref: None
            }
        ) && remote
            .and_then(|s| s.active(kind))
            .is_some_and(RemoteChoice::diverged);
        let confirm_button = if is_force_push {
            danger_button("confirm-git-review", kind.confirm_label(), ready).when(ready, |button| {
                button.on_click(
                    cx.listener(|view, _, window, cx| view.confirm_git_review(window, cx)),
                )
            })
        } else if diverged_switch_ref.is_some() {
            text_button("confirm-git-review", tr!(REVIEW_TRY_FAST_FORWARD), ready).when(
                ready,
                |button| {
                    button.on_click(
                        cx.listener(|view, _, window, cx| view.confirm_git_review(window, cx)),
                    )
                },
            )
        } else {
            command_button(
                "confirm-git-review",
                kind.confirm_label(),
                true,
                ButtonAvailability::for_refresh(
                    ready,
                    checking && !show_progress && !known_blocked,
                ),
            )
            .when(ready, |button| {
                button.on_click(
                    cx.listener(|view, _, window, cx| view.confirm_git_review(window, cx)),
                )
            })
        };
        let checkout_and_pull_btn = diverged_switch_ref.map(|switch_ref| {
            command_button(
                "checkout-and-pull-review",
                tr!(REVIEW_CHECKOUT_PULL),
                true,
                ready,
            )
            .when(ready, |button| {
                button.on_click(cx.listener(move |view, _, window, cx| {
                    view.checkout_and_pull_review_branch(switch_ref.clone(), window, cx);
                }))
            })
        });
        let body = div().flex().flex_col().gap(px(10.)).min_h_0();
        let body = if let Some(state) = remote {
            let pull = matches!(kind, ReviewDialog::Pull { .. });
            let title = if pull {
                tr!(REVIEW_PULL_PREVIEW)
            } else {
                kind.title()
            };
            let switcher = self.remote_branch_quick_switcher(state, kind, cx);
            let available = viewport_height - px(if switcher.is_some() { 185. } else { 147. });
            // Only the details and the incoming commits may scroll; changing
            // targets cannot move the header, the switcher, or the action bar.
            let base_height = if pull { 215. } else { 277. };
            let reserved = viewport_height - available + px(base_height + 10.);
            let rows = incoming_commits::visible_rows(viewport_height, reserved);
            let incoming_height = incoming_commits::panel_height(rows);
            // In a short window the commits follow the details in the scrolling
            // area, so they cannot hide a warning or the strategy.
            let below = pull && reserved + incoming_height <= viewport_height;
            let height = if pull && !below {
                available.max(px(116.))
            } else {
                let taken = if below {
                    incoming_height + px(10.)
                } else {
                    px(0.)
                };
                px(base_height + if state.expanded { 185. } else { 0. })
                    .min((available - taken).max(px(116.)))
            };
            let incoming = pull.then(|| {
                let choice = state.active(kind);
                let preview = match review.map(|review| &review.kind) {
                    Some(ReviewKind::Remote(preview)) => Some(preview),
                    _ if current && daily.preparing => choice.and_then(|c| c.last.as_ref()),
                    _ => None,
                };
                incoming_commits::panel(
                    preview
                        .and_then(|preview| daily.incoming(preview))
                        .or_else(|| {
                            if !checking {
                                return None;
                            }
                            choice
                                .and_then(|c| c.range.as_ref())
                                .and_then(|range| daily.incoming_range(range))
                                .filter(|state| matches!(state, Incoming::Ready(_)))
                        })
                        .or(checking.then_some(Incoming::Loading)),
                    incoming_commits::PanelSource {
                        known: Some(choice.map_or(0, |c| c.count as u64)),
                        op: RemoteOperation::Pull,
                        fetches: preview.is_none_or(|preview| preview.remote() != "."),
                        compare: preview
                            .filter(|_| !checking)
                            .and_then(|p| super::branch_compare::BranchPair::pull(p)),
                    },
                    &state.incoming,
                    cx,
                    if below {
                        Placement::Below(rows)
                    } else {
                        Placement::Inline
                    },
                )
            });
            let (inline, incoming) = if below {
                (None, incoming)
            } else {
                (incoming, None)
            };
            body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .flex_shrink_0()
                    .child(dialog_heading(title))
                    .child(
                        div()
                            .id("remote-review-path")
                            .min_w_0()
                            .flex_1()
                            .tooltip(tooltip(path.clone()))
                            .child(
                                elide(path)
                                    .text_ellipsis_middle()
                                    .text_color(rgb(theme().muted))
                                    .text_size(px(11.5)),
                            ),
                    )
                    .child(
                        icon_button("close-remote-review", Icon::Close, tr!(COMMON_CLOSE))
                            .size(px(24.))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _, w, cx| view.close_overlay(w, cx))),
                    ),
            )
            .children(switcher)
            .child(
                div()
                    .id("remote-review-content")
                    .h(height)
                    .flex_shrink_0()
                    .track_scroll(&state.scroll)
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .when_some(state.reason.as_ref(), |d, reason| {
                                let short = reason.lines().next().unwrap_or(reason);
                                d.child(
                                    div()
                                        .px(px(10.))
                                        .py(px(7.))
                                        .bg(rgb(theme().warn_bg))
                                        .rounded(px(6.))
                                        .text_color(rgb(theme().warning))
                                        .text_size(px(12.))
                                        .child(
                                            div()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr!(DIRECT_SYNC_REVIEW)),
                                        )
                                        .child(
                                            if state.expanded || review.is_none() && !checking {
                                                div().child(reason.clone()).into_any_element()
                                            } else {
                                                elide(short.to_owned())
                                                    .id("direct-sync-reason")
                                                    .tooltip(tooltip(reason.clone()))
                                                    .into_any_element()
                                            },
                                        ),
                                )
                            })
                            .child(content.flex_shrink_0())
                            .children(inline),
                    ),
            )
            .children(incoming)
        } else {
            body.child(dialog_heading(kind.title())).child(
                div()
                    .id("review-content")
                    .min_h_0()
                    .max_h(viewport_height - px(146.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(review_detail(tr!(COMMON_REPOSITORY), path))
                    .child(content),
            )
        };
        body.child(
            div()
                .flex()
                .flex_shrink_0()
                .justify_end()
                .items_center()
                .gap(px(8.))
                .when(show_progress, |row| {
                    row.child(
                        elide(tr!(REVIEW_LOADING_OPERATION_PREVIEW_ACTION))
                            .flex_1()
                            .text_color(rgb(theme().subtle))
                            .text_size(px(11.5)),
                    )
                })
                .child(
                    text_button("cancel-git-dialog", tr!(COMMON_CANCEL), false).on_click(
                        cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                    ),
                )
                .child(confirm_button.when(remote.is_some(), |b| b.min_w(px(98.)).justify_center()))
                .children(checkout_and_pull_btn),
        )
    }

    fn remote_review(
        &self,
        preview: Option<&RemotePreview>,
        dialog_kind: &ReviewDialog,
        state: &RemoteReviewState,
        cx: &mut Context<Self>,
    ) -> Div {
        let pull = matches!(dialog_kind, ReviewDialog::Pull { .. });
        let selected = state.active(dialog_kind);
        let is_current = preview.map_or_else(
            || selected.map_or(dialog_kind.branch().is_none(), |row| row.current),
            RemotePreview::is_current_branch,
        );
        let local_ref = preview
            .map(RemotePreview::branch_ref)
            .or_else(|| selected.map(|r| r.branch.reference.as_os_str()))
            .or_else(|| dialog_kind.branch());
        let local_name = local_ref
            .map(|r| {
                r.to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned()
            })
            .unwrap_or_else(|| self.workspace.active_branch().unwrap_or("—").to_owned());
        let remote_name = if let Some(p) = preview {
            let remote = if p.remote() == "." {
                tr!(REVIEW_LOCAL_REPOSITORY).into()
            } else {
                p.remote().to_string_lossy()
            };
            format!(
                "{remote}/{}",
                p.remote_ref()
                    .to_string_lossy()
                    .trim_start_matches("refs/heads/")
            )
        } else {
            selected
                .and_then(|r| r.destination.clone())
                .unwrap_or_else(|| "—".into())
        };
        let endpoint = |label: &'static str, name: &str, destination: bool| {
            div()
                .min_w_0()
                .flex_1()
                .rounded(px(6.))
                .p(px(10.))
                .bg(rgb(if destination {
                    theme().brand_bg
                } else {
                    theme().sidebar_bg
                }))
                .border_1()
                .border_color(rgb(if destination {
                    theme().brand_border
                } else {
                    theme().border
                }))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().muted))
                        .child(label),
                )
                .child(
                    elide(name.to_owned())
                        .text_ellipsis_middle()
                        .font_weight(FontWeight::SEMIBOLD),
                )
        };
        let local_label = if is_current {
            tr!(REVIEW_LOCAL_BRANCH_CURRENT)
        } else {
            tr!(REVIEW_LOCAL_BRANCH_NON_CURRENT)
        };
        let local = endpoint(local_label, &local_name, pull);
        let dest = endpoint(tr!(COMMON_REMOTE_BRANCH), &remote_name, !pull);
        let (from, to) = if pull { (dest, local) } else { (local, dest) };
        let mut body = div().flex().flex_col().gap(px(9.)).flex_shrink_0().child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(from)
                .child("→")
                .child(to),
        );
        let technical_button = div()
            .id("sync-technical")
            .role(Role::Button)
            .aria_expanded(state.expanded)
            .aria_label(tr!(REVIEW_TECHNICAL_DETAILS))
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(5.))
            .py(px(4.))
            .cursor_pointer()
            .text_color(rgb(theme().muted))
            .text_size(px(12.))
            .hover(|s| s.text_color(rgb(theme().brand_text)))
            .child(icon(
                if state.expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().muted,
            ))
            .child(tr!(REVIEW_TECHNICAL_DETAILS))
            .on_click(cx.listener(|v, _, _, cx| {
                if let Some(Overlay::Dialog(Dialog::GitReview {
                    remote: Some(state),
                    ..
                })) = &mut v.overlay
                {
                    state.expanded = !state.expanded;
                    state.scroll.set_offset(gpui::Point::default());
                    cx.notify();
                }
            }));
        let technical = state.expanded.then(|| {
            let Some(preview) = preview else {
                return div().child(tr!(REVIEW_LOADING_OPERATION_PREVIEW_ACTION));
            };
            let upstream = if is_current {
                self.workspace
                    .repo(preview.worktree().id)
                    .and_then(|repo| repo.upstream.as_deref())
                    .unwrap_or(tr!(COMMON_NO_UPSTREAM))
                    .to_owned()
            } else {
                selected
                    .and_then(|row| upstream_label(&row.branch))
                    .unwrap_or_else(|| tr!(COMMON_NO_UPSTREAM).to_owned())
            };
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(review_detail(
                    tr!(REVIEW_BRANCH),
                    preview.branch_ref().to_string_lossy().into_owned(),
                ))
                .child(review_detail(
                    tr!(REVIEW_TIP),
                    preview.head_oid().to_owned(),
                ))
                .when(!pull, |body| {
                    body.child(review_detail(tr!(REVIEW_UPSTREAM), upstream.clone()))
                })
                .child(review_detail(
                    if pull {
                        tr!(REVIEW_REMOTE)
                    } else {
                        tr!(REVIEW_PUSH_REMOTE)
                    },
                    preview.remote().to_string_lossy().into_owned(),
                ))
                .child(review_detail(
                    if pull {
                        tr!(REVIEW_SOURCE_REF)
                    } else {
                        tr!(REVIEW_TARGET_REF)
                    },
                    preview.remote_ref().to_string_lossy().into_owned(),
                ))
                .children(preview.remote_url().map(|url| {
                    review_detail(tr!(COMMON_REMOTE_URL), url.to_string_lossy().into_owned())
                }))
        });
        match dialog_kind {
            ReviewDialog::Pull { strategy, .. } => {
                let current = if is_current {
                    *strategy
                } else {
                    PullStrategy::FastForwardOnly
                };
                let diverged = preview.map_or_else(
                    || selected.is_some_and(RemoteChoice::diverged),
                    RemotePreview::is_known_diverged,
                );
                let note = match (is_current, diverged) {
                    (false, true) => {
                        tr_format!(ReviewLocalBranchHasDivergedUpstreamCannotFast, local_name)
                    }
                    (false, false) => {
                        tr_format!(ReviewWorktreeFreeFastForwardFfOnlyUpdates, local_name)
                    }
                    (true, true) if current == PullStrategy::FastForwardOnly => {
                        tr!(REVIEW_FF_DIVERGED).to_owned()
                    }
                    (true, true) => tr!(REVIEW_DIVERGED).to_owned(),
                    (true, false) => current.description().to_owned(),
                };
                let strategies = [
                    PullStrategy::FastForwardOnly,
                    PullStrategy::Merge,
                    PullStrategy::Rebase,
                ];
                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme().muted))
                                    .child(tr!(REVIEW_PULL_STRATEGY)),
                            )
                            .child(div().flex_1())
                            .child(technical_button),
                    )
                    .child(div().flex().gap(px(6.)).children(
                        strategies.into_iter().enumerate().map(|(idx, item)| {
                            let selected = current == item;
                            let enabled = is_current && !selected;
                            div()
                                .id(("pull-strategy", idx))
                                .role(Role::Button)
                                .aria_label(item.label())
                                .aria_selected(selected)
                                .flex_1()
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgb(if selected {
                                    theme().active_border
                                } else {
                                    theme().border
                                }))
                                .bg(rgb(if selected {
                                    theme().active
                                } else {
                                    theme().card
                                }))
                                .text_color(rgb(if selected {
                                    theme().brand_text
                                } else if is_current {
                                    theme().text
                                } else {
                                    theme().subtle
                                }))
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .when(is_current, |el| {
                                    el.tooltip(tooltip(item.description().to_owned()))
                                })
                                .when(enabled, |el| {
                                    el.tab_index(0)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(rgb(theme().hover)))
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            if let Some(Overlay::Dialog(Dialog::GitReview {
                                                kind: ReviewDialog::Pull { strategy, .. },
                                                ..
                                            })) = &mut view.overlay
                                            {
                                                *strategy = item;
                                                cx.notify();
                                            }
                                        }))
                                })
                                .child(item.label())
                        }),
                    ))
                    .child(
                        div()
                            .px(px(10.))
                            .py(px(8.))
                            .rounded(px(6.))
                            .bg(rgb(if diverged {
                                theme().warn_bg
                            } else {
                                theme().sidebar_bg
                            }))
                            .text_size(px(11.5))
                            .text_color(rgb(if diverged {
                                theme().warning
                            } else {
                                theme().muted
                            }))
                            .child(note),
                    );
            }
            ReviewDialog::Push {
                force_with_lease,
                up_to,
                ..
            } => {
                let force = *force_with_lease;
                if let Some((oid, subject)) = up_to {
                    body = body.child(
                        div()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(theme().accent_border))
                            .bg(rgb(theme().accent_bg))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(pill(
                                tr_format!(ReviewUp, value = oid.get(..8).unwrap_or(oid)),
                                theme().card,
                                theme().accent_border,
                                theme().link,
                            ))
                            .child(
                                elide(tr_format!(ReviewPushUpCommitSubject, subject))
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme().text)),
                            ),
                    );
                }
                let force_toggle = div()
                    .id("push-force-with-lease")
                    .cursor_pointer()
                    .role(Role::CheckBox)
                    .aria_label(tr!(REVIEW_FORCE_PUSH_LEASE_FORCE_LEASE))
                    .aria_toggled(if force { Toggled::True } else { Toggled::False })
                    .tab_index(0)
                    .mt(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(4.))
                    .px(px(6.))
                    .py(px(4.))
                    .hover(|s| s.bg(rgb(theme().hover)))
                    .child(check_indicator(force))
                    .child(tr!(REVIEW_FORCE_PUSH_LEASE_FORCE_LEASE))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(Overlay::Dialog(Dialog::GitReview {
                            kind:
                                ReviewDialog::Push {
                                    force_with_lease, ..
                                },
                            ..
                        })) = &mut view.overlay
                        {
                            *force_with_lease = !*force_with_lease;
                            cx.notify();
                        }
                    }));
                body = body
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .child(force_toggle)
                            .child(div().flex_1())
                            .child(technical_button),
                    )
                    .when(force, |body| {
                        body.child(
                            div()
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(theme().danger_border))
                                .bg(rgb(theme().danger_bg))
                                .text_size(px(11.5))
                                .text_color(rgb(theme().error))
                                .child(tr!(
                                    REVIEW_WARNING_FORCE_LEASE_REWRITES_REMOTE_HISTORY_USEFUL
                                )),
                        )
                    });
                if !is_current {
                    body = body.child(
                        div()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .bg(rgb(theme().sidebar_bg))
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted))
                            .child(tr_format!(
                                ReviewPushingNonCurrentBranchDirectlyWithoutSwitching,
                                local_name
                            )),
                    );
                }
            }
            ReviewDialog::Commit { .. } => {}
        }
        if matches!(dialog_kind, ReviewDialog::Push { up_to: None, .. }) {
            if let Some(rows) = preview.and_then(RemotePreview::outgoing) {
                let summary = match rows.len() {
                    0 => tr!(REVIEW_NO_NEW_COMMITS_COMPARED_LOCAL_TRACKING_REF).to_owned(),
                    7 => tr!(REVIEW_FIRST_6_OUTGOING_COMMITS_LOCAL_TRACKING_REF).to_owned(),
                    n => tr_format!(ReviewOutgoingComparedLocalTrackingRef, n),
                };
                body = body
                    .child(div().font_weight(FontWeight::MEDIUM).child(summary))
                    .children(rows.iter().take(6).map(|(oid, title)| {
                        div()
                            .flex()
                            .gap(px(9.))
                            .items_center()
                            .child(
                                div()
                                    .font_family(super::history::mono_font())
                                    .text_color(rgb(theme().link))
                                    .child(oid.get(..8).unwrap_or(oid).to_owned()),
                            )
                            .child(elide(title.clone()))
                    }));
            } else if preview.is_some() {
                body = body.child(
                    div()
                        .text_color(rgb(theme().muted))
                        .child(tr!(REVIEW_DESTINATION_HAS_NO_LOCAL_TRACKING_REFERENCE)),
                );
            }
        }
        body.children(technical)
    }

    fn populate_remote_choices(
        &self,
        state: &RemoteReviewState,
        kind: &ReviewDialog,
        target: &WorktreeTarget,
    ) {
        if state.choices.get().is_some()
            || matches!(kind, ReviewDialog::Push { up_to: Some(_), .. })
        {
            return;
        }
        let Some(snapshot) = self
            .active_branch_snapshot()
            .filter(|s| s.worktree() == target)
        else {
            return;
        };
        let Some(anchor) = kind.branch().or(snapshot.branch_ref()) else {
            return;
        };
        let pull = matches!(kind, ReviewDialog::Pull { .. });
        let selected = self
            .branches_ui
            .selected_key
            .as_deref()
            .and_then(|k| k.strip_prefix("ref:"));
        let summary = self
            .workspace
            .repo(target.id)
            .filter(|r| !r.branch_counts_stale() && &r.target == target)
            .and_then(|r| r.branch_summary.as_deref());
        state.choices.get_or_init(|| {
            snapshot
                .quick_branches(
                    pull,
                    anchor,
                    selected,
                    self.workspace.branch_filter.as_deref(),
                )
                .into_iter()
                .map(|branch| {
                    let delta = summary.and_then(|s| s.branch(&branch.reference, &branch.oid));
                    let (count, destination) = if pull {
                        (branch.behind, upstream_label(branch))
                    } else {
                        (
                            delta.map_or(branch.ahead, |d| d.counts.ahead as usize),
                            delta.and_then(|d| d.push.as_ref()).map(|d| d.label.clone()),
                        )
                    };
                    RemoteChoice {
                        branch: branch.clone(),
                        current: snapshot.branch_ref() == Some(branch.reference.as_os_str()),
                        count,
                        destination,
                        last: None,
                        range: delta
                            .filter(|d| {
                                d.current
                                    == (snapshot.branch_ref() == Some(branch.reference.as_os_str()))
                            })
                            .and_then(|d| d.incoming_range()),
                    }
                })
                .collect()
        });
    }

    fn remote_branch_quick_switcher(
        &self,
        state: &RemoteReviewState,
        kind: &ReviewDialog,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let candidates = state.choices.get()?;
        if candidates.len() < 2 {
            return None;
        }
        let is_pull = matches!(kind, ReviewDialog::Pull { .. });
        Some(
            div()
                .flex()
                .min_w_0()
                .flex_shrink_0()
                .items_center()
                .gap(px(5.))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme().muted))
                        .child(tr!(REVIEW_TARGET_BRANCH)),
                )
                .children(candidates.iter().enumerate().map(|(idx, row)| {
                    let is_selected = row.matches(kind.branch());
                    let short = row.branch.name.to_string_lossy().into_owned();
                    let count = row.count;
                    let suffix = match (row.current, count > 0, is_pull) {
                        (true, true, true) => {
                            format!(" ({} · ↓{count})", tr!(COMMON_CURRENT_REVIEW))
                        }
                        (true, true, false) => {
                            format!(" ({} · ↑{count})", tr!(COMMON_CURRENT_REVIEW))
                        }
                        (true, false, _) => format!(" ({})", tr!(COMMON_CURRENT_REVIEW)),
                        (false, true, true) => format!(" ↓{count}"),
                        (false, true, false) => format!(" ↑{count}"),
                        (false, false, _) => String::new(),
                    };
                    let label = format!("{short}{suffix}");
                    div()
                        .id(("remote-branch-pill", idx))
                        .role(Role::Button)
                        .aria_label(label.clone())
                        .aria_selected(is_selected)
                        .tab_index(0)
                        .min_w_0()
                        .flex()
                        .items_center()
                        .h(px(28.))
                        .px(px(8.))
                        .rounded(px(5.))
                        .border_1()
                        .border_color(rgb(if is_selected {
                            theme().accent_border
                        } else {
                            theme().border
                        }))
                        .bg(rgb(if is_selected {
                            theme().accent_bg
                        } else {
                            theme().sidebar_bg
                        }))
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(if is_selected {
                            theme().link
                        } else {
                            theme().text
                        }))
                        .focus_visible(|s| s.border_color(rgb(theme().brand)))
                        .when(short.len() > 14, |el| el.tooltip(tooltip(label)))
                        .when(!is_selected, |el| {
                            el.cursor_pointer()
                                .hover(|s| s.bg(rgb(theme().hover)))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.switch_remote_review_branch(idx, cx);
                                }))
                        })
                        .child(elide(short).text_ellipsis_middle())
                        .when(!suffix.is_empty(), |el| {
                            el.child(div().flex_shrink_0().child(suffix))
                        })
                })),
        )
    }

    pub(super) fn review_buttons(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        confirm: fn(&mut DesktopView, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        div()
            .flex()
            .flex_shrink_0()
            .justify_end()
            .items_center()
            .gap(px(8.))
            .child(
                text_button("cancel-git-dialog", tr!(COMMON_CANCEL), false)
                    .on_click(cx.listener(|view, _, window, cx| view.close_overlay(window, cx))),
            )
            .child(
                command_button(id, label, true, enabled).when(enabled, |button| {
                    button
                        .on_click(cx.listener(move |view, _, window, cx| confirm(view, window, cx)))
                }),
            )
    }
}

fn menu_label(label: impl Into<SharedString>, subtitle: Option<String>) -> AnyElement {
    let label = label.into();
    super::overlay::record_menu_height(if subtitle.is_some() { 42.0 } else { 27.0 });
    div()
        .flex()
        .flex_col()
        .min_h(px(27.))
        .justify_center()
        .px(px(8.))
        .py(px(3.))
        .text_color(rgb(theme().muted))
        .child(elide(label))
        .children(subtitle.map(|subtitle| {
            div()
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
                .child(subtitle)
        }))
        .into_any_element()
}

pub(super) fn review_label(label: &'static str) -> Div {
    div()
        .w(rems(if is_zh() { 4.5 } else { 7.5 }))
        .flex_shrink_0()
        .text_color(rgb(theme().muted))
        .font_weight(FontWeight::MEDIUM)
        .child(label)
}

pub(super) fn review_detail(
    label: &'static str,
    value: impl Into<SharedString>,
) -> impl IntoElement {
    let value = value.into();
    div()
        .id(label)
        .role(Role::Label)
        .aria_label(format!("{label} {value}"))
        .flex()
        .items_start()
        .gap(px(8.))
        .min_w_0()
        .child(review_label(label))
        .child(div().min_w_0().flex_1().child(value))
}

pub(super) fn branch_label(reference: Option<&OsStr>, oid: Option<&str>) -> String {
    reference
        .map(|reference| reference.to_string_lossy().into_owned())
        .unwrap_or_else(|| {
            oid.map_or_else(
                || tr!(COMMON_DETACHED_HEAD).into(),
                |oid| tr_format!(ReviewDetachedHead, value = oid.get(..8).unwrap_or(oid)),
            )
        })
}
