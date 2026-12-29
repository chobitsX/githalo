use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use githalo::branch_ops::BranchSnapshot;
use githalo::conflict_ops::{ConflictSide, ConflictStrategy};
use githalo::history_ops::{ResetMode, RevertOptions, RevertStatus};
use githalo::merge_ops::{MergeMode, MergeRelation, MergeStatus};
use githalo::staging::{
    ChangeKind, ChangesHead, ChangesSnapshot, CommitOptions, CommitScope, DiffSide, FileChange,
};
use githalo::workspace::{Action, Panel, RepoOpAction, RepoOpPreview};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, SharedString, Stateful,
    Toggled, Window, div, prelude::*, px, rgb,
};

use super::components::*;
use super::daily::check_indicator;
use super::operations::{branch_label, review_detail, review_label};
use super::overlay::{Dialog, Overlay, dialog_heading};
use super::{Confirm, DesktopView, TextField};

pub(super) struct UndoCommitDialog {
    pub(super) target: WorktreeTarget,
    pub(super) oid: String,
    pub(super) subject: String,
}

pub(super) struct ResetDialog {
    pub(super) target: WorktreeTarget,
    pub(super) oid: String,
    pub(super) mode: ResetMode,
}

pub(super) struct RevertDialog {
    pub(super) target: WorktreeTarget,
    pub(super) oid: String,
    pub(super) mainline: usize,
}

pub(super) struct MergeDialog {
    pub(super) target: WorktreeTarget,
    pub(super) source_ref: OsString,
    pub(super) mode: MergeMode,
}

pub(super) struct TagForm {
    pub(super) target: WorktreeTarget,
    pub(super) oid: String,
    pub(super) name_input: Entity<TextField>,
    pub(super) message_input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DeleteTagDialog {
    pub(super) target: WorktreeTarget,
    pub(super) name: String,
}

pub(super) struct BranchAtForm {
    pub(super) target: WorktreeTarget,
    pub(super) start_oid: String,
    pub(super) start_subject: String,
    pub(super) input: Entity<TextField>,
    pub(super) checkout: bool,
    pub(super) error: Option<SharedString>,
}

pub(super) struct RenameBranchForm {
    pub(super) snapshot: Arc<BranchSnapshot>,
    pub(super) reference: OsString,
    pub(super) current_name: String,
    pub(super) input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DeleteBranchForm {
    pub(super) snapshot: Arc<BranchSnapshot>,
    pub(super) reference: OsString,
    pub(super) name: String,
    pub(super) force: bool,
}

pub(super) struct ResolveConflictDialog {
    pub(super) target: WorktreeTarget,
    pub(super) path: PathBuf,
    pub(super) custom_mode: bool,
    custom_seeded: bool,
    remaining: Option<usize>,
    count_generation: u64,
    count_task: Option<gpui::Task<()>>,
    show_base: bool,
    pub(super) custom_input: Entity<TextField>,
}

pub(super) struct RollbackDialog {
    pub(super) target: WorktreeTarget,
    pub(super) head: ChangesHead,
    pub(super) files: Vec<(DiffSide, FileChange)>,
}

pub(super) struct AmendDialog {
    pub(super) target: WorktreeTarget,
    pub(super) snapshot: Arc<ChangesSnapshot>,
    pub(super) head: ChangesHead,
    pub(super) head_oid: String,
    pub(super) scope: CommitScope,
    pub(super) scope_summary: String,
    pub(super) message: String,
    pub(super) options: CommitOptions,
}

impl DesktopView {
    pub(super) fn dispatch_repo_op(&mut self, action: RepoOpAction, cx: &mut Context<Self>) {
        self.dispatch(Action::RepoOp(Box::new(action)), cx);
    }

    pub(super) fn active_merge(&self) -> Option<&Arc<MergeStatus>> {
        self.workspace
            .repo_ops
            .merge_status
            .as_ref()
            .filter(|status| Some(status.worktree()) == self.active_worktree())
    }

    pub(super) fn active_revert(&self) -> Option<&Arc<RevertStatus>> {
        self.workspace
            .repo_ops
            .revert_status
            .as_ref()
            .filter(|status| Some(status.worktree()) == self.active_worktree())
    }

    pub(super) fn has_ongoing_operation(&self) -> bool {
        self.active_cherry_pick().is_some()
            || self.active_merge().is_some()
            || self.active_revert().is_some()
            || self.active_rebase().is_some()
    }

    pub(super) fn can_start_repo_op(&self) -> bool {
        !self.workspace.cherry_pick.loading
            && !self.workspace.repo_ops.loading
            && !self.workspace.cherry_pick.state_failed
            && !self.workspace.repo_ops.state_failed
            && self.repo_operation_idle()
    }

    pub(super) fn repo_operation_idle(&self) -> bool {
        self.daily_can_write()
            && !self.workspace.cherry_pick.preparing
            && !self.workspace.repo_ops.preparing
            && !self.has_ongoing_operation()
    }

    pub(super) fn open_undo_commit_dialog(
        &mut self,
        oid: String,
        subject: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::UndoCommit(UndoCommitDialog {
                target,
                oid,
                subject,
            }),
            window,
            cx,
        );
    }

