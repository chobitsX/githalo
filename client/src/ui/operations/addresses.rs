//! Explicit address selection. The bit set belongs to one review ID. A retry
//! only preselects failed rows after the full address plan has been rechecked.
use super::*;
use githalo::{branch_ops::AddressStatus, workspace::AddressReport};
use gpui::UniformListScrollHandle;

#[derive(Default)]
pub(super) struct AddressChecks {
    selected: Option<(u64, u64)>,
    retry: Option<Arc<AddressReport>>,
    scroll: UniformListScrollHandle,
    scrollbar: super::super::scrollbar::ListScrollbar,
}

impl AddressChecks {
    pub(super) fn mask(&self, id: u64, preview: &RemotePreview) -> u64 {
        if let Some((tag, bits)) = self.selected {
            return if tag == id { bits } else { 0 };
        }
        self.retry
            .as_ref()
            .filter(|last| last.matches(preview))
            .map_or(0, |last| {
                last.rows
                    .iter()
                    .filter(|r| r.status.failed() || r.status == AddressStatus::Stopped)
                    .fold(0, |bits, row| bits | (1u64 << row.index))
            })
    }

    pub(super) fn button(mask: u64, total: usize) -> String {
        match mask.count_ones() as usize {
            0 => tr!(PUSH_URL_SELECT).into(),
            1 => tr_format!(PushUrlOne, number = mask.trailing_zeros() + 1),
            count if count == total => tr_format!(PushUrlAll, count),
            count => tr_format!(PushUrlMany, count),
        }
    }
}

