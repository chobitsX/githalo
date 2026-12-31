//! One explicit click binds the displayed worktree, branch, and destination.
//! The preview and the actual write still go through the regular Git workers.
use super::super::Action;
use super::*;
use githalo::branch_ops::sync::BranchSummary;

#[derive(Clone)]
pub(in crate::ui) struct SyncButton {
    kind: RemoteOperation,
    branch_ref: Option<OsString>,
    summary: Option<Arc<BranchSummary>>,
}

impl SyncButton {
    // Menu rows can outlive the branch snapshot they were built from. Never
    // turn a click on a previously checked-out branch into a direct HEAD write.
    pub(in crate::ui) fn bind(mut self, reference: &OsStr, oid: &str) -> Self {
        self.summary = self.summary.filter(|summary| {
            summary
                .branch(reference, oid)
                .is_some_and(|row| row.current == self.branch_ref.is_none())
        });
        self
    }

    pub(in crate::ui) fn label(&self) -> &'static str {
        match (self.kind, self.branch_ref.is_some(), self.summary.is_some()) {
            (RemoteOperation::Pull, true, true) => tr!(REVIEW_FAST_FORWARD),
            (RemoteOperation::Pull, true, false) => tr!(COMMON_FAST_FORWARD_UPDATE_ACTION),
            (RemoteOperation::Pull, false, true) => tr!(COMMON_PULL),
            (RemoteOperation::Pull, false, false) => tr!(COMMON_PULL_ACTION),
            (RemoteOperation::Push, _, true) => tr!(COMMON_PUSH),
            (RemoteOperation::Push, _, false) => tr!(COMMON_PUSH_ACTION),
        }
    }

    fn destination_label(&self) -> Option<&str> {
        let branch = self
            .summary
            .as_ref()?
            .for_action(self.branch_ref.as_deref())?;
        Some(&branch.destination(self.kind)?.label)
    }

    pub(in crate::ui) fn toolbar_tip(&self) -> Option<String> {
        let target = self.destination_label()?;
        Some(match self.kind {
            RemoteOperation::Pull => tr_format!(WindowDirectPullTip, target),
            RemoteOperation::Push => tr_format!(WindowDirectPushTip, target),
        })
    }

    pub(in crate::ui) fn tip(&self) -> Option<String> {
        let target = self.destination_label()?;
        Some(match self.kind {
            RemoteOperation::Pull => tr_format!(DirectSyncPullTip, target),
            RemoteOperation::Push => tr_format!(DirectSyncPushTip, target),
        })
    }

    pub(in crate::ui) fn invoke(
        &self,
        view: &mut DesktopView,
        review: bool,
        window: &mut Window,
        cx: &mut Context<DesktopView>,
    ) {
        if !view.daily_can_write() {
            return;
        }
        let Some(summary) = self.summary.as_ref().filter(|_| !review) else {
            view.prepare_remote_for_branch(self.kind, self.branch_ref.clone(), window, cx);
            return;
        };
        if !view.workspace.can_review_summary(summary) {
            view.notice = Some(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).to_owned());
            cx.notify();
            return;
        }
        if self.kind == RemoteOperation::Pull
            && self.branch_ref.is_none()
            && view.file_viewer_ui.has_dirty_editors(cx)
        {
            self.review(view, tr!(DIRECT_SYNC_UNSAVED).to_owned(), window, cx);
            return;
        }
        view.workspace
            .dispatch(Action::Daily(DailyAction::PrepareDirect {
                summary: summary.clone(),
                branch_ref: self.branch_ref.clone(),
                kind: self.kind,
            }));
        if let Some(id) = view.workspace.daily.direct_request() {
            view.direct_sync = Some(DirectSync {
                button: self.clone(),
                phase: Phase::Checking(id),
            });
        }
        cx.notify();
    }

    fn review(
        &self,
        view: &mut DesktopView,
        reason: String,
        window: &mut Window,
        cx: &mut Context<DesktopView>,
    ) {
        view.prepare_remote_for_branch(self.kind, self.branch_ref.clone(), window, cx);
        if let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            ..
        })) = &mut view.overlay
        {
            state.reason = Some(reason[..reason.floor_char_boundary(1024)].to_owned());
        }
    }
}

pub(in crate::ui) struct DirectSync {
    button: SyncButton,
    phase: Phase,
}

enum Phase {
    Checking(u64),
    Writing(u64),
    Review(String),
    Choose(u64),
}

impl DesktopView {
    pub(in crate::ui) fn sync_button(
        &self,
        kind: RemoteOperation,
        branch_ref: Option<OsString>,
    ) -> SyncButton {
        let summary = self
            .workspace
            .selected
            .and_then(|id| self.workspace.repo(id))
            .and_then(|row| row.branch_summary.as_ref())
            .filter(|s| self.workspace.can_review_summary(s))
            .filter(|_| {
                kind != RemoteOperation::Push
                    || self
                        .active_branch_snapshot()
                        .is_none_or(|s| s.tag_remotes().len() == 1 && !s.has_push_choices())
            })
            .filter(|s| {
                let Some(b) = s.for_action(branch_ref.as_deref()) else {
                    return false;
                };
                if b.occupied
                    || b.current != branch_ref.is_none()
                    || (b.current && self.workspace.active_branch() != Some(b.name.as_str()))
                    || b.pull.is_none()
                {
                    return false;
                }
                match kind {
                    RemoteOperation::Pull => {
                        !b.current || self.default_pull_strategy == PullStrategy::FastForwardOnly
                    }
                    RemoteOperation::Push => {
                        b.push == b.pull
                            && b.push.as_ref().is_some_and(|d| d.reference == b.reference)
                    }
                }
            })
            .cloned();
        SyncButton {
            kind,
            branch_ref,
            summary,
        }
    }

