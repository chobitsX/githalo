//! Selection is independent of the active tab. Resolve ranges against the
//! actual filtered, expanded row order; repeated registrations share one ID.
use super::*;
use crate::ui::daily::check_indicator;
use githalo::workspace::BatchPhase;
use gpui::Toggled;

impl SidebarRow {
    fn batch_id(&self) -> Option<WorktreeId> {
        match self {
            Self::Repo {
                id,
                matched_self: true,
                ..
            } => Some(*id),
            _ => None,
        }
    }
}

// Search hits exist only while typing a query. The displayed rows also
// capture collapse state, paging, and the current sort and filter order.
pub(super) fn batch_members(rows: &[SidebarRow]) -> impl Iterator<Item = WorktreeId> + '_ {
    rows.iter().filter_map(SidebarRow::batch_id)
}

impl DesktopView {
    pub(in crate::ui) fn enter_batch_selection(&mut self, cx: &mut Context<Self>) {
        if self.workspace.repo_batch().is_some() {
            return;
        }
        self.batch_ui.selecting = true;
        self.sidebar_list_state.remeasure();
        cx.notify();
    }

    pub(in crate::ui) fn exit_batch_selection(&mut self, cx: &mut Context<Self>) {
        self.batch_ui = Default::default();
        self.sidebar_list_state.remeasure();
        cx.notify();
    }

    fn add_batch_member(&mut self, id: WorktreeId) {
        if let Some(row) = self.workspace.repo(id) {
            self.batch_ui
                .picks
                .entry(id)
                .or_insert_with(|| row.target.clone());
        }
    }

    pub(in crate::ui) fn pick_group_repos(
        &mut self,
        group: Option<GroupId>,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.repo_batch().is_some() {
            return;
        }
        let Some(group) = self.workspace.groups.iter().find(|g| g.id == group) else {
            return;
        };
        let ids = group.members.clone();
        for id in ids {
            self.add_batch_member(id);
            if let Some(nested) = self.workspace.nested.get(&id) {
                for child in nested.children.clone() {
                    self.add_batch_member(child);
                }
            }
        }
        self.enter_batch_selection(cx);
    }

    pub(in crate::ui) fn pick_child_repos(&mut self, id: WorktreeId, cx: &mut Context<Self>) {
        if self.workspace.repo_batch().is_some() {
            return;
        }
        let Some(nested) = self.workspace.nested.get(&id).cloned() else {
            return;
        };
        for child in nested.children {
            self.add_batch_member(child);
        }
        if !nested.expanded {
            self.dispatch(Action::ToggleNested(id), cx);
        }
        self.enter_batch_selection(cx);
    }

    pub(super) fn pick_repo(
        &mut self,
        id: WorktreeId,
        ix: usize,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let rows = &self.sidebar_board_cache.rows;
        if rows.get(ix).and_then(SidebarRow::batch_id) != Some(id) {
            return;
        }
        let entering = !self.batch_ui.selecting;
        let position = |key| rows.iter().position(|r| r.batch_id() == Some(key));
        let anchor = self.batch_ui.anchor.or_else(|| {
            self.workspace
                .selected
                .filter(|_| shift || entering)
                .and_then(|selected| position(selected).map(|i| (i, selected)))
        });
        let from = anchor.filter(|_| shift).and_then(|(i, key)| {
            if rows.get(i).and_then(SidebarRow::batch_id) == Some(key) {
                Some(i)
            } else {
                position(key)
            }
        });
        if let Some(from) = from {
            self.set_batch_members(from.min(ix)..from.max(ix) + 1, true);
            self.batch_ui.anchor = anchor;
        } else {
            if entering
                && let Some((_, active)) = anchor
                && active != id
            {
                self.add_batch_member(active);
            }
            if self.batch_ui.picks.remove(&id).is_none() {
                self.add_batch_member(id);
            }
            self.batch_ui.anchor = Some((ix, id));
        }
        if entering {
            self.enter_batch_selection(cx);
        }
        cx.notify();
    }

    fn set_batch_members(&mut self, range: std::ops::Range<usize>, select: bool) {
        for id in batch_members(&self.sidebar_board_cache.rows[range]) {
            if !select {
                self.batch_ui.picks.remove(&id);
            } else if let Some(row) = self.workspace.repo(id) {
                self.batch_ui
                    .picks
                    .entry(id)
                    .or_insert_with(|| row.target.clone());
            }
        }
    }