    pub(super) fn open_reset_dialog(
        &mut self,
        oid: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::Reset(ResetDialog {
                target: target.clone(),
                oid: oid.clone(),
                mode: ResetMode::Mixed,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::PrepareReset { target, oid }, cx);
    }

    pub(super) fn open_revert_dialog(
        &mut self,
        oid: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::Revert(RevertDialog {
                target: target.clone(),
                oid: oid.clone(),
                mainline: 1,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::PrepareRevert { target, oid }, cx);
    }

    pub(super) fn open_merge_dialog(
        &mut self,
        source_ref: OsString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::Merge(MergeDialog {
                target: target.clone(),
                source_ref: source_ref.clone(),
                mode: MergeMode::Default,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::PrepareMerge { target, source_ref }, cx);
    }

    pub(super) fn open_create_tag_dialog(
        &mut self,
        oid: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let name_input = cx.new(|cx| {
            TextField::new(
                msg::REPOSITORY_TAG_NAME_E_G_V1_0_0,
                String::new(),
                false,
                cx,
            )
        });
        let message_input = cx.new(|cx| {
            TextField::new(
                msg::REPOSITORY_OPTIONAL_TAG_MESSAGE_LEAVE_BLANK_LIGHTWEIGHT_TAG,
                String::new(),
                false,
                cx,
            )
        });
        self.open_confirmation(
            Dialog::CreateTag(TagForm {
                target,
                oid,
                name_input: name_input.clone(),
                message_input,
                error: None,
            }),
            window,
            cx,
        );
        name_input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn open_create_branch_at_dialog(
        &mut self,
        start_oid: String,
        start_subject: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let input =
            cx.new(|cx| TextField::new(msg::COMMON_NEW_BRANCH_NAME, String::new(), false, cx));
        self.open_confirmation(
            Dialog::CreateBranchAt(BranchAtForm {
                target,
                start_oid,
                start_subject,
                input: input.clone(),
                checkout: true,
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn open_rename_branch_dialog(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || self.active_worktree() != Some(snapshot.worktree()) {
            return;
        }
        let input = cx
            .new(|cx| TextField::new(msg::COMMON_NEW_BRANCH_NAME, current_name.clone(), true, cx));
        self.open_confirmation(
            Dialog::RenameBranch(RenameBranchForm {
                snapshot,
                reference,
                current_name,
                input: input.clone(),
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn open_delete_branch_dialog(
        &mut self,
        snapshot: Arc<BranchSnapshot>,
        reference: OsString,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || self.active_worktree() != Some(snapshot.worktree()) {
            return;
        }
        self.open_confirmation(
            Dialog::DeleteBranch(DeleteBranchForm {
                snapshot,
                reference,
                name,
                force: false,
            }),
            window,
            cx,
        );
    }

    pub(super) fn ongoing_operation_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        self.cherry_pick_banner(cx)
            .or_else(|| self.merge_banner(cx))
            .or_else(|| self.revert_banner(cx))
            .or_else(|| self.rebase_banner(cx))
    }

    pub(super) fn commit_panel_ongoing_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        self.commit_panel_cherry_pick_banner(cx)
            .or_else(|| self.commit_panel_merge_banner(cx))
            .or_else(|| self.commit_panel_revert_banner(cx))
            .or_else(|| self.commit_panel_rebase_banner(cx))
    }

    fn merge_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let status = self.active_merge()?.clone();
        let conflicts = status.conflicts();
        let has_conflicts = !conflicts.is_empty();
        let writable = self.daily_can_write() && !self.workspace.repo_ops.loading;

        let (accent, badge_bg, badge_border, badge_fg, badge_label, subtitle) = if has_conflicts {
            (
                theme().error,
                theme().danger_bg,
                theme().danger_border,
                theme().error,
                tr_format!(RepositoryMergeConflicts, count = conflicts.len()),
                tr!(REPOSITORY_RESOLVE_CONFLICTS_THEN_CLICK_MARK_RESOLVED_OR),
            )
        } else {
            (
                theme().success,
                theme().success_bg,
                theme().success_border,
                theme().success,
                tr!(REPOSITORY_MERGE_READY).to_owned(),
                tr!(REPOSITORY_ALL_CONFLICTS_ARE_RESOLVED_STAGED_READY_COMPLETE),
            )
        };
        let target_branch = short_branch_label(status.branch_ref(), status.head_oid());
        let abort_status = status.clone();
        let resolve_status = status.clone();

        Some(
            div()
                .id("merge-banner")
                .flex_shrink_0()
                .mx(px(8.))
                .mt(px(8.))
                .mb(px(4.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(badge_border))
                .bg(rgb(theme().card))
                .overflow_hidden()
                .shadow_sm()
                .flex()
                .child(div().w(px(3.)).flex_shrink_0().bg(rgb(accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .min_w_0()
                                .child(pill(badge_label, badge_bg, badge_border, badge_fg))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            elide(status.merge_message().to_owned())
                                                .font_weight(FontWeight::MEDIUM),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(rgb(theme().subtle))
                                                .child("→"),
                                        )
                                        .child(pill(
                                            target_branch,
                                            theme().accent_bg,
                                            theme().accent_border,
                                            theme().link,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .flex_shrink_0()
                                        .child(
                                            text_button(
                                                "review-merge",
                                                if has_conflicts {
                                                    tr!(COMMON_VIEW_CONFLICTS)
                                                } else {
                                                    tr!(MERGE_REVIEW_ACTION)
                                                },
                                                true,
                                            )
                                            .on_click(
                                                cx.listener(|view, _, _, cx| {
                                                    view.sidebar_visible = true;
                                                    view.dispatch(
                                                        Action::ShowPanel(Panel::Commit),
                                                        cx,
                                                    );
                                                    view.refresh_app_menus(cx);
                                                }),
                                            ),
                                        )
                                        .child(
                                            icon_button(
                                                "reload-merge-state",
                                                Icon::Reload,
                                                tr!(REPOSITORY_REFRESH_MERGE_STATE),
                                            )
                                            .on_click(
                                                cx.listener(|view, _, _, cx| {
                                                    view.dispatch_repo_op(
                                                        RepoOpAction::ReloadStates,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .child(
                                            danger_button(
                                                "abort-merge",
                                                tr!(COMMON_ABORT_ACTION),
                                                writable,
                                            )
                                            .when(
                                                writable,
                                                |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, window, cx| {
                                                            view.open_confirmation(
                                                                Dialog::AbortMerge(
                                                                    abort_status.clone(),
                                                                ),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                },
                                            ),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(subtitle),
                        )
                        .when(has_conflicts, |body| {
                            body.child(self.conflict_file_rows(
                                "merge-conflict",
                                conflicts,
                                writable,
                                move |view, path, cx| {
                                    view.dispatch_repo_op(
                                        RepoOpAction::MarkMergeResolved {
                                            status: resolve_status.clone(),
                                            path,
                                        },
                                        cx,
                                    );
                                },
                                cx,
                            ))
                        }),
                ),
        )
    }

    fn revert_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let status = self.active_revert()?.clone();
        let conflicts = status.conflicts();
        let has_conflicts = !conflicts.is_empty();
        let empty_commit = status.is_empty_commit();
        let writable = self.daily_can_write() && !self.workspace.repo_ops.loading;
        let can_continue = writable && !has_conflicts && !empty_commit;

        let (accent, badge_bg, badge_border, badge_fg, badge_label, subtitle) = if has_conflicts {
            (
                theme().error,
                theme().danger_bg,
                theme().danger_border,
                theme().error,
                tr_format!(RepositoryRevertConflicts, count = conflicts.len()),
                tr!(REPOSITORY_RESOLVE_CONFLICTS_THEN_CLICK_MARK_RESOLVED_OR_REPOSITORY),
            )
        } else if empty_commit {
            (
                theme().warning,
                theme().warn_bg,
                theme().warn_border,
                theme().warning,
                tr!(REPOSITORY_EMPTY_REVERT).to_owned(),
                tr!(REPOSITORY_NO_REMAINING_CHANGES_RELATIVE_HEAD_ABORT_CLEAN_UP),
            )
        } else {
            (
                theme().success,
                theme().success_bg,
                theme().success_border,
                theme().success,
                tr!(REPOSITORY_REVERT_READY).to_owned(),
                tr!(REPOSITORY_ALL_CONFLICTS_ARE_RESOLVED_STAGED_READY_COMPLETE_REPOSITORY),
            )
        };
        let target_branch = short_branch_label(status.branch_ref(), status.head_oid());
        let short_rev = short_oid(status.revert_head()).to_owned();
        let continue_status = status.clone();
        let abort_status = status.clone();
        let resolve_status = status.clone();

        Some(
            div()
                .id("revert-banner")
                .flex_shrink_0()
                .mx(px(8.))
                .mt(px(8.))
                .mb(px(4.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(badge_border))
                .bg(rgb(theme().card))
                .overflow_hidden()
                .shadow_sm()
                .flex()
                .child(div().w(px(3.)).flex_shrink_0().bg(rgb(accent)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .min_w_0()
                                .child(pill(badge_label, badge_bg, badge_border, badge_fg))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(rgb(theme().link))
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(short_rev),
                                        )
                                        .child(
                                            elide(status.commit_subject().to_owned())
                                                .font_weight(FontWeight::MEDIUM),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(rgb(theme().subtle))
                                                .child("→"),
                                        )
                                        .child(pill(
                                            target_branch,
                                            theme().accent_bg,
                                            theme().accent_border,
                                            theme().link,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .flex_shrink_0()
                                        .when(has_conflicts, |row| {
                                            row.child(
                                                command_button(
                                                    "open-revert-conflicts",
                                                    tr!(COMMON_VIEW_CONFLICTS),
                                                    false,
                                                    true,
                                                )
                                                .on_click(cx.listener(|view, _, _, cx| {
                                                    view.sidebar_visible = true;
                                                    view.dispatch(
                                                        Action::ShowPanel(Panel::Commit),
                                                        cx,
                                                    );
                                                    view.refresh_app_menus(cx);
                                                })),
                                            )
                                        })
                                        .child(
                                            icon_button(
                                                "reload-revert-state",
                                                Icon::Reload,
                                                tr!(REPOSITORY_REFRESH_REVERT_STATE),
                                            )
                                            .on_click(
                                                cx.listener(|view, _, _, cx| {
                                                    view.dispatch_repo_op(
                                                        RepoOpAction::ReloadStates,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .when(!empty_commit, |row| {
                                            row.child(
                                                command_button(
                                                    "continue-revert",
                                                    tr!(REPOSITORY_CONTINUE_REVERT),
                                                    !has_conflicts,
                                                    can_continue,
                                                )
                                                .when(can_continue, |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, _, cx| {
                                                            view.dispatch_repo_op(
                                                                RepoOpAction::ContinueRevert {
                                                                    status: continue_status.clone(),
                                                                },
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                }),
                                            )
                                        })
                                        .child(
                                            danger_button(
                                                "abort-revert",
                                                tr!(COMMON_ABORT_ACTION),
                                                writable,
                                            )
                                            .when(
                                                writable,
                                                |btn| {
                                                    btn.on_click(cx.listener(
                                                        move |view, _, window, cx| {
                                                            view.open_confirmation(
                                                                Dialog::AbortRevert(
                                                                    abort_status.clone(),
                                                                ),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                },
                                            ),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(subtitle),
                        )
                        .when(has_conflicts, |body| {
                            body.child(self.conflict_file_rows(
                                "revert-conflict",
                                conflicts,
                                writable,
                                move |view, path, cx| {
                                    view.dispatch_repo_op(
                                        RepoOpAction::MarkRevertResolved {
                                            status: resolve_status.clone(),
                                            path,
                                        },
                                        cx,
                                    );
                                },
                                cx,
                            ))
                        }),
                ),
        )
    }

    pub(super) fn conflict_file_rows(
        &self,
        prefix: &'static str,
        conflicts: &[std::path::PathBuf],
        writable: bool,
        on_resolve: impl Fn(&mut Self, std::path::PathBuf, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let shown = conflicts.iter().take(6);
        let extra = conflicts.len().saturating_sub(6);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .pt(px(2.))
            .children(shown.enumerate().map(|(index, path)| {
                let display = path.display().to_string();
                let resolve_path = path.clone();
                let handler = on_resolve.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .bg(rgb(theme().panel))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .child(icon(Icon::File, theme().error))
                    .child(
                        elide(display)
                            .id((prefix, index))
                            .flex_1()
                            .text_color(rgb(theme().text)),
                    )
                    .child(
                        command_button(
                            (prefix, 2000 + index),
                            tr!(COMMON_RESOLVE_CONFLICT_ACTION),
                            true,
                            writable,
                        )
                        .h(px(23.))
                        .text_size(px(11.5))
                        .when(writable, |btn| {
                            let open_path = path.clone();
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.open_resolve_conflict_dialog(open_path.clone(), window, cx);
                            }))
                        }),
                    )
                    .child(
                        command_button(
                            (prefix, 1000 + index),
                            tr!(COMMON_MARK_RESOLVED),
                            false,
                            writable,
                        )
                        .h(px(23.))
                        .text_size(px(11.5))
                        .when(writable, |btn| {
                            btn.on_click(cx.listener(move |view, _, _, cx| {
                                handler(view, resolve_path.clone(), cx);
                            }))
                        }),
                    )
            }))
            .when(extra > 0, |list| {
                list.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(tr_format!(RepositoryViewMoreConflictedFilesCommit, extra)),
                )
            })
    }

    fn commit_panel_merge_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let status = self.active_merge()?.clone();
        let conflicts = status.conflicts().len();
        let writable = self.daily_can_write() && !self.workspace.repo_ops.loading;
        let t = theme();
        let (color, label) = if conflicts > 0 {
            (
                t.error,
                tr_format!(RepositoryMergeConflictsFilesLeft, conflicts),
            )
        } else if self.workspace.daily.changes_loading || self.workspace.repo_ops.loading {
            (t.muted, tr!(MERGE_REVIEW_LOADING).to_owned())
        } else if self.workspace.daily.changes.is_none() || self.workspace.repo_ops.state_failed {
            (t.error, tr!(MERGE_REVIEW_REFRESH).to_owned())
        } else {
            (t.brand_text, tr!(REPOSITORY_MERGE_READY_COMMIT).to_owned())
        };
        let branch = short_branch_label(status.branch_ref(), status.head_oid());
        let summary = format!("{} → {branch}", status.merge_message());
        Some(
            div()
                .mx(px(7.))
                .mt(px(6.))
                .p(px(8.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(t.border))
                .bg(rgb(t.card))
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(4.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            elide(label)
                                .flex_1()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(color)),
                        )
                        .child(
                            icon_button(
                                "reload-merge-review",
                                Icon::Reload,
                                tr!(REPOSITORY_REFRESH_MERGE_STATE),
                            )
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.dispatch_repo_op(RepoOpAction::ReloadStates, cx);
                                v.dispatch_daily(
                                    githalo::workspace::DailyAction::ReloadChanges,
                                    cx,
                                );
                            })),
                        )
                        .child(
                            danger_button(
                                "sidebar-abort-merge",
                                tr!(COMMON_ABORT_ACTION),
                                writable,
                            )
                            .h(px(24.))
                            .text_size(px(11.5))
                            .when(writable, |b| {
                                b.on_click(cx.listener(move |v, _, w, cx| {
                                    v.open_confirmation(Dialog::AbortMerge(status.clone()), w, cx);
                                }))
                            }),
                        ),
                )
                .child(
                    elide(summary.clone())
                        .id("review-merge-summary")
                        .text_size(px(11.5))
                        .text_color(rgb(t.muted))
                        .tooltip(tooltip(summary)),
                ),
        )
    }

    fn commit_panel_revert_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let status = self.active_revert()?.clone();
        let conflicts = status.conflicts().len();
        let writable = self.daily_can_write() && !self.workspace.repo_ops.loading;
        let can_continue = writable && conflicts == 0 && !status.is_empty_commit();
        let continue_status = status.clone();
        let abort_status = status.clone();
        let (border, fg, summary) = if conflicts > 0 {
            (
                theme().danger_border,
                theme().error,
                tr_format!(RepositoryRevertConflictsFilesRemaining, conflicts),
            )
        } else if status.is_empty_commit() {
            (
                theme().warn_border,
                theme().warning,
                tr!(REPOSITORY_EMPTY_REVERT_ABORT_AVAILABLE).to_owned(),
            )
        } else {
            (
                theme().success_border,
                theme().success,
                tr!(REPOSITORY_REVERT_READY_CONTINUE_COMMIT).to_owned(),
            )
        };
        Some(
            div()
                .mx(px(7.))
                .mt(px(6.))
                .p(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(border))
                .bg(rgb(theme().card))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(fg))
                        .child(summary),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().muted))
                        .child(format!(
                            "{}  {}",
                            short_oid(status.revert_head()),
                            status.commit_subject()
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(!status.is_empty_commit(), |row| {
                            row.child(
                                command_button(
                                    "sidebar-continue-revert",
                                    tr!(COMMON_CONTINUE),
                                    conflicts == 0,
                                    can_continue,
                                )
                                .h(px(24.))
                                .text_size(px(11.5))
                                .when(can_continue, |btn| {
                                    btn.on_click(cx.listener(move |view, _, _, cx| {
                                        view.dispatch_repo_op(
                                            RepoOpAction::ContinueRevert {
                                                status: continue_status.clone(),
                                            },
                                            cx,
                                        );
                                    }))
                                }),
                            )
                        })
                        .child(
                            danger_button(
                                "sidebar-abort-revert",
                                tr!(COMMON_ABORT_ACTION),
                                writable,
                            )
                            .h(px(24.))
                            .text_size(px(11.5))
                            .when(writable, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.open_confirmation(
                                        Dialog::AbortRevert(abort_status.clone()),
                                        window,
                                        cx,
                                    );
                                }))
                            }),
                        ),
                ),
        )
    }

    pub(super) fn undo_commit_dialog(
        &self,
        dialog: &UndoCommitDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.can_start_repo_op() && self.active_worktree() == Some(&dialog.target);
        let target = dialog.target.clone();
        let oid = dialog.oid.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(REPOSITORY_UNDO_LAST_COMMIT)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&dialog.target.root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(
                tr!(REPOSITORY_UNDO_COMMIT),
                format!("{}  {}", short_oid(&dialog.oid), dialog.subject),
            ))
            .child(
                div()
                    .text_color(rgb(theme().muted))
                    .child(tr!(REPOSITORY_SOFT_RESET_MOVES_HEAD_PARENT_COMMIT_ALL)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-undo-commit", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button(
                            "confirm-undo-commit",
                            tr!(REPOSITORY_UNDO_COMMIT),
                            true,
                            enabled,
                        )
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_repo_op(
                                    RepoOpAction::UndoLastCommit {
                                        target: target.clone(),
                                        head_oid: oid.clone(),
                                    },
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
    }

    pub(super) fn reset_dialog(
        &self,
        form: &ResetDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&form.target);
        let preview = match &state.preview {
            Some(RepoOpPreview::Reset(p))
                if current && p.worktree() == &form.target && p.target().oid == form.oid =>
            {
                Some(p)
            }
            _ => None,
        };
        let ready = preview.is_some() && self.daily_can_write();
        let mode = form.mode;
        let preview_id = state.preview_id;

        let body = match preview {
            Some(preview) => {
                let target_branch = branch_label(preview.branch_ref(), preview.head_oid());
                let commit = preview.target();
                let modes = [
                    ResetMode::Soft,
                    ResetMode::Mixed,
                    ResetMode::Hard,
                    ResetMode::Keep,
                ];
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(review_label(tr!(COMMON_CURRENT_BRANCH)))
                            .child(pill(
                                target_branch,
                                theme().accent_bg,
                                theme().accent_border,
                                theme().link,
                            )),
                    )
                    .child(
                        div()
                            .p(px(10.))
                            .rounded(px(6.))
                            .bg(rgb(theme().panel))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_color(rgb(theme().link))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(short_oid(&commit.oid).to_owned()),
                                    )
                                    .child(
                                        elide(commit.subject.clone())
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().subtle))
                                    .child(format!(
                                        "{}  ·  {}",
                                        commit.author,
                                        githalo::history::format_commit_short_datetime(commit)
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().muted))
                                    .child(tr!(REPOSITORY_RESET_MODE)),
                            )
                            .children(modes.into_iter().enumerate().map(|(i, item)| {
                                let selected = mode == item;
                                let is_hard = item == ResetMode::Hard;
                                div()
                                    .id(("reset-mode", i))
                                    .role(Role::Button)
                                    .aria_label(item.label())
                                    .aria_selected(selected)
                                    .tab_index(0)
                                    .px(px(9.))
                                    .py(px(6.))
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(rgb(if selected {
                                        if is_hard {
                                            theme().danger_border
                                        } else {
                                            theme().active_border
                                        }
                                    } else {
                                        theme().border
                                    }))
                                    .bg(rgb(if selected {
                                        if is_hard {
                                            theme().danger_bg
                                        } else {
                                            theme().accent_bg
                                        }
                                    } else {
                                        theme().panel
                                    }))
                                    .map(|b| Control::new(b, true, Tone::choice(selected)))
                                    .text_color(rgb(if is_hard && selected {
                                        theme().error
                                    } else {
                                        theme().text
                                    }))
                                    .child(item.label())
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        if let Some(Overlay::Dialog(Dialog::Reset(form))) =
                                            &mut view.overlay
                                        {
                                            form.mode = item;
                                            cx.notify();
                                        }
                                    }))
                            })),
                    )
                    .when(mode == ResetMode::Hard, |box_div| {
                        let dirty = preview.dirty_files();
                        let warning = if dirty > 0 {
                            tr_format!(
                                RepositoryHardResetPermanentlyDiscardsUncommittedChangesIndex,
                                dirty
                            )
                        } else {
                            tr!(REPOSITORY_HARD_RESET_WILL_OVERWRITE_INDEX_WORKING_TREE).into()
                        };
                        box_div.child(
                            div()
                                .px(px(10.))
                                .py(px(7.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(theme().danger_border))
                                .bg(rgb(theme().danger_bg))
                                .text_size(px(11.5))
                                .text_color(rgb(theme().error))
                                .child(warning),
                        )
                    })
            }
            None => div().text_color(rgb(theme().subtle)).child(
                if state.preparing {
                    tr!(REPOSITORY_LOADING_RESET_PREVIEW_ACTION)
                } else {
                    state
                        .error
                        .as_deref()
                        .unwrap_or(tr!(REPOSITORY_PREVIEW_CHANGED_MAKE_SELECTION_AGAIN))
                }
                .to_owned(),
            ),
        };

        let confirm_btn = if mode == ResetMode::Hard {
            danger_button("confirm-reset", tr!(RESET_CONFIRM_HARD), ready)
        } else {
            command_button("confirm-reset", tr!(RESET_CONFIRM), true, ready)
        }
        .when(ready, |btn| {
            btn.on_click(cx.listener(move |view, _, window, cx| {
                view.dispatch_repo_op(RepoOpAction::ExecuteReset { preview_id, mode }, cx);
                view.dismiss_overlay_after_submit(window, cx);
            }))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(dialog_heading(tr!(RESET_CURRENT_BRANCH)))
            .child(
                div()
                    .id("reset-review-body")
                    .min_h_0()
                    .max_h(viewport_height - px(146.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(review_detail(
                        tr!(COMMON_REPOSITORY),
                        githalo::platform::display_path(&form.target.root)
                            .display()
                            .to_string(),
                    ))
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-reset", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(confirm_btn),
            )
    }

    pub(super) fn revert_dialog(
        &self,
        form: &RevertDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&form.target);
        let preview = match &state.preview {
            Some(RepoOpPreview::Revert(p))
                if current && p.worktree() == &form.target && p.commit().oid == form.oid =>
            {
                Some(p)
            }
            _ => None,
        };
        let ready = preview.is_some() && self.daily_can_write();
        let preview_id = state.preview_id;
        let mainline = form.mainline;
        let is_merge = preview.is_some_and(|p| p.is_merge_commit());

        let body = match preview {
            Some(preview) => {
                let target_branch = branch_label(preview.branch_ref(), preview.head_oid());
                let commit = preview.commit();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(review_label(tr!(COMMON_TARGET_BRANCH)))
                            .child(pill(
                                target_branch,
                                theme().accent_bg,
                                theme().accent_border,
                                theme().link,
                            )),
                    )
                    .child(
                        div()
                            .p(px(10.))
                            .rounded(px(6.))
                            .bg(rgb(theme().panel))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_color(rgb(theme().link))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(short_oid(&commit.oid).to_owned()),
                                    )
                                    .child(
                                        elide(commit.subject.clone())
                                            .flex_1()
                                            .font_weight(FontWeight::SEMIBOLD),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().subtle))
                                    .child(format!(
                                        "{}  ·  {}",
                                        commit.author,
                                        githalo::history::format_commit_short_datetime(commit)
                                    )),
                            ),
                    )
                    .when(preview.is_merge_commit(), |box_div| {
                        let parents = commit.parents.clone();
                        box_div.child(
                            div()
                                .p(px(9.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(theme().border))
                                .bg(rgb(theme().card))
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(theme().muted))
                                        .child(tr!(COMMON_MERGE_COMMIT_SELECT_MAINLINE_PARENT_M)),
                                )
                                .child(div().flex().flex_wrap().gap(px(6.)).children(
                                    parents.into_iter().enumerate().map(|(i, p_oid)| {
                                        let num = i + 1;
                                        command_button(
                                            ("revert-mainline", num),
                                            tr_format!(
                                                CommonParent,
                                                num,
                                                commit = short_oid(&p_oid)
                                            ),
                                            form.mainline == num,
                                            true,
                                        )
                                        .h(px(24.))
                                        .text_size(px(11.5))
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Some(Overlay::Dialog(Dialog::Revert(form))) =
                                                    &mut view.overlay
                                                {
                                                    form.mainline = num;
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                    }),
                                )),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted))
                            .child(tr_format!(
                                RepositoryCreateNewCommitReverseTheseChangesAffectedFiles,
                                count = preview.files().len()
                            )),
                    )
            }
            None => div().text_color(rgb(theme().subtle)).child(
                if state.preparing {
                    tr!(REPOSITORY_LOADING_REVERT_PREVIEW_ACTION)
                } else {
                    state
                        .error
                        .as_deref()
                        .unwrap_or(tr!(REPOSITORY_PREVIEW_CHANGED_MAKE_SELECTION_AGAIN))
                }
                .to_owned(),
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(dialog_heading(tr!(REVERT_HEADING)))
            .child(
                div()
                    .id("revert-review-body")
                    .min_h_0()
                    .max_h(viewport_height - px(146.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(review_detail(
                        tr!(COMMON_REPOSITORY),
                        githalo::platform::display_path(&form.target.root)
                            .display()
                            .to_string(),
                    ))
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-revert", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button("confirm-revert", tr!(REVERT_CONFIRM), true, ready).when(
                            ready,
                            |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.dispatch_repo_op(
                                        RepoOpAction::ExecuteRevert {
                                            preview_id,
                                            options: RevertOptions {
                                                mainline: is_merge.then_some(mainline),
                                            },
                                        },
                                        cx,
                                    );
                                    view.dismiss_overlay_after_submit(window, cx);
                                }))
                            },
                        ),
                    ),
            )
    }

    pub(super) fn merge_dialog(
        &self,
        form: &MergeDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&form.target);
        let preview = match &state.preview {
            Some(RepoOpPreview::Merge(p))
                if current
                    && p.worktree() == &form.target
                    && p.source_ref() == form.source_ref.as_os_str() =>
            {
                Some(p)
            }
            _ => None,
        };
        let preview_id = state.preview_id;
        let mode = form.mode;
        let relation = preview.map(|p| p.relation());
        let ready =
            relation.is_some_and(|r| merge_mode_available(r, mode)) && self.daily_can_write();
        let target = preview
            .map(|p| short_branch_label(p.branch_ref(), p.head_oid()))
            .unwrap_or_default();
        let source = preview
            .map(|p| p.source_display().to_owned())
            .unwrap_or_else(|| form.source_ref.to_string_lossy().into_owned());
        let t = theme();
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(dialog_heading(tr!(REPOSITORY_CONFIRM_BRANCH_MERGE)))
            .child(
                elide(
                    form.target
                        .root
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                )
                .id("merge-worktree-name")
                .text_size(px(12.))
                .text_color(rgb(t.muted))
                .tooltip(tooltip(
                    githalo::platform::display_path(&form.target.root)
                        .display()
                        .to_string(),
                )),
            );
        let body = if let Some(preview) = preview {
            let relation = preview.relation();
            let subject = format!(
                "{}  {}",
                short_oid(preview.source_oid()),
                preview.source_subject()
            );
            let modes = [
                MergeMode::Default,
                MergeMode::FastForwardOnly,
                MergeMode::NoFastForward,
                MergeMode::Squash,
            ];
            let enabled = relation != MergeRelation::AlreadyUpToDate;
            let hint = match (relation, mode) {
                (MergeRelation::AlreadyUpToDate, _) => tr!(MERGE_REVIEW_UP_TO_DATE),
                (_, MergeMode::NoCommit) => tr!(MERGE_REVIEW_HINT),
                (_, MergeMode::NoFastForward) => tr!(MERGE_REVIEW_DIRECT_HINT),
                (_, MergeMode::Squash) => tr!(MERGE_REVIEW_SQUASH_HINT),
                (_, MergeMode::FastForwardOnly) => tr!(MERGE_REVIEW_FF_HINT),
                (MergeRelation::FastForward, _) => tr!(MERGE_REVIEW_STANDARD_FF),
                _ => tr!(MERGE_REVIEW_STANDARD_DIVERGED),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .flex_shrink_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .child(
                            pill(source, t.brand_bg, t.brand_border, t.brand_text)
                                .max_w(px(225.))
                                .truncate(),
                        )
                        .child(div().text_color(rgb(t.muted)).child("→"))
                        .child(
                            pill(target, t.accent_bg, t.accent_border, t.link)
                                .max_w(px(195.))
                                .truncate(),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .min_w_0()
                        .child(
                            elide(subject.clone())
                                .id("merge-source-commit")
                                .flex_1()
                                .text_color(rgb(t.muted))
                                .text_size(px(12.))
                                .tooltip(tooltip(subject)),
                        )
                        .child(
                            elide(relation.label())
                                .text_size(px(11.5))
                                .text_color(rgb(t.muted)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(t.muted))
                        .child(tr!(REPOSITORY_MERGE_STRATEGY)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .border_1()
                        .border_color(rgb(t.border))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .children(modes.into_iter().enumerate().map(|(i, item)| {
                            let selected = mode == item
                                || (item == MergeMode::NoFastForward
                                    && mode == MergeMode::NoCommit);
                            let allowed = merge_mode_available(relation, item);
                            let (label, detail) = match item {
                                MergeMode::Default => {
                                    (tr!(MERGE_REVIEW_STANDARD), Some(tr!(MERGE_REVIEW_DEFAULT)))
                                }
                                MergeMode::FastForwardOnly => {
                                    (tr!(MERGE_REVIEW_FF), Some("--ff-only"))
                                }
                                MergeMode::NoFastForward | MergeMode::NoCommit => {
                                    (tr!(MERGE_REVIEW_PRESERVE), None)
                                }
                                MergeMode::Squash => (tr!(MERGE_REVIEW_SQUASH), Some("--squash")),
                            };
                            let mut row = div()
                                .id(("merge-mode", i))
                                .role(Role::RadioButton)
                                .aria_label(label)
                                .aria_selected(selected)
                                .w_full()
                                .h(px(44.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .px(px(10.))
                                .when(i > 0, |d| d.border_t_1().border_color(rgb(t.border)))
                                .when(selected && allowed, |d| d.bg(rgb(t.brand_bg)))
                                .when(!allowed, |d| d.opacity(0.5))
                                .map(|b| Control::new(b, allowed, Tone::choice(selected)))
                                .when(allowed, |d| {
                                    d.tab_index(0)
                                        .cursor_pointer()
                                        .focus_visible(|s| s.bg(rgb(t.active)))
                                        .on_click(cx.listener(move |v, _, _, cx| {
                                            if !selected {
                                                v.set_merge_mode(item, cx);
                                            }
                                        }))
                                })
                                .child(
                                    div()
                                        .size(px(14.))
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(rgb(t.panel))
                                        .border_color(rgb(if selected {
                                            t.brand
                                        } else {
                                            t.border_strong
                                        }))
                                        .when(selected, |d| d.border_4())
                                        .when(!selected, |d| d.border_1()),
                                )
                                .child(elide(label).flex_1());
                            if let Some(detail) = detail {
                                row = row.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(t.muted))
                                        .child(detail),
                                );
                            } else {
                                row = row.child(
                                    div().flex().items_center().gap(px(3.)).children(
                                        [
                                            (MergeMode::NoFastForward, tr!(MERGE_REVIEW_IMMEDIATE)),
                                            (MergeMode::NoCommit, tr!(MERGE_REVIEW_FIRST)),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(
                                            |(idx, (option, text))| {
                                                command_button(
                                                    ("merge-timing", idx),
                                                    text,
                                                    mode == option,
                                                    enabled,
                                                )
                                                .h(px(26.))
                                                .px(px(9.))
                                                .text_size(px(12.))
                                                .aria_selected(mode == option)
                                                .aria_description(option.label())
                                                .when(enabled, |b| {
                                                    b.on_click(cx.listener(move |v, _, _, cx| {
                                                        cx.stop_propagation();
                                                        v.set_merge_mode(option, cx);
                                                    }))
                                                })
                                            },
                                        ),
                                    ),
                                );
                            }
                            row
                        })),
                )
                .child(
                    div()
                        .p(px(10.))
                        .bg(rgb(t.card))
                        .rounded(px(7.))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(rgb(t.muted))
                        .child(hint),
                )
        } else {
            div().text_color(rgb(t.muted)).child(
                if state.preparing {
                    tr!(REPOSITORY_LOADING_MERGE_PREVIEW_ACTION)
                } else {
                    state
                        .error
                        .as_deref()
                        .unwrap_or(tr!(COMMON_PREVIEW_CHANGED_SELECT_BRANCH_AGAIN))
                }
                .to_owned(),
            )
        };
        let action = match mode {
            MergeMode::NoCommit => tr!(MERGE_REVIEW_BEGIN),
            MergeMode::NoFastForward => tr!(MERGE_REVIEW_COMMIT_NOW),
            MergeMode::Squash => tr!(MERGE_REVIEW_SQUASH),
            MergeMode::FastForwardOnly => tr!(MERGE_REVIEW_FF),
            MergeMode::Default => tr!(REPOSITORY_CONFIRM_MERGE),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_h_0()
            .child(heading)
            .child(
                div()
                    .id("merge-review-body")
                    .min_h_0()
                    .h((viewport_height - px(164.)).clamp(px(112.), px(352.)))
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .pt(px(12.))
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .when(mode == MergeMode::NoCommit, |d| {
                        d.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(rgb(t.muted))
                                .child(tr!(MERGE_REVIEW_FLAGS)),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        text_button("cancel-merge", tr!(COMMON_CANCEL), false)
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .child(command_button("confirm-merge", action, true, ready).when(
                        ready,
                        |btn| {
                            btn.on_click(cx.listener(move |v, _, w, cx| {
                                v.dispatch_repo_op(
                                    RepoOpAction::ExecuteMerge { preview_id, mode },
                                    cx,
                                );
                                v.dismiss_overlay_after_submit(w, cx);
                            }))
                        },
                    )),
            )
    }

    fn set_merge_mode(&mut self, mode: MergeMode, cx: &mut Context<Self>) {
        if let Some(Overlay::Dialog(Dialog::Merge(form))) = &mut self.overlay {
            form.mode = mode;
            cx.notify();
        }
    }

    pub(super) fn abort_merge_dialog(
        &self,
        status: &Arc<MergeStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(status.worktree());
        let status = status.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(COMMON_ABORT_MERGE)))
            .child(review_detail(
                tr!(REPOSITORY_REPO),
                githalo::platform::display_path(&status.worktree().root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(
                tr!(REPOSITORY_MERGE),
                status.merge_message().to_owned(),
            ))
            .child(div().text_color(rgb(theme().muted)).child(tr!(
                REPOSITORY_ABORTING_CLEARS_MERGE_HEAD_ATTEMPTS_RESTORE_INDEX
            )))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-abort-merge", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-abort-merge", tr!(COMMON_ABORT_MERGE), enabled)
                            .when(enabled, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.dispatch_repo_op(
                                        RepoOpAction::AbortMerge {
                                            status: status.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                    ),
            )
    }

    pub(super) fn abort_revert_dialog(
        &self,
        status: &Arc<RevertStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(status.worktree());
        let status = status.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(COMMON_ABORT_REVERT)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&status.worktree().root)
                    .display()
                    .to_string(),
            ))
            .child(review_detail(
                tr!(COMMON_COMMIT_PROGRESS),
                format!(
                    "{}  {}",
                    short_oid(status.revert_head()),
                    status.commit_subject()
                ),
            ))
            .child(div().text_color(rgb(theme().muted)).child(tr!(
                REPOSITORY_ABORTING_CLEARS_REVERT_HEAD_RESTORES_INDEX_WORKING
            )))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-abort-revert", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-abort-revert", tr!(COMMON_ABORT_REVERT), enabled)
                            .when(enabled, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.dispatch_repo_op(
                                        RepoOpAction::AbortRevert {
                                            status: status.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                    ),
            )
    }

    pub(super) fn open_delete_tag_dialog(
        &mut self,
        target: WorktreeTarget,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || self.active_worktree() != Some(&target) {
            return;
        }
        self.open_confirmation(
            Dialog::DeleteTag(DeleteTagDialog { target, name }),
            window,
            cx,
        );
    }

    pub(super) fn delete_tag_dialog(
        &self,
        dialog: &DeleteTagDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(&dialog.target);
        let target = dialog.target.clone();
        let name = dialog.name.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(REPOSITORY_DELETE_LOCAL_TAG)))
            .child(review_detail(tr!(REPOSITORY_TAG), dialog.name.clone()))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme().muted))
                    .child(tr!(REPOSITORY_DELETES_LOCAL_TAG_REF_GIT_TAG_D)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-delete-tag", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-delete-tag", tr!(REPOSITORY_DELETE_TAG), enabled)
                            .when(enabled, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.dispatch_repo_op(
                                        RepoOpAction::DeleteTag {
                                            target: target.clone(),
                                            name: name.clone(),
                                        },
                                        cx,
                                    );
                                }))
                            }),
                    ),
            )
    }