    pub(in crate::ui) fn checking_remote(&self, kind: RemoteOperation) -> bool {
        self.direct_sync
            .as_ref()
            .is_some_and(|d| d.button.kind == kind && matches!(d.phase, Phase::Checking(_)))
    }

    // Run in the workspace update path, never in a frame's rendering code.
    pub(in crate::ui) fn sync_direct_action(&mut self, cx: &mut Context<Self>) {
        let Some(mut pending) = self.direct_sync.take() else {
            return;
        };
        let button = &pending.button;
        let Some(summary) = &button.summary else {
            return;
        };
        let target = &summary.target;
        if self.active_worktree() != Some(target) {
            return;
        }
        match pending.phase {
            Phase::Checking(id) => {
                if self.workspace.daily.direct_request() != Some(id) {
                    return;
                }
                if self.overlay.is_some() || !self.workspace.can_review_summary(summary) {
                    self.workspace
                        .dispatch(Action::Daily(DailyAction::CancelReview));
                    self.notice = Some(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN).to_owned());
                    return;
                }
                if button.kind == RemoteOperation::Push
                    && self
                        .workspace
                        .daily
                        .push_targets
                        .as_ref()
                        .is_some_and(|t| t.requires_choice())
                {
                    pending.phase = Phase::Choose(id);
                    self.direct_sync = Some(pending);
                    return;
                }
                if self.workspace.daily.preparing {
                    self.direct_sync = Some(pending);
                    return;
                }
                let unsaved = button.kind == RemoteOperation::Pull
                    && button.branch_ref.is_none()
                    && self.file_viewer_ui.has_dirty_editors(cx);
                let reason = if unsaved {
                    Some(tr!(DIRECT_SYNC_UNSAVED).to_owned())
                } else {
                    self.workspace.daily.error.clone()
                };
                if let Some(reason) = reason {
                    self.workspace
                        .dispatch(Action::Daily(DailyAction::CancelReview));
                    pending.phase = Phase::Review(reason);
                } else {
                    let matches = self.workspace.daily.review.as_ref().is_some_and(|review| {
                        review.id == id
                            && matches!(&review.kind, ReviewKind::Remote(p)
                            if p.kind()==button.kind && p.worktree()==target
                              && branch_matches_preview(button.branch_ref.as_deref(), p))
                    });
                    if !matches {
                        self.workspace
                            .dispatch(Action::Daily(DailyAction::CancelReview));
                        return;
                    }
                    self.workspace
                        .dispatch(Action::Daily(DailyAction::ConfirmRemote {
                            id,
                            pull: PullStrategy::FastForwardOnly,
                            push: PushOptions::default(),
                        }));
                    if self.workspace.writing(target.id)
                        && let Some(serial) = self.workspace.write_serial(target)
                    {
                        pending.phase = Phase::Writing(serial);
                    } else if let Some(err) = self.workspace.daily.error.clone() {
                        pending.phase = Phase::Review(err);
                    } else {
                        return;
                    }
                }
            }
            Phase::Writing(serial) => {
                if self.workspace.write_serial(target) != Some(serial) {
                    return;
                }
                if !self.workspace.writing(target.id) {
                    let Some(reason) = self.workspace.daily.error.clone() else {
                        return;
                    };
                    pending.phase = Phase::Review(reason);
                }
            }
            Phase::Review(_) | Phase::Choose(_) => {}
        }
        self.direct_sync = Some(pending);
    }

    pub(in crate::ui) fn show_direct_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .direct_sync
            .as_ref()
            .is_some_and(|d| matches!(d.phase, Phase::Choose(_)))
        {
            if let Some(DirectSync {
                button,
                phase: Phase::Choose(id),
            }) = self.direct_sync.take()
                && self.overlay.is_none()
                && let Some(target) = button.summary.as_ref().map(|s| s.target.clone())
                && self.workspace.review_direct_push(id)
            {
                let remote = Some(RemoteReviewState::new(cx));
                self.open_confirmation(
                    Dialog::GitReview {
                        kind: ReviewDialog::Push {
                            branch_ref: button.branch_ref,
                            force_with_lease: false,
                            up_to: None,
                        },
                        target,
                        remote,
                        picker: None,
                    },
                    window,
                    cx,
                );
            }
            return;
        }
        if !matches!(
            &self.direct_sync,
            Some(DirectSync {
                phase: Phase::Review(_),
                ..
            })
        ) {
            return;
        }
        if let Some(DirectSync {
            button,
            phase: Phase::Review(reason),
        }) = self.direct_sync.take()
            && self.overlay.is_none()
            && self.daily_can_write()
            && self.active_worktree() == button.summary.as_ref().map(|s| &s.target)
        {
            button.review(self, reason, window, cx);
        }
    }
}