impl DesktopView {
    fn toggle_address(&mut self, id: u64, index: Option<usize>, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::GitReview {
            remote: Some(state),
            target,
            kind: ReviewDialog::Push { .. },
            ..
        })) = &mut self.overlay
        else {
            return;
        };
        let Some(DailyReview {
            kind: ReviewKind::Remote(p),
            ..
        }) = self.workspace.daily.review.as_ref().filter(|r| r.id == id)
        else {
            return;
        };
        if self.workspace.active_target() != Some(target)
            || p.worktree() != target
            || state.push.open()
            || p.push_addresses().is_empty()
        {
            return;
        }
        let all = (1u64 << p.push_addresses().len()) - 1;
        let old = state.addresses.mask(id, p);
        let mask = match index {
            Some(i) if i < p.push_addresses().len() => old ^ (1u64 << i),
            Some(_) => return,
            None if old == all => 0,
            None => all,
        };
        state.addresses.selected = Some((id, mask));
        state.addresses.retry = None;
        cx.notify();
    }

    pub(super) fn address_choices(&self, checks: &AddressChecks, cx: &mut Context<Self>) -> Div {
        let Some(DailyReview {
            id,
            kind: ReviewKind::Remote(p),
        }) = self.workspace.daily.review.as_ref()
        else {
            return div();
        };
        let id = *id;
        let preview = p.clone();
        let count = preview.push_addresses().len();
        let mask = checks.mask(id, &preview);
        let selected = mask.count_ones() as usize;
        let t = theme();
        let note = if let Some(last) = &checks.retry {
            if last.matches(&preview) {
                tr!(PUSH_URL_CHECK_RETRY)
            } else {
                tr!(PUSH_URL_CHANGED)
            }
        } else {
            tr!(PUSH_URL_EXPLAIN)
        };
        let list = uniform_list(
            "push-addresses",
            count,
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|i| {
                        let row = preview.push_addresses().get(i)?;
                        let checked = mask & (1u64 << i) != 0;
                        let url = row.display().to_string_lossy().into_owned();
                        let title = tr_format!(PushUrlChoice, number = i + 1, url);
                        Some(
                            div().w_full().h(px(39.)).py(px(2.)).child(
                                div()
                                    .id(("check-push-address", i))
                                    .role(Role::CheckBox)
                                    .aria_label(title.clone())
                                    .aria_toggled(if checked {
                                        Toggled::True
                                    } else {
                                        Toggled::False
                                    })
                                    .tooltip(tooltip(title))
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .size_full()
                                    .px(px(10.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap(px(9.))
                                    .border_1()
                                    .border_color(rgb(if checked {
                                        t.brand_border
                                    } else {
                                        t.border
                                    }))
                                    .bg(rgb(if checked { t.brand_bg } else { t.sidebar_bg }))
                                    .map(|b| Control::row(b, checked, true))
                                    .child(check_indicator(checked))
                                    .child(
                                        div()
                                            .w(px(18.))
                                            .text_color(rgb(t.subtle))
                                            .text_size(px(11.5))
                                            .child((i + 1).to_string()),
                                    )
                                    .child(
                                        elide(url)
                                            .text_ellipsis_middle()
                                            .min_w_0()
                                            .flex_1()
                                            .text_color(rgb(if checked {
                                                t.brand_text
                                            } else {
                                                t.text
                                            })),
                                    )
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        v.toggle_address(id, Some(i), cx)
                                    })),
                            ),
                        )
                    })
                    .collect()
            }),
        )
        .h_full()
        .flex_1()
        .min_w_0()
        .track_scroll(&checks.scroll);
        let list = div()
            .flex()
            .h(px(39. * count.min(3) as f32))
            .flex_shrink_0()
            .child(list)
            .when(count > 3, |b| {
                b.on_scroll_wheel(|_, _, cx| cx.stop_propagation()).child(
                    checks.scrollbar.render(
                        div()
                            .id("push-address-scrollbar")
                            .h_full()
                            .w(px(10.))
                            .flex_shrink_0(),
                        checks.scroll.clone(),
                        |_, _| {},
                        |_| None,
                    ),
                )
            });
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        elide(tr_format!(PushUrlHeading, selected, count))
                            .font_weight(FontWeight::MEDIUM)
                            .flex_1(),
                    )
                    .child(
                        text_button(
                            "toggle-push-addresses",
                            if selected == count {
                                tr!(PUSH_URL_UNCHECK)
                            } else {
                                tr!(COMMON_SELECT_ALL)
                            },
                            false,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| v.toggle_address(id, None, cx))),
                    ),
            )
            .child(list)
            .child(
                div()
                    .text_color(rgb(t.muted))
                    .text_size(px(11.5))
                    .child(note),
            )
    }

    pub(super) fn submit_addresses(
        &mut self,
        id: u64,
        target: WorktreeTarget,
        mask: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mask == 0 {
            return;
        }
        let indices = (0..u64::BITS as usize)
            .filter(|i| mask & (1u64 << i) != 0)
            .collect();
        let old = self.workspace.write_serial(&target);
        self.dispatch_daily(DailyAction::ConfirmAddresses { id, indices }, cx);
        if let Some(serial) = self.workspace.write_serial(&target)
            && Some(serial) != old
            && self.workspace.address_report(&target).is_some()
        {
            self.open_confirmation(Dialog::AddressPush { target, serial }, window, cx);
        }
    }

    fn review_failed_addresses(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::AddressPush { target, serial })) = &self.overlay else {
            return;
        };
        if !self.daily_can_write()
            || self.active_worktree() != Some(target)
            || self.workspace.write_result(target, *serial).is_none()
        {
            return;
        }
        let Some(report) = self.workspace.address_report(target).cloned() else {
            return;
        };
        let branch = (!report.current).then(|| report.branch.clone());
        let mut state = RemoteReviewState::new(cx);
        state.push.selected = Some(report.remote.clone());
        state.addresses.retry = Some(report.clone());
        let action = DailyAction::PreparePush {
            target: target.clone(),
            branch_ref: branch.clone(),
            remote: state.push.selected.clone(),
            up_to_oid: report.limit.clone(),
        };
        let kind = ReviewDialog::Push {
            force_with_lease: false,
            up_to: report.limit.clone().map(|oid| (oid.clone(), oid)),
            branch_ref: branch,
        };
        self.open_confirmation(
            Dialog::GitReview {
                target: target.clone(),
                kind,
                picker: None,
                remote: Some(state),
            },
            w,
            cx,
        );
        self.dispatch_daily(action, cx);
    }

    pub(super) fn previous_push_button(
        &self,
        target: &WorktreeTarget,
        cx: &mut Context<Self>,
    ) -> Option<Control> {
        let serial = self.workspace.write_serial(target)?;
        self.workspace.address_report(target)?;
        let target = target.clone();
        Some(
            text_button("view-address-report", tr!(PUSH_URL_PREVIOUS), false).on_click(
                cx.listener(move |v, _, w, cx| {
                    if v.active_worktree() == Some(&target)
                        && v.workspace.write_serial(&target) == Some(serial)
                    {
                        v.workspace
                            .dispatch(githalo::workspace::Action::Daily(DailyAction::CancelReview));
                        v.open_confirmation(
                            Dialog::AddressPush {
                                target: target.clone(),
                                serial,
                            },
                            w,
                            cx,
                        );
                    }
                }),
            ),
        )
    }

    pub(in crate::ui) fn address_report_dialog(
        &self,
        target: &WorktreeTarget,
        serial: u64,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let done = self.workspace.write_result(target, serial).is_some();
        let close = text_button(
            "close-push-report",
            if done {
                tr!(COMMON_DONE)
            } else {
                tr!(PUSH_URL_BACK)
            },
            false,
        )
        .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx)));
        let Some(report) = self
            .workspace
            .address_report(target)
            .filter(|_| self.workspace.write_serial(target) == Some(serial))
            .cloned()
        else {
            return div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(tr!(PUSH_URL_CHANGED))
                .child(close);
        };
        let count = report.rows.len();
        let stopped = report
            .rows
            .iter()
            .any(|row| row.status == AddressStatus::Stopped);
        let failed = report.rows.iter().any(|row| row.status.failed());
        let retry = done
            && (stopped || failed)
            && self.daily_can_write()
            && self.active_worktree() == Some(target);
        let source = report.branch.to_string_lossy();
        let route = format!(
            "{}  →  {}/{}  ·  {}",
            source.trim_start_matches("refs/heads/"),
            report.remote,
            report.destination,
            report
                .limit
                .as_ref()
                .unwrap_or(&report.head)
                .chars()
                .take(8)
                .collect::<String>()
        );
        let summary = if done {
            report.summary()
        } else {
            self.workspace
                .active_write(target.id)
                .map_or_else(|| tr!(PUSH_URL_SENDING).into(), |w| w.label.clone())
        };
        let rows = uniform_list(
            "push-address-outcomes",
            count,
            cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
                range
                    .filter_map(|index| {
                        let row = report.rows.get(index)?;
                        let (status, fg) = match row.status {
                            AddressStatus::Checking => (tr!(PUSH_URL_CHECKING).into(), t.link),
                            AddressStatus::Rejected => (tr!(PUSH_URL_REJECTED).into(), t.error),
                            AddressStatus::Pending => (tr!(PUSH_URL_READY).to_owned(), t.subtle),
                            AddressStatus::Sending(Some(percent)) => {
                                (tr_format!(CommonPushP, p = percent), t.link)
                            }
                            AddressStatus::Sending(None) => (tr!(PUSH_URL_SENDING).into(), t.link),
                            AddressStatus::Pushed => (tr!(PUSH_URL_SUCCESS).into(), t.success),
                            AddressStatus::Failed => (tr!(PUSH_URL_FAILURE).into(), t.error),
                            AddressStatus::Stopped => (tr!(PUSH_URL_SKIPPED).into(), t.warning),
                        };
                        Some(
                            div()
                                .id(("address-result", index))
                                .w_full()
                                .h(px(40.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(9.))
                                .border_b_1()
                                .border_color(rgb(t.border))
                                .tooltip(tooltip(row.label.to_string()))
                                .child(
                                    div()
                                        .w(px(18.))
                                        .text_color(rgb(t.subtle))
                                        .child((row.index + 1).to_string()),
                                )
                                .child(
                                    elide(row.label.to_string())
                                        .flex_1()
                                        .text_ellipsis_middle()
                                        .min_w_0(),
                                )
                                .child(div().flex_shrink_0().text_color(rgb(fg)).child(status)),
                        )
                    })
                    .collect()
            }),
        )
        .h((height - px(270.))
            .max(px(80.))
            .min(px(40. * count.min(6) as f32)))
        .w_full();
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .min_h_0()
            .child(dialog_heading(if done {
                tr!(PUSH_URL_REPORT)
            } else {
                tr!(PUSH_URL_PROGRESS)
            }))
            .child(
                elide(route.clone())
                    .text_ellipsis_middle()
                    .id("address-route")
                    .tooltip(tooltip(route))
                    .text_color(rgb(t.muted)),
            )
            .child(div().font_weight(FontWeight::MEDIUM).child(summary))
            .child(rows)
            .when(done && (stopped || failed), |b| {
                b.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(t.warning))
                        .child(if stopped {
                            tr!(PUSH_URL_STALE)
                        } else {
                            tr!(PUSH_URL_PARTIAL)
                        }),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(close)
                    .when(retry, |b| {
                        b.child(
                            text_button(
                                "review-failed-addresses",
                                tr!(PUSH_URL_REVIEW_FAILED),
                                true,
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.review_failed_addresses(w, cx))),
                        )
                    }),
            )
    }
}