    pub(super) fn create_tag_dialog(&self, form: &TagForm, cx: &mut Context<Self>) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(&form.target);
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| view.submit_create_tag(window, cx)),
            )
            .child(dialog_heading(tr!(COMMON_CREATE_TAG)))
            .child(review_detail(
                tr!(REPOSITORY_TARGET_COMMIT),
                short_oid(&form.oid).to_owned(),
            ))
            .child(form.name_input.clone())
            .child(form.message_input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-create-tag",
                tr!(REPOSITORY_CREATE_TAG),
                enabled,
                Self::submit_create_tag,
                cx,
            ))
    }

    fn submit_create_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::CreateTag(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(&form.target) {
            return;
        }
        let name_field = form.name_input.read(cx);
        if name_field.is_composing() || form.message_input.read(cx).is_composing() {
            return;
        }
        let name = name_field.text().trim().to_owned();
        if name.is_empty() {
            form.error = Some(tr!(REPOSITORY_ENTER_TAG_NAME).into());
            form.name_input.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let msg = form.message_input.read(cx).text().trim().to_owned();
        let action = RepoOpAction::CreateTag {
            target: form.target.clone(),
            oid: form.oid.clone(),
            name,
            message: (!msg.is_empty()).then_some(msg),
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn create_branch_at_dialog(
        &self,
        form: &BranchAtForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled = self.daily_can_write() && self.active_worktree() == Some(&form.target);
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| {
                    view.submit_create_branch_at(window, cx)
                }),
            )
            .child(dialog_heading(tr!(COMMON_CREATE_BRANCH_COMMIT)))
            .child(review_detail(
                tr!(REPOSITORY_START_COMMIT),
                format!("{}  {}", short_oid(&form.start_oid), form.start_subject),
            ))
            .child(form.input.clone())
            .child(
                div()
                    .id("checkout-branch-at")
                    .role(Role::CheckBox)
                    .aria_label(tr!(REPOSITORY_CHECKOUT_AFTER_CREATION))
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
                    .child(check_indicator(form.checkout))
                    .child(tr!(REPOSITORY_CHECKOUT_AFTER_CREATION))
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(Overlay::Dialog(Dialog::CreateBranchAt(form))) =
                            &mut view.overlay
                        {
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
                "confirm-branch-at",
                if form.checkout {
                    tr!(REPOSITORY_CREATE_CHECKOUT)
                } else {
                    tr!(COMMON_CREATE_BRANCH)
                },
                enabled,
                Self::submit_create_branch_at,
                cx,
            ))
    }

    fn submit_create_branch_at(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::CreateBranchAt(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(&form.target) {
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
        let action = RepoOpAction::CreateBranchAt {
            target: form.target.clone(),
            name,
            start_oid: form.start_oid.clone(),
            checkout: form.checkout,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn rename_branch_dialog(
        &self,
        form: &RenameBranchForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled =
            self.daily_can_write() && self.active_worktree() == Some(form.snapshot.worktree());
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(
                cx.listener(|view, _: &Confirm, window, cx| view.submit_rename_branch(window, cx)),
            )
            .child(dialog_heading(tr!(REPOSITORY_RENAME_LOCAL_BRANCH)))
            .child(review_detail(
                tr!(REPOSITORY_CURRENT_NAME),
                form.current_name.clone(),
            ))
            .child(form.input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-rename-branch",
                tr!(REPOSITORY_RENAME_BRANCH),
                enabled,
                Self::submit_rename_branch,
                cx,
            ))
    }

    fn submit_rename_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_target = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::RenameBranch(form))) = &mut self.overlay else {
            return;
        };
        if active_target.as_ref() != Some(form.snapshot.worktree()) {
            return;
        }
        let input = form.input.read(cx);
        if input.is_composing() {
            return;
        }
        let new_name = input.text().trim().to_owned();
        if new_name.is_empty() {
            form.error = Some(tr!(REPOSITORY_ENTER_NEW_BRANCH_NAME).into());
            form.input.focus_handle(cx).focus(window, cx);
            cx.notify();
            return;
        }
        let action = RepoOpAction::RenameBranch {
            snapshot: form.snapshot.clone(),
            reference: form.reference.clone(),
            new_name,
        };
        self.close_overlay(window, cx);
        self.dispatch_repo_op(action, cx);
    }

    pub(super) fn delete_branch_dialog(
        &self,
        form: &DeleteBranchForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let enabled =
            self.daily_can_write() && self.active_worktree() == Some(form.snapshot.worktree());
        let snapshot = form.snapshot.clone();
        let reference = form.reference.clone();
        let force = form.force;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr_format!(
                RepositoryDeleteBranch,
                name = form.name
            )))
            .child(
                div()
                    .text_color(rgb(theme().muted))
                    .child(tr!(REPOSITORY_GIT_USES_SAFE_DELETION_D_DEFAULT_WILL)),
            )
            .child(
                div()
                    .id("force-delete-branch")
                    .role(Role::CheckBox)
                    .aria_label(tr!(REPOSITORY_FORCE_DELETE))
                    .aria_toggled(if force { Toggled::True } else { Toggled::False })
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(4.))
                    .px(px(4.))
                    .py(px(3.))
                    .map(|b| Control::row(b, false, true))
                    .child(check_indicator(force))
                    .child(
                        div()
                            .text_color(rgb(if force { theme().error } else { theme().text }))
                            .child(tr!(REPOSITORY_FORCE_DELETE_D_REMOVE_BRANCH_EVEN_HAS)),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if let Some(Overlay::Dialog(Dialog::DeleteBranch(form))) = &mut view.overlay
                        {
                            form.force = !form.force;
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-delete-branch", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button(
                            "confirm-delete-branch",
                            if force {
                                tr!(REPOSITORY_FORCE_DELETE_BRANCH)
                            } else {
                                tr!(COMMON_DELETE_BRANCH)
                            },
                            enabled,
                        )
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_repo_op(
                                    RepoOpAction::DeleteBranch {
                                        snapshot: snapshot.clone(),
                                        reference: reference.clone(),
                                        force,
                                    },
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
    }

    // Count on edits, never on paint. The dialog owns the debounce task, so
    // closing it drops pending work. The worker still validates the exact
    // content and the index before staging a user-confirmed resolution.
    fn schedule_conflict_count(&mut self, field: Entity<TextField>, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ResolveConflict(d))) = &mut self.overlay else {
            return;
        };
        if d.custom_input != field {
            return;
        }
        d.remaining = None;
        d.count_generation = d.count_generation.wrapping_add(1);
        let generation = d.count_generation;
        d.count_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(45))
                .await;
            let text = field.read_with(cx, |input, _| input.text().to_owned());
            let count = cx
                .background_executor()
                .spawn(async move { githalo::conflict_ops::unresolved_blocks(&text) })
                .await;
            let _ = weak.update(cx, |view, cx| {
                if let Some(Overlay::Dialog(Dialog::ResolveConflict(d))) = &mut view.overlay
                    && d.custom_input == field
                    && d.count_generation == generation
                {
                    d.remaining = Some(count);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn open_resolve_conflict_dialog(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let custom_input =
            cx.new(|cx| TextField::multiline(msg::REPOSITORY_EDIT_MERGE_RESULT_ACTION, cx));
        cx.subscribe(
            &custom_input,
            |view, field, _: &super::text_field::Changed, cx| {
                view.schedule_conflict_count(field, cx)
            },
        )
        .detach();
        self.open_confirmation(
            Dialog::ResolveConflict(ResolveConflictDialog {
                target: target.clone(),
                path: path.clone(),
                custom_mode: false,
                custom_seeded: false,
                remaining: None,
                count_generation: 0,
                count_task: None,
                show_base: false,
                custom_input,
            }),
            window,
            cx,
        );
        self.dispatch_repo_op(RepoOpAction::OpenConflict { target, path }, cx);
    }

    pub(super) fn open_rollback_dialog(
        &mut self,
        head: ChangesHead,
        side: DiffSide,
        file: FileChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_rollback_files_dialog(head, vec![(side, file)], window, cx);
    }

    pub(super) fn open_rollback_files_dialog(
        &mut self,
        head: ChangesHead,
        files: Vec<(DiffSide, FileChange)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || files.is_empty() {
            return;
        }
        if files
            .iter()
            .any(|(_, f)| self.file_viewer_ui.is_dirty(&f.path, cx))
        {
            self.notice = Some(tr!(EDITOR_SAVE_DRAFT_FIRST).into());
            cx.notify();
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::RollbackFile(RollbackDialog {
                target,
                head,
                files,
            }),
            window,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_amend_dialog(
        &mut self,
        snapshot: Arc<ChangesSnapshot>,
        head: ChangesHead,
        head_oid: String,
        scope: CommitScope,
        scope_summary: String,
        message: String,
        options: CommitOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start_repo_op() {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.open_confirmation(
            Dialog::AmendCommit(AmendDialog {
                target,
                snapshot,
                head,
                head_oid,
                scope,
                scope_summary,
                message,
                options,
            }),
            window,
            cx,
        );
    }

    pub(super) fn resolve_conflict_dialog(
        &self,
        dialog: &ResolveConflictDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = &self.workspace.repo_ops;
        let current = self.active_worktree() == Some(&dialog.target);
        let conflict = state
            .conflict
            .as_ref()
            .filter(|c| current && c.worktree() == &dialog.target && c.path == dialog.path)
            .cloned();
        let writable = self.daily_can_write() && conflict.is_some();
        let pane_h = if dialog.custom_mode {
            (viewport_height * 0.25).clamp(px(130.), px(230.))
        } else {
            (viewport_height * 0.44).clamp(px(180.), px(420.))
        };

        let (op_label, content) = match &conflict {
            Some(c) => {
                let both_text = c.yours.as_ref().is_some_and(|s| !s.binary)
                    && c.theirs.as_ref().is_some_and(|s| !s.binary);
                let c_yours = c.clone();
                let c_theirs = c.clone();
                let c_both_y = c.clone();
                let c_both_t = c.clone();
                let c_custom = c.clone();
                let custom_input = dialog.custom_input.clone();
                let can_edit = c.editable_working_copy().is_some();
                let seed_conflict = c.clone();
                let custom_mode = dialog.custom_mode;
                let remaining = dialog.remaining;
                let has_blocks = remaining.is_some_and(|n| n > 0) && writable;
                let can_save = writable
                    && can_edit
                    && remaining == Some(0)
                    && !custom_input.read(cx).is_composing();
                let input_for_save = custom_input.clone();
                let base_label = if dialog.show_base {
                    tr!(REPOSITORY_HIDE_BASE)
                } else {
                    tr!(REPOSITORY_SHOW_BASE)
                };
                let base_controls = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("conflict-base", base_label, false)
                            .aria_expanded(dialog.show_base)
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::ResolveConflict(dialog))) =
                                    &mut view.overlay
                                {
                                    dialog.show_base = !dialog.show_base;
                                    cx.notify();
                                }
                            })),
                    )
                    .when(!can_edit, |row| {
                        row.child(
                            div()
                                .text_color(rgb(theme().warning))
                                .child(tr!(REPOSITORY_PREVIEW_ONLY_ACCEPT_COMPLETE_SIDE_OR_EDIT)),
                        )
                    });
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(base_controls)
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .min_w_0()
                            .when(dialog.show_base, |r|r.child(conflict_pane(
                                "conflict-pane-base",
                                tr!(REPOSITORY_COMMON_ANCESTOR),
                                theme().subtle,
                                theme().border,
                                c.base.as_ref(),
                                pane_h,
                            )))
                            .child(conflict_pane(
                                "conflict-pane-yours",
                                &c.yours_label,
                                theme().success,
                                theme().success_border,
                                c.yours.as_ref(),
                                pane_h,
                            ))
                            .child(conflict_pane(
                                "conflict-pane-theirs",
                                &c.theirs_label,
                                theme().remote_text,
                                theme().remote_border,
                                c.theirs.as_ref(),
                                pane_h,
                            )),
                    )
                    .when(custom_mode && can_edit, |panel| {
                        panel.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(6.))
                                .p(px(8.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(theme().accent_border))
                                .bg(rgb(theme().card))
                                .child(div().flex().flex_wrap().items_center().gap(px(6.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(remaining.map_or_else(||tr!(REPOSITORY_CHECKING_RESULT).to_owned(), |remaining| tr_format!(RepositoryMergeResultUnresolved, remaining))))
                                    .child(div().flex_1())
                                    .children([
                                        ("block-current",tr!(REPOSITORY_USE_CURRENT_BLOCK),githalo::conflict_ops::BlockChoice::Current),
                                        ("block-incoming",tr!(REPOSITORY_USE_INCOMING_BLOCK),githalo::conflict_ops::BlockChoice::Incoming),
                                        ("block-both",tr!(REPOSITORY_KEEP_BOTH_BLOCK),githalo::conflict_ops::BlockChoice::Both),
                                    ].into_iter().map(|(id,label,choice)| {
                                        let input=custom_input.clone();
                                        command_button(id,label,false,has_blocks).when(has_blocks,|btn|btn.on_click(cx.listener(move |_, _, window, cx|{
                                            let next=githalo::conflict_ops::choose_next_block(input.read(cx).text(),choice);
                                            if let Some(next)=next {input.update(cx,|f,cx|f.replace_merge_result(next, window, cx));}
                                        })))
                                    })))
                                .child(custom_input.clone())
                                .child(
                                    div().flex().justify_end().child(
                                        command_button(
                                            "save-custom-conflict",
                                            tr!(REPOSITORY_SAVE_RESULT_MARK_RESOLVED),
                                            true,
                                            can_save,
                                        )
                                        .when(
                                            can_save,
                                            |btn| {
                                                btn.on_click(cx.listener(
                                                    move |view, _, window, cx| {
                                                        if !matches!(&view.overlay,Some(Overlay::Dialog(Dialog::ResolveConflict(d))) if
                                                            d.custom_input==input_for_save && d.remaining==Some(0) && d.custom_mode)
                                                            || input_for_save.read(cx).is_composing() || !view.daily_can_write(){return;}
                                                        let content = input_for_save
                                                            .read(cx)
                                                            .text()
                                                            .to_owned();
                                                        view.dispatch_repo_op(
                                                            RepoOpAction::ResolveConflict {
                                                                conflict: c_custom.clone(),
                                                                strategy:
                                                                    ConflictStrategy::CustomContent(
                                                                        content,
                                                                    ),
                                                            },
                                                            cx,
                                                        );
                                                        view.dismiss_overlay_after_submit(
                                                            window, cx,
                                                        );
                                                    },
                                                ))
                                            },
                                        ),
                                    ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                command_button(
                                    "resolve-accept-yours",
                                    if c.yours.is_some() {
                                        tr!(REPOSITORY_ACCEPT_YOURS)
                                    } else {
                                        tr!(REPOSITORY_DELETE_FILE_YOURS)
                                    },
                                    !custom_mode,
                                    writable,
                                )
                                .when(writable, |btn| {
                                    btn.on_click(cx.listener(move |view, _, window, cx| {
                                        view.dispatch_repo_op(
                                            RepoOpAction::ResolveConflict {
                                                conflict: c_yours.clone(),
                                                strategy: ConflictStrategy::AcceptYours,
                                            },
                                            cx,
                                        );
                                        view.dismiss_overlay_after_submit(window, cx);
                                    }))
                                }),
                            )
                            .child(
                                command_button(
                                    "resolve-accept-theirs",
                                    if c.theirs.is_some() {
                                        tr!(REPOSITORY_ACCEPT_THEIRS)
                                    } else {
                                        tr!(REPOSITORY_DELETE_FILE_THEIRS)
                                    },
                                    false,
                                    writable,
                                )
                                .when(writable, |btn| {
                                    btn.on_click(cx.listener(move |view, _, window, cx| {
                                        view.dispatch_repo_op(
                                            RepoOpAction::ResolveConflict {
                                                conflict: c_theirs.clone(),
                                                strategy: ConflictStrategy::AcceptTheirs,
                                            },
                                            cx,
                                        );
                                        view.dismiss_overlay_after_submit(window, cx);
                                    }))
                                }),
                            )
                            .when(both_text, |row| {
                                row.child(
                                    command_button(
                                        "resolve-both-yours-first",
                                        tr!(REPOSITORY_KEEP_BOTH_CURRENT_FIRST),
                                        false,
                                        writable,
                                    )
                                    .when(writable, |btn| {
                                        btn.on_click(cx.listener(move |view, _, window, cx| {
                                            view.dispatch_repo_op(
                                                RepoOpAction::ResolveConflict {
                                                    conflict: c_both_y.clone(),
                                                    strategy: ConflictStrategy::KeepBothYoursFirst,
                                                },
                                                cx,
                                            );
                                            view.dismiss_overlay_after_submit(window, cx);
                                        }))
                                    }),
                                )
                                .child(
                                    command_button(
                                        "resolve-both-theirs-first",
                                        tr!(REPOSITORY_KEEP_BOTH_INCOMING_FIRST),
                                        false,
                                        writable,
                                    )
                                    .when(writable, |btn| {
                                        btn.on_click(cx.listener(move |view, _, window, cx| {
                                            view.dispatch_repo_op(
                                                RepoOpAction::ResolveConflict {
                                                    conflict: c_both_t.clone(),
                                                    strategy: ConflictStrategy::KeepBothTheirsFirst,
                                                },
                                                cx,
                                            );
                                            view.dismiss_overlay_after_submit(window, cx);
                                        }))
                                    }),
                                )
                            })
                            .when(can_edit, |row| {
                                row.child(
                                    command_button(
                                        "toggle-custom-conflict-editor",
                                        if custom_mode {
                                            tr!(REPOSITORY_HIDE_EDITOR)
                                        } else {
                                            tr!(REPOSITORY_EDIT_MERGE_RESULT_ACTION_REPOSITORY)
                                        },
                                        false,
                                        writable,
                                    )
                                    .when(writable, |btn| {
                                        btn.on_click(cx.listener(move |view, _, window, cx| {
                                            if let Some(Overlay::Dialog(Dialog::ResolveConflict(
                                                d,
                                            ))) = &mut view.overlay
                                            {
                                                d.custom_mode = !d.custom_mode;
                                                if d.custom_mode {
                                                    if !d.custom_seeded {
                                                        d.custom_seeded=true;
                                                        let seed=seed_conflict.editable_working_copy().unwrap_or_default().to_owned();
                                                        d.custom_input.update(cx, |f, cx| {
                                                            f.set_text(seed, cx)
                                                        });
                                                    }
                                                    d.custom_input
                                                        .focus_handle(cx)
                                                        .focus(window, cx);
                                                }
                                                cx.notify();
                                            }
                                        }))
                                    }),
                                )
                            })
                            .child(div().flex_1())
                            .child(
                                text_button("cancel-resolve-conflict", tr!(COMMON_CLOSE), false).on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.close_overlay(window, cx)
                                    }),
                                ),
                            ),
                    );
                (c.operation_label.clone(), body)
            }
            None => (
                tr!(REPOSITORY_THREE_WAY_MERGE).to_owned(),
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div().text_color(rgb(theme().subtle)).child(
                            if state.conflict_loading {
                                tr!(REPOSITORY_LOADING_ALL_THREE_VERSIONS_ACTION)
                            } else {
                                state
                                    .error
                                    .as_deref()
                                    .unwrap_or(tr!(REPOSITORY_FAILED_READ_CONFLICTED_FILE))
                            }
                            .to_owned(),
                        ),
                    )
                    .child(div().flex().justify_end().child(
                        text_button("close-conflict-loading", tr!(COMMON_CLOSE), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )),
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_h_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dialog_heading(tr!(REPOSITORY_RESOLVE_CONFLICT)))
                    .child(pill(
                        op_label,
                        theme().danger_bg,
                        theme().danger_border,
                        theme().error,
                    ))
                    .child(
                        elide(dialog.path.display().to_string())
                            .flex_1()
                            .text_color(rgb(theme().muted)),
                    ),
            )
            .child(content)
    }

    pub(super) fn rollback_dialog(&self, dialog: &RollbackDialog, cx: &mut Context<Self>) -> Div {
        let enabled = self.daily_can_write()
            && self.active_worktree() == Some(&dialog.target)
            && !dialog.files.is_empty();
        let target = dialog.target.clone();
        let head = dialog.head.clone();
        let files = dialog.files.clone();
        let count = files.len();

        let has_staged = files.iter().any(|(side, _)| *side == DiffSide::Staged);
        let has_untracked = files.iter().any(|(side, f)| {
            *side == DiffSide::Unstaged && matches!(f.kind, ChangeKind::Untracked)
        });
        let has_staged_added = files
            .iter()
            .any(|(side, f)| *side == DiffSide::Staged && matches!(f.kind, ChangeKind::Added));

        let desc: String = if count == 1 {
            let (side, file) = &files[0];
            match side {
                DiffSide::Unstaged => {
                    if matches!(file.kind, ChangeKind::Untracked) {
                        tr!(REPOSITORY_UNTRACKED_FILE_WILL_BE_PERMANENTLY_DELETED_DISK).to_owned()
                    } else {
                        tr!(REPOSITORY_UNSTAGED_CHANGES_FILE_WILL_BE_DISCARDED_RESTORED_INDEX)
                            .to_owned()
                    }
                }
                DiffSide::Staged => {
                    tr!(REPOSITORY_BOTH_STAGED_WORKING_TREE_CHANGES_FILE_WILL).to_owned()
                }
            }
        } else if has_staged && (has_staged_added || has_untracked) {
            tr_format!(RepositoryRollbackFilesHeadNewlyStagedOrUntracked, count)
        } else if has_staged {
            tr_format!(RepositoryResetBothStagedWorkingTreeChangesFiles, count)
        } else if has_untracked {
            tr_format!(
                RepositoryRollbackFilesUntrackedFilesWillBePermanently,
                count
            )
        } else {
            tr_format!(
                RepositoryDiscardUnstagedWorkingTreeEditsFilesRestoreIndex,
                count
            )
        };

        let confirm_label = if count <= 1 {
            tr!(REPOSITORY_ROLLBACK).to_owned()
        } else {
            tr_format!(RepositoryRollbackCount, count)
        };

        let target_block: AnyElement = if count == 1 {
            review_detail(
                tr!(REPOSITORY_TARGET_FILE),
                files[0].1.path.display().to_string(),
            )
            .into_any_element()
        } else {
            let preview_cap = 120usize;
            let mut list = div()
                .id("rollback-files-list")
                .max_h(px(196.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(theme().border))
                .bg(rgb(theme().card));
            for (side, file) in files.iter().take(preview_cap) {
                let (badge, badge_color) = match &file.kind {
                    ChangeKind::Added => ("A", theme().success),
                    ChangeKind::Deleted => ("D", theme().error),
                    ChangeKind::Modified => ("M", theme().link),
                    ChangeKind::Renamed => ("R", theme().remote_text),
                    ChangeKind::Copied => ("C", theme().remote_text),
                    ChangeKind::TypeChanged => ("T", theme().warning),
                    ChangeKind::Untracked => ("U", theme().untracked_fg),
                    ChangeKind::Conflicted(_) => ("!", theme().error),
                };
                let side_tag = match side {
                    DiffSide::Staged => tr!(COMMON_STAGED),
                    DiffSide::Unstaged => tr!(COMMON_UNSTAGED),
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .py(px(1.5))
                        .text_size(px(11.5))
                        .child(
                            div()
                                .w(px(14.))
                                .flex_shrink_0()
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(badge_color))
                                .child(badge),
                        )
                        .child(
                            elide(file.path.display().to_string())
                                .flex_1()
                                .text_color(rgb(theme().text)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.5))
                                .text_color(rgb(theme().subtle))
                                .child(side_tag),
                        ),
                );
            }
            if count > preview_cap {
                let rest = count - preview_cap;
                list = list.child(
                    div()
                        .px(px(4.))
                        .py(px(2.))
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle))
                        .child(tr_format!(RepositoryMoreFiles, rest)),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme().muted))
                        .child(tr_format!(RepositoryTargetFiles, count)),
                )
                .child(list)
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(REPOSITORY_ROLLBACK_CHANGES)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&dialog.target.root)
                    .display()
                    .to_string(),
            ))
            .child(target_block)
            .child(
                div()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(theme().danger_border))
                    .bg(rgb(theme().danger_bg))
                    .text_size(px(11.5))
                    .text_color(rgb(theme().error))
                    .child(desc),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-rollback", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-rollback", confirm_label, enabled).when(
                            enabled,
                            |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    if files.len() == 1 {
                                        let (side, file) = files[0].clone();
                                        view.dispatch_repo_op(
                                            RepoOpAction::RollbackFile {
                                                target: target.clone(),
                                                head: head.clone(),
                                                side,
                                                file,
                                            },
                                            cx,
                                        );
                                    } else {
                                        view.dispatch_repo_op(
                                            RepoOpAction::RollbackFiles {
                                                target: target.clone(),
                                                head: head.clone(),
                                                files: files.clone(),
                                            },
                                            cx,
                                        );
                                    }
                                }))
                            },
                        ),
                    ),
            )
    }

    pub(super) fn amend_dialog(&self, dialog: &AmendDialog, cx: &mut Context<Self>) -> Div {
        let enabled = self.can_start_repo_op() && self.active_worktree() == Some(&dialog.target);
        let target = dialog.target.clone();
        let snapshot = dialog.snapshot.clone();
        let head_oid = dialog.head_oid.clone();
        let scope = dialog.scope.clone();
        let message = dialog.message.clone();
        let options = dialog.options;
        let branch = branch_label(
            dialog.head.branch_ref.as_deref(),
            dialog.head.oid.as_deref(),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(REPOSITORY_CONFIRM_AMEND_COMMIT)))
            .child(review_detail(
                tr!(COMMON_REPOSITORY),
                githalo::platform::display_path(&dialog.target.root)
                    .display()
                    .to_string(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(review_label(tr!(REPOSITORY_TARGET_BRANCH)))
                    .child(pill(
                        branch,
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    ))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().subtle))
                            .child(format!(
                                "{} {}",
                                tr!(REPOSITORY_PREVIOUS_HEAD),
                                short_oid(&dialog.head_oid)
                            )),
                    ),
            )
            .child(review_detail(
                tr!(REPOSITORY_INCLUDED_CHANGES),
                dialog.scope_summary.clone(),
            ))
            .child(review_detail(
                tr!(COMMON_COMMIT_MESSAGE),
                dialog.message.clone(),
            ))
            .when(options.no_verify, |pane| {
                pane.child(super::daily::skipped_checks_notice())
            })
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().muted))
                    .child(tr!(
                        REPOSITORY_AMEND_REPLACES_LAST_COMMIT_INCLUDED_CHANGES_MESSAGE
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-amend", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button(
                            "confirm-amend",
                            tr!(REPOSITORY_AMEND_COMMIT),
                            true,
                            enabled,
                        )
                        .when(enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch_repo_op(
                                    RepoOpAction::AmendCommit {
                                        target: target.clone(),
                                        snapshot: snapshot.clone(),
                                        head_oid: head_oid.clone(),
                                        scope: scope.clone(),
                                        message: message.clone(),
                                        options,
                                    },
                                    cx,
                                );
                            }))
                        }),
                    ),
            )
    }
}

