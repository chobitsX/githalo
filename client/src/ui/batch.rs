//! A selection may span filters and groups. Only the review's frozen rows
//! can be confirmed, and selection never changes the active worktree.
use super::components::*;
use super::daily::check_indicator;
use super::overlay::{Dialog, Overlay};
use super::{Confirm, DesktopView, TextField, text_field};
use githalo::i18n::msg;
use githalo::workspace::{BatchOperation, BatchPhase, BatchStatus, RepoBatch};
use githalo::worktree::{WorktreeId, WorktreeTarget};
use githalo::{tr, tr_format};
use gpui::{
    AnyElement, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, Toggled,
    UniformListScrollHandle, Window, div, prelude::*, px, rgb, uniform_list,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct BatchUi {
    pub(super) selecting: bool,
    pub(super) picks: BTreeMap<WorktreeId, WorktreeTarget>,
    pub(super) anchor: Option<(usize, WorktreeId)>,
    scroll: UniformListScrollHandle,
    draft: String,
}

impl DesktopView {
    fn batch_unsaved(&self, cx: &Context<Self>) -> Option<WorktreeId> {
        self.workspace
            .selected
            .filter(|_| self.file_viewer_ui.has_dirty_editors(cx))
    }

    pub(super) fn open_batch_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.batch_ui.picks.is_empty() {
            return;
        }
        let input = cx.new(|cx| {
            TextField::new(
                msg::BATCH_PLACEHOLDER,
                self.batch_ui.draft.clone(),
                false,
                cx,
            )
            .with_char_limit(255)
        });
        cx.subscribe(&input, |_, _, _: &text_field::Changed, cx| cx.notify())
            .detach();
        self.open_confirmation(Dialog::BatchBranch(input.clone()), window, cx);
        input.focus_handle(cx).focus(window, cx);
    }

    fn check_batch_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::BatchBranch(input))) = &self.overlay else {
            return;
        };
        if input.read(cx).is_composing() {
            return;
        }
        let name = input.read(cx).text().to_owned();
        if !valid_name(&name) {
            return;
        }
        self.batch_ui.draft = name.clone();
        self.start_batch_check(BatchOperation::CreateBranch(name), window, cx);
    }

    pub(super) fn begin_batch_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_batch_check(BatchOperation::Pull, window, cx);
    }

    fn start_batch_check(
        &mut self,
        op: BatchOperation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.batch_ui.picks.is_empty() {
            return;
        }
        let targets = self.batch_ui.picks.values().cloned().collect();
        self.workspace
            .prepare_repo_batch(targets, op, self.batch_unsaved(cx));
        self.batch_ui.scroll = UniformListScrollHandle::new();
        self.show_batch_review(window, cx);
    }

    pub(super) fn show_batch_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.repo_batch().is_some() {
            self.open_confirmation(Dialog::BatchReview, window, cx);
        }
    }

    pub(super) fn leave_batch_dialog(&mut self) {
        if let Some(batch) = self.workspace.repo_batch()
            && matches!(batch.phase, BatchPhase::Checking | BatchPhase::Review)
        {
            self.workspace.dismiss_repo_batch(batch.id);
        }
    }

    fn retry_batch_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(batch) = self.workspace.repo_batch().filter(|b| b.can_retry()) else {
            return;
        };
        let op = batch.operation.clone();
        self.batch_ui.picks = batch
            .rows
            .iter()
            .filter(|r| {
                matches!(
                    r.status,
                    BatchStatus::Failed | BatchStatus::Blocked | BatchStatus::Cancelled
                )
            })
            .map(|r| (r.target.id, r.target.clone()))
            .collect();
        self.workspace.dismiss_repo_batch(batch.id);
        self.enter_batch_selection(cx);
        self.start_batch_check(op, window, cx);
    }

    pub(super) fn batch_branch_form(
        &self,
        input: &Entity<TextField>,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = input.read(cx).text();
        let valid = valid_name(name);
        let count = self.batch_ui.picks.len();
        let t = theme();
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(14.))
            .on_action(cx.listener(|v, _: &Confirm, w, cx| v.check_batch_branch(w, cx)))
            .child(batch_heading(
                Icon::Branch,
                tr!(BATCH_CREATE),
                tr_format!(BatchSelected, count),
            ))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(t.muted))
                    .child(tr!(BATCH_CREATE_HINT)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr!(COMMON_BRANCH_NAME)),
                    )
                    .child(input.clone())
                    .when(!name.is_empty() && !valid, |b| {
                        b.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(t.error))
                                .child(tr!(COMMON_INVALID_BRANCH_NAME)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("batch-name-cancel", tr!(COMMON_CANCEL), false)
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    )
                    .child(
                        command_button("batch-check", tr!(BATCH_CHECK), true, valid)
                            .when(valid, |b| {
                                b.on_click(cx.listener(|v, _, w, cx| v.check_batch_branch(w, cx)))
                            }),
                    ),
            )
    }

    pub(super) fn batch_dialog(&self, height: Pixels, cx: &mut Context<Self>) -> Div {
        let Some(batch) = self.workspace.repo_batch() else {
            return div();
        };
        let phase = batch.phase;
        let id = batch.id;
        let n = batch.rows.len();
        let t = theme();
        let creating = matches!(batch.operation, BatchOperation::CreateBranch(_));
        let (glyph, title, badge, caption) = match &batch.operation {
            BatchOperation::Pull => (
                Icon::Download,
                tr!(BATCH_PULL),
                tr!(BATCH_FF_ONLY).to_owned(),
                tr!(BATCH_PULL_HINT),
            ),
            BatchOperation::CreateBranch(name) => (
                Icon::Branch,
                tr!(BATCH_CREATE),
                name.clone(),
                tr!(BATCH_CREATE_HINT),
            ),
        };
        let summary = match phase {
            BatchPhase::Checking => tr_format!(BatchChecking, count = batch.checked, total = n),
            BatchPhase::Review => tr_format!(
                BatchReadySummary,
                count = batch.included,
                skipped = n - batch.included
            ),
            BatchPhase::Running => tr_format!(
                BatchProgress,
                done = batch.completed(),
                total = batch.included
            ),
            BatchPhase::Finished => tr_format!(
                BatchResult,
                ok = batch.succeeded,
                failed = batch.failed,
                skipped = n - batch.succeeded - batch.failed
            ),
        };
        let portion = match phase {
            BatchPhase::Checking => Some(batch.checked as f32 / n.max(1) as f32),
            BatchPhase::Running => Some(batch.completed() as f32 / batch.included.max(1) as f32),
            _ => None,
        };
        let owner = cx.weak_entity();
        let list = uniform_list(
            ("batch-review-rows", id as usize),
            n,
            move |range, window, cx| {
                let Some(owner) = owner.upgrade() else {
                    return Vec::new();
                };
                let view = owner.read(cx);
                let Some(current) = view.workspace.repo_batch().filter(|b| b.id == id) else {
                    return Vec::new();
                };
                range
                    .map(|i| view.render_batch_row(current, i, &owner, window))
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&self.batch_ui.scroll)
        .w_full()
        .h((height - px(276.))
            .clamp(px(118.), px(370.))
            .min(px(59. * n as f32)));
        let can_run = batch.included > 0;
        let mut footer = div().flex().items_center().gap(px(8.)).flex_shrink_0();
        match phase {
            BatchPhase::Checking | BatchPhase::Review => {
                footer = footer
                    .child(text_button("batch-back", tr!(WINDOW_BACK), false).on_click(
                        cx.listener(move |v, _, w, cx| {
                            v.close_overlay(w, cx);
                            if creating {
                                v.open_batch_branch(w, cx);
                            }
                        }),
                    ))
                    .child(div().flex_1());
                if phase == BatchPhase::Review {
                    let label = if creating {
                        tr_format!(BatchSwitchCount, count = batch.included)
                    } else {
                        tr_format!(BatchPullCount, count = batch.included)
                    };
                    footer = footer.child(
                        command_button("batch-confirm", label, true, can_run).when(can_run, |b| {
                            b.on_click(cx.listener(move |v, _, _, cx| {
                                let unsaved = v.batch_unsaved(cx);
                                v.workspace.confirm_repo_batch(id, unsaved);
                                v.batch_ui.selecting = false;
                                v.batch_ui.picks.clear();
                                v.batch_ui.anchor = None;
                                v.sidebar_list_state.remeasure();
                                cx.notify();
                            }))
                        }),
                    );
                } else {
                    footer = footer.child(command_button(
                        "batch-checking",
                        tr!(BATCH_SCANNING),
                        true,
                        false,
                    ));
                }
            }
            BatchPhase::Running => {
                footer = footer
                    .when(batch.can_stop(), |f| {
                        f.child(
                            text_button("batch-stop", tr!(BATCH_STOP), false)
                                .tooltip(tooltip(tr!(BATCH_STOP_HINT).into()))
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    v.workspace.stop_repo_batch(id);
                                    cx.notify();
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        text_button("batch-hide", tr!(BATCH_BACKGROUND), false)
                            .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
                    );
            }
            BatchPhase::Finished => {
                footer = footer
                    .when(batch.can_retry(), |f| {
                        f.child(
                            text_button("batch-recheck", tr!(BATCH_RETRY), false)
                                .on_click(cx.listener(|v, _, w, cx| v.retry_batch_rows(w, cx))),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        text_button("batch-finish", tr!(COMMON_DONE), true).on_click(cx.listener(
                            move |v, _, w, cx| {
                                v.workspace.dismiss_repo_batch(id);
                                v.exit_batch_selection(cx);
                                v.close_overlay(w, cx);
                            },
                        )),
                    );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(batch_heading(glyph, title, badge))
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(rgb(t.muted))
                    .child(if phase == BatchPhase::Running && batch.cancelled > 0 {
                        tr!(BATCH_STOP_HINT)
                    } else {
                        caption
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(t.border))
                    .overflow_hidden()
                    .bg(rgb(t.panel))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .bg(rgb(t.card))
                            .h(px(34.))
                            .px(px(12.))
                            .child(
                                elide(summary)
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .flex_1(),
                            )
                            .when(batch.blocked > 0 && phase == BatchPhase::Review, |r| {
                                r.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(rgb(t.warning))
                                        .child(tr_format!(BatchBlocked, count = batch.blocked)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .h(px(2.))
                            .bg(rgb(t.border))
                            .when_some(portion, |b, p| {
                                b.child(div().h_full().w(gpui::relative(p)).bg(rgb(t.brand)))
                            }),
                    )
                    .child(list),
            )
            .child(footer)
    }

    fn render_batch_row(
        &self,
        batch: &RepoBatch,
        index: usize,
        entity: &Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let t = theme();
        let row = &batch.rows[index];
        let id = batch.id;
        let editable = batch.phase == BatchPhase::Review && row.status == BatchStatus::Ready;
        let (status, color) = match row.status {
            BatchStatus::Checking => (tr!(BATCH_SCANNING), t.subtle),
            BatchStatus::Ready if !row.included && batch.phase == BatchPhase::Review => {
                (tr!(BATCH_SKIP), t.subtle)
            }
            BatchStatus::Ready => (tr!(BATCH_READY), t.brand_text),
            BatchStatus::Blocked => (tr!(BATCH_BLOCKED_ROW), t.warning),
            BatchStatus::Queued => (tr!(BATCH_QUEUED), t.muted),
            BatchStatus::Running => (tr!(BATCH_RUNNING), t.link),
            BatchStatus::Succeeded => (tr!(BATCH_SUCCESS), t.success),
            BatchStatus::Failed => (tr!(BATCH_FAILED), t.error),
            BatchStatus::Cancelled => (tr!(BATCH_CANCELLED), t.subtle),
            BatchStatus::Excluded => (tr!(BATCH_SKIP), t.subtle),
        };
        let path = crate::ui::abbreviate_home_path(&row.target.root.display().to_string());
        let parent = row
            .target
            .root
            .parent()
            .map(|p| crate::ui::abbreviate_home_path(&p.display().to_string()))
            .unwrap_or_default();
        let progress = (row.status == BatchStatus::Running)
            .then(|| self.workspace.active_write(row.target.id))
            .flatten();
        let info = if let Some(detail) = &row.detail {
            detail.clone()
        } else if let Some(progress) = progress.and_then(|a| a.progress.as_deref()) {
            progress.to_owned()
        } else if row.destination.is_empty() {
            row.branch.clone()
        } else {
            let head = row.head.get(..8).unwrap_or(&row.head);
            if matches!(batch.operation, BatchOperation::Pull) {
                format!("{}  ←  {}  ·  {}", row.branch, row.destination, head)
            } else {
                format!("{}  ·  {}  →  {}", row.branch, head, row.destination)
            }
        };
        let text_color = if matches!(row.status, BatchStatus::Blocked | BatchStatus::Failed) {
            color
        } else {
            t.muted
        };
        let indicator = if editable {
            check_indicator(row.included).into_any_element()
        } else {
            icon_sized(
                match row.status {
                    BatchStatus::Succeeded => Icon::Check,
                    BatchStatus::Failed | BatchStatus::Blocked => Icon::Minus,
                    BatchStatus::Running => Icon::Refresh,
                    _ => Icon::RepoBook,
                },
                color,
                15.,
            )
            .into_any_element()
        };
        div()
            .id(("batch-row", index))
            .h(px(59.))
            .w_full()
            .px(px(12.))
            .border_b_1()
            .border_color(rgb(t.border))
            .flex()
            .items_center()
            .gap(px(10.))
            .aria_label(row.name.clone())
            .aria_description(info.clone())
            .tooltip(tooltip(format!("{path}\n{info}")))
            .when(editable, |r| {
                r.role(Role::CheckBox)
                    .aria_toggled(if row.included {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .cursor_pointer()
                    .tab_index(0)
                    .hover(|s| s.bg(rgb(t.hover)))
                    .focus_visible(|s| s.bg(rgb(t.active)))
                    .on_click(
                        window.listener_for(entity, move |v, e: &gpui::ClickEvent, _, cx| {
                            if e.click_count() <= 1 {
                                v.workspace.toggle_batch_row(id, index);
                                cx.notify();
                            }
                        }),
                    )
            })
            .child(indicator)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .gap(px(9.))
                            .items_center()
                            .child(
                                elide(row.name.clone())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_size(px(13.))
                                    .max_w(px(260.)),
                            )
                            .child(
                                elide(parent)
                                    .text_ellipsis_middle()
                                    .flex_1()
                                    .text_size(px(11.))
                                    .text_color(rgb(t.subtle)),
                            ),
                    )
                    .child(
                        elide(info)
                            .text_ellipsis_middle()
                            .text_size(px(11.5))
                            .text_color(rgb(text_color)),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(color))
                    .child(status),
            )
            .into_any_element()
    }
}

fn batch_heading(glyph: Icon, title: &'static str, badge: String) -> Div {
    let t = theme();
    div()
        .flex()
        .items_center()
        .gap(px(9.))
        .child(
            div()
                .size(px(30.))
                .rounded(px(8.))
                .bg(rgb(t.brand_bg))
                .flex()
                .items_center()
                .justify_center()
                .child(icon_sized(glyph, t.brand_text, 17.)),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(16.))
                .child(title),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                elide(badge.clone())
                    .id("batch-heading-badge")
                    .tooltip(tooltip(badge))
                    .text_ellipsis_middle()
                    .rounded(px(5.))
                    .bg(rgb(t.card))
                    .text_color(rgb(t.muted))
                    .px(px(8.))
                    .py(px(3.))
                    .text_size(px(12.)),
            ),
        )
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !matches!(name, "@" | "HEAD")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.contains(['~', '^', ':', '?', '*', '[', '\\'])
        && !name.chars().any(|c| c.is_control() || c == ' ')
        && name
            .split('/')
            .all(|s| !s.is_empty() && !s.starts_with('.') && !s.ends_with(".lock"))
}

#[cfg(test)]
mod tests {
    use super::valid_name;

    #[test]
    fn branch_input_disallows_checkout_shorthand_and_malformed_components() {
        for bad in [
            "",
            "HEAD",
            "@",
            "@{-1}",
            "-b",
            "a/.b",
            "/a",
            "a/",
            "a..b",
            "a//b",
            "a.lock/b",
            "a b",
            "a~b",
            "a:b",
            "feature/test.",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        for good in ["feature/订单", "v2.0", "a-b/c_d"] {
            assert!(valid_name(good), "{good}");
        }
    }
}
