//! A merge consumes the entire index. Keep ordinary per-file selection,
//! ordinary drafts, amend and push options out of the merge transaction.
use super::*;
use githalo::merge_ops::MergeStatus;

pub(super) struct Draft {
    status: Arc<MergeStatus>,
    field: Entity<TextField>,
}

impl Draft {
    pub(super) fn edited(&self, cx: &gpui::App) -> bool {
        self.field.read(cx).text() != self.status.commit_message()
    }

    fn matches(&self, status: &MergeStatus) -> bool {
        self.status.worktree() == status.worktree()
            && self.status.branch_ref() == status.branch_ref()
            && self.status.head_oid() == status.head_oid()
            && self.status.merge_head() == status.merge_head()
    }
}

impl DesktopView {
    pub(super) fn uses_staging_view(&self) -> bool {
        self.commit_staging_view || self.active_merge().is_some()
    }

    pub(super) fn sync_merge_draft(&mut self, cx: &mut Context<Self>) {
        if self.workspace.repo_ops.loading || self.workspace.repo_ops.state_failed {
            return;
        }
        let Some(worktree) = self.active_worktree() else {
            return;
        };
        let key = draft_key(worktree);
        let Some(status) = self.active_merge().cloned() else {
            self.daily_ui.merge_drafts.remove(&key);
            return;
        };
        if self.workspace.panel != Panel::Commit
            || self
                .daily_ui
                .merge_drafts
                .get(&key)
                .is_some_and(|d| d.matches(&status))
        {
            return;
        }
        let field = cx.new(|cx| {
            let mut f =
                TextField::multiline(msg::MERGE_REVIEW_MESSAGE, cx).with_char_limit(64 * 1024);
            f.set_height(Some(px(68.)), cx);
            f.restore_text(status.commit_message().to_owned(), cx);
            f
        });
        cx.subscribe(&field, |v, field, _: &text_field::Changed, cx| {
            if v.merge_draft() == Some(&field) {
                v.retain_active_tab();
                cx.notify();
            }
        })
        .detach();
        self.daily_ui
            .merge_drafts
            .insert(key, Draft { status, field });
    }

    pub(super) fn merge_draft(&self) -> Option<&Entity<TextField>> {
        let status = self.active_merge()?;
        self.daily_ui
            .merge_drafts
            .get(&draft_key(status.worktree()))
            .filter(|d| d.matches(status))
            .map(|d| &d.field)
    }

    fn merge_ready(&self, status: &Arc<MergeStatus>) -> Option<&Arc<ChangesSnapshot>> {
        if !self.daily_can_write()
            || self.daily_ui.edit.is_some()
            || self.daily_ui.tree_cache.borrow().build.is_some()
        {
            return None;
        }
        self.workspace.merge_review_snapshot(status)
    }

    fn request_merge_commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(status) = self.active_merge().cloned() else {
            return;
        };
        let Some(snapshot) = self.merge_ready(&status).cloned() else {
            return;
        };
        let Some(field) = self.merge_draft() else {
            return;
        };
        let field = field.read(cx);
        if field.is_composing() || field.text().trim().is_empty() {
            return;
        }
        let message = field.text().to_owned();
        if snapshot.unstaged.is_empty() {
            self.dispatch_repo_op(
                RepoOpAction::CommitMerge {
                    status,
                    snapshot,
                    message,
                },
                cx,
            );
        } else {
            self.open_confirmation(
                Dialog::ConfirmMergeCommit {
                    status,
                    snapshot,
                    message,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn merge_composer(&self, status: &Arc<MergeStatus>, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let snapshot = self.merge_ready(status);
        let message = self.merge_draft();
        let valid = message
            .is_some_and(|f| !f.read(cx).is_composing() && !f.read(cx).text().trim().is_empty());
        let can_submit = snapshot.is_some() && valid;
        let conflicts = status.conflicts().len();
        let (hint, color) = if conflicts > 0 {
            (
                tr_format!(RepositoryMergeConflictsFilesLeft, conflicts),
                t.error,
            )
        } else if self.workspace.writing(status.worktree().id) {
            (
                tr!(COMMIT_WAITING_CURRENT_REPOSITORY_OPERATION).to_owned(),
                t.muted,
            )
        } else if let Some(s) = snapshot {
            let staged = s.staged.len();
            let unstaged = s.unstaged.len();
            if !valid {
                (tr!(COMMON_ENTER_VALID_COMMIT_MESSAGE).to_owned(), t.warning)
            } else if unstaged > 0 {
                (tr_format!(MergeReviewExcluded, staged, unstaged), t.warning)
            } else {
                (tr_format!(MergeReviewScope, staged), t.muted)
            }
        } else if !self.workspace.daily.changes_loading
            && !self.workspace.repo_ops.loading
            && (self.workspace.repo_ops.state_failed || self.workspace.daily.changes.is_none())
        {
            (tr!(MERGE_REVIEW_REFRESH).to_owned(), t.error)
        } else {
            (tr!(MERGE_REVIEW_LOADING).to_owned(), t.muted)
        };
        div()
            .key_context("CommitMessageInput")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .gap(px(7.))
            .px(px(14.))
            .py(px(10.))
            .border_t_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.panel))
            .on_action(cx.listener(|v, _: &CommitNow, w, cx| v.request_merge_commit(w, cx)))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr!(MERGE_REVIEW_MESSAGE)),
            )
            .when_some(message.cloned(), |d, input| d.child(input))
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .items_center()
                    .justify_between()
                    .child(
                        elide(hint.clone())
                            .id("merge-scope")
                            .role(Role::Status)
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(rgb(color))
                            .tooltip(tooltip(hint)),
                    )
                    .child(
                        command_button(
                            "finish-merge",
                            tr!(REPOSITORY_COMPLETE_MERGE),
                            true,
                            can_submit,
                        )
                        .when(can_submit, |button| {
                            button
                                .on_click(cx.listener(|v, _, w, cx| v.request_merge_commit(w, cx)))
                        }),
                    ),
            )
    }

    pub(in crate::ui) fn confirm_staged_merge_dialog(
        &self,
        status: &Arc<MergeStatus>,
        snapshot: &Arc<ChangesSnapshot>,
        message: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let valid = self
            .merge_ready(status)
            .is_some_and(|live| Arc::ptr_eq(snapshot, live));
        let status = status.clone();
        let snapshot = snapshot.clone();
        let message = message.to_owned();
        let staged = snapshot.staged.len();
        let unstaged = snapshot.unstaged.len();
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(crate::ui::overlay::dialog_heading(tr!(
                MERGE_REVIEW_CONFIRM_TITLE
            )))
            .child(div().text_color(rgb(theme().muted)).child(if valid {
                tr_format!(MergeReviewConfirmBody, staged, unstaged)
            } else {
                tr!(MERGE_REVIEW_CHANGED).to_owned()
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("back-to-merge", tr!(MERGE_REVIEW_BACK), false)
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .child(
                        command_button(
                            "commit-staged-merge",
                            tr!(MERGE_REVIEW_CONFIRM),
                            true,
                            valid,
                        )
                        .when(valid, |button| {
                            button.on_click(cx.listener(move |v, _, w, cx| {
                                v.close_overlay(w, cx);
                                v.dispatch_repo_op(
                                    RepoOpAction::CommitMerge {
                                        status: status.clone(),
                                        snapshot: snapshot.clone(),
                                        message: message.clone(),
                                    },
                                    cx,
                                )
                            }))
                        }),
                    ),
            )
    }
}