fn conflict_pane(
    id: &'static str,
    title: &str,
    title_color: u32,
    border: u32,
    side: Option<&ConflictSide>,
    height: Pixels,
) -> Div {
    let body = match side {
        Some(side) => div()
            .id(id)
            .h(height)
            .overflow_y_scroll()
            .p(px(8.))
            .text_size(px(githalo::code_style::font_size_px()))
            .line_height(px(githalo::code_style::row_height_px()))
            .font_family(crate::ui::history::code_font())
            .text_color(rgb(if side.binary {
                theme().subtle
            } else {
                theme().text
            }))
            .child(side.content.clone())
            .into_any_element(),
        None => div()
            .h(height)
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.))
            .text_size(px(11.5))
            .text_color(rgb(theme().subtle))
            .child(tr!(REPOSITORY_FILE_ABSENT_OR_DELETED_SIDE))
            .into_any_element(),
    };
    div()
        .flex_1()
        .min_w_0()
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(theme().panel))
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(8.))
                .py(px(5.))
                .border_b_1()
                .border_color(rgb(theme().border))
                .bg(rgb(theme().card))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(title_color))
                .child(elide(title.to_owned()).text_ellipsis_middle()),
        )
        .child(body)
}

fn short_branch_label(reference: Option<&std::ffi::OsStr>, oid: Option<&str>) -> String {
    reference
        .map(|reference| {
            let text = reference.to_string_lossy();
            text.strip_prefix("refs/heads/").unwrap_or(&text).to_owned()
        })
        .unwrap_or_else(|| {
            oid.map_or_else(
                || tr!(COMMON_DETACHED_HEAD).into(),
                |oid| tr_format!(CommonDetachedHeadCommit, commit = short_oid(oid)),
            )
        })
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

fn merge_mode_available(relation: MergeRelation, mode: MergeMode) -> bool {
    relation != MergeRelation::AlreadyUpToDate
        && !(relation == MergeRelation::ThreeWay && mode == MergeMode::FastForwardOnly)
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    #[test]
    fn merge_strategy_respects_the_previewed_relationship() {
        use MergeMode::*;
        use MergeRelation::*;
        for mode in [Default, NoFastForward, NoCommit, FastForwardOnly, Squash] {
            assert!(!merge_mode_available(AlreadyUpToDate, mode));
            assert!(merge_mode_available(FastForward, mode));
            assert_eq!(
                merge_mode_available(ThreeWay, mode),
                mode != FastForwardOnly
            );
        }
    }
}