    fn toggle_batch_list(&mut self, cx: &mut Context<Self>) {
        let rows = &self.sidebar_board_cache.rows;
        let remove = batch_members(rows).all(|id| self.batch_ui.picks.contains_key(&id));
        self.set_batch_members(0..rows.len(), !remove);
        self.batch_ui.anchor = None;
        cx.notify();
    }

    pub(super) fn batch_toolbar(&self, width: Pixels, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let bar = div()
            .flex()
            .items_center()
            .h(rems(2.44))
            .flex_shrink_0()
            .gap(px(5.))
            .px(px(7.))
            .border_b_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.brand_bg));
        if let Some(batch) = self.workspace.repo_batch() {
            let label = match batch.phase {
                BatchPhase::Running => tr_format!(
                    BatchProgress,
                    done = batch.completed(),
                    total = batch.included
                ),
                BatchPhase::Finished => tr_format!(
                    BatchFinished,
                    count = batch.succeeded,
                    total = batch.rows.len()
                ),
                BatchPhase::Checking => tr_format!(
                    BatchChecking,
                    count = batch.checked,
                    total = batch.rows.len()
                ),
                BatchPhase::Review => tr_format!(BatchSelected, count = batch.included),
            };
            return bar.child(
                div()
                    .id("batch-show-results")
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .tab_index(0)
                    .cursor_pointer()
                    .w_full()
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(5.))
                    .px(px(6.))
                    .py(px(4.))
                    .map(Control::tool)
                    .child(icon(Icon::MultiSelect, t.brand_text))
                    .child(
                        elide(label)
                            .flex_1()
                            .text_size(rems(0.76))
                            .text_color(rgb(t.brand_text)),
                    )
                    .child(icon(Icon::ChevronRight, t.muted))
                    .on_click(cx.listener(|v, _, w, cx| v.show_batch_review(w, cx))),
            );
        }
        let n = self.batch_ui.picks.len();
        let compact = width < px(303. * self.ui_scale as f32 / 100.);
        let action = |kind, label, pull: bool| {
            let key = if pull { "batch-pull" } else { "batch-create" };
            let button = if compact {
                command_button(key, "", false, n > 0)
                    .px(px(5.))
                    .child(icon(kind, t.brand_text))
                    .aria_label(label)
            } else {
                icon_text_button(key, kind, label, false, n > 0)
                    .px(px(7.))
                    .text_size(rems(0.75))
            };
            button
                .tooltip(tooltip(
                    if pull {
                        tr!(BATCH_PULL)
                    } else {
                        tr!(BATCH_CREATE)
                    }
                    .to_owned(),
                ))
                .when(n > 0, |b| {
                    b.on_click(cx.listener(move |v, _, w, cx| {
                        if pull {
                            v.begin_batch_pull(w, cx);
                        } else {
                            v.open_batch_branch(w, cx);
                        }
                    }))
                })
        };
        bar.child(
            icon_button(
                "batch-select-visible",
                Icon::MultiSelect,
                tr!(BATCH_SELECT_LIST),
            )
            .size(rems(1.5))
            .cursor_pointer()
            .on_click(cx.listener(|v, _, _, cx| v.toggle_batch_list(cx))),
        )
        .child(
            elide(tr_format!(BatchSelected, count = n))
                .flex_1()
                .text_size(rems(0.77))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(t.brand_text)),
        )
        .child(action(Icon::Download, tr!(COMMON_PULL), true))
        .child(action(Icon::Branch, tr!(COMMON_NEW_BRANCH), false))
        .child(
            icon_button("batch-exit", Icon::Close, tr!(BATCH_EXIT))
                .size(rems(1.4))
                .cursor_pointer()
                .on_click(cx.listener(|v, _, _, cx| v.exit_batch_selection(cx))),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn pick_row(
        &self,
        ix: usize,
        repo: &RepoRow,
        group: Option<GroupId>,
        parent: Option<WorktreeId>,
        nested_total: usize,
        expanded: bool,
        matched: bool,
        cursor: bool,
        entity: &gpui::Entity<Self>,
        window: &mut Window,
    ) -> AnyElement {
        let t = theme();
        let id = repo.target.id;
        let key = scoped_repo_element_key(group, id, parent.is_some());
        let checked = self.batch_ui.picks.get(&id) == Some(&repo.target);
        let branch = repo.branch.clone();
        let label = self
            .workspace
            .directory_label(group, directories::scope_for(group, parent), id)
            .unwrap_or(&repo.name)
            .to_owned();
        let tip = repo.target.root.display().to_string();
        let metrics = self.repo_tree_metrics(window);
        let width = self.sidebar_width_for(window.viewport_size().width);
        let tree = match self.sidebar_board_cache.rows[ix] {
            SidebarRow::Repo { line, .. } => line,
            _ => None,
        };
        let stacked = stacked_repo_rows(width, window.rem_size())
            || tree.is_some_and(|l| {
                l.content_width(width, window.rem_size()) < window.rem_size() * 15.
            });
        let two_lines = nested_total > 0 || stacked || repo.historical;
        let height = if two_lines {
            rems(2.8125)
        } else if parent.is_some() {
            rems(1.625)
        } else {
            rems(1.75)
        };
        let row =
            div()
                .id(("batch-repo", key))
                .role(Role::CheckBox)
                .aria_label(label.clone())
                .aria_description(tip.clone())
                .aria_toggled(if checked {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .tooltip(tooltip(tip))
                .flex()
                .items_center()
                .gap(px(7.))
                .px(px(7.))
                .h(height)
                .min_w_0()
                .w_full()
                .rounded(px(5.))
                .when(checked, |b| b.bg(rgb(t.brand_bg)))
                .when(cursor, |b| b.bg(rgb(t.active)))
                .map(|b| Control::row(b, cursor || checked, matched))
                .when(matched, |b| {
                    b.cursor_pointer()
                        .tab_index(0)
                        .on_click(window.listener_for(
                            entity,
                            move |v, e: &gpui::ClickEvent, _, cx| {
                                cx.stop_propagation();
                                if e.click_count() <= 1 {
                                    v.pick_repo(id, ix, e.modifiers().shift, cx);
                                }
                            },
                        ))
                })
                .when(
                    parent.is_none() && (tree.is_none() || nested_total > 0),
                    |b| {
                        if nested_total > 0 {
                            b.child(
                                icon_button(
                                    ("batch-disclosure", key),
                                    if expanded {
                                        Icon::ChevronDown
                                    } else {
                                        Icon::ChevronRight
                                    },
                                    tr!(SIDEBAR_TOGGLE_NESTED_REPOSITORIES),
                                )
                                .size(px(16.))
                                .cursor_pointer()
                                .on_click(window.listener_for(entity, move |v, _, w, cx| {
                                    cx.stop_propagation();
                                    v.toggle_nested_view(id, group, w, cx);
                                })),
                            )
                        } else {
                            b.child(div().size(px(16.)).flex_shrink_0())
                        }
                    },
                )
                .child(check_indicator(checked).when(!matched, |c| c.opacity(0.3)))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .when(two_lines, |b| b.flex_col())
                        .when(!two_lines, |b| b.items_center().gap(px(7.)))
                        .child(
                            elide(label)
                                .text_ellipsis_middle()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(rems(0.79)),
                        )
                        .when(!branch.is_empty(), |b| {
                            b.child(
                                elide(branch)
                                    .text_ellipsis_middle()
                                    .when(!two_lines, |e| e.flex_1())
                                    .text_color(rgb(t.subtle))
                                    .text_size(rems(0.71)),
                            )
                        }),
                )
                .when(repo_is_dirty(repo), |b| {
                    b.child(icon_sized(Icon::File, t.warning, 13.))
                })
                .when_some(repo.counts.filter(|c| c.behind > 0), |b, c| {
                    b.child(
                        elide(format!("↓{}", c.behind))
                            .text_color(rgb(t.link))
                            .text_size(rems(0.73)),
                    )
                });
        if parent.is_some() && tree.is_none() {
            nested_tree_row_shell(metrics, px(0.), row).into_any_element()
        } else {
            row.into_any_element()
        }
    }
}
