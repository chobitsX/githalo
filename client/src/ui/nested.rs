mod scan;
mod selection;
use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use scan::ScanPanel;
use selection::RepoChoices;
use std::path::PathBuf;

use githalo::workspace::{
    Action, ContainerDiscovery, DiscoveredNestedRepo, GroupId, NestedAdoptMode, WorktreeId,
};
use gpui::{
    Context, Div, Entity, Focusable, FontWeight, Pixels, Role, SharedString, Toggled, Window, div,
    prelude::*, px, rgb,
};

use super::components::*;
use super::overlay::{Dialog, Overlay, dialog_heading};
use super::{DesktopView, TextField};

enum NestedDialogSource {
    Parent(Box<ScanPanel>),
    Container {
        container_root: PathBuf,
        enclosing: Option<githalo::worktree::WorktreeTarget>,
        folder_name: String,
        target_group: Option<GroupId>,
        target_group_label: String,
        by_folder: bool,
        refresh: Option<std::sync::Arc<githalo::workspace::FolderChanges>>,
        incomplete: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NestedPlacementChoice {
    /// Under parent repo (for Parent source) or into dropped target group/ungrouped (for Container source).
    Primary,
    /// Create a new named business group.
    NewGroup,
    /// One group with first-level folder headings (`<task>/<project>` worktree layouts;
    /// Container source only).
    ByFolder,
}

pub(super) struct AdoptNestedDialog {
    source: NestedDialogSource,
    choices: RepoChoices,
    pub(super) placement: NestedPlacementChoice,
    pub(super) group_name: Entity<TextField>,
    pub(super) truncated: bool,
    pub(super) error: Option<SharedString>,
}

impl AdoptNestedDialog {
    pub(super) fn scan(&self) -> Option<&ScanPanel> {
        match &self.source {
            NestedDialogSource::Parent(panel) => Some(panel),
            _ => None,
        }
    }
    fn refresh(&self) -> Option<&githalo::workspace::FolderChanges> {
        match &self.source {
            NestedDialogSource::Container { refresh, .. } => refresh.as_deref(),
            _ => None,
        }
    }
    fn toggle_matches(&mut self, select: bool) {
        if select
            && let NestedDialogSource::Container {
                refresh: Some(review),
                ..
            } = &self.source
        {
            for r in &self.choices.repos {
                if !review.is_missing(&r.root) {
                    self.choices.selected.insert(r.root.clone());
                }
            }
            self.error = None;
            return;
        }
        self.choices.toggle_matches(select);
        self.error = None;
    }

    pub(super) fn reviewing(&self) -> bool {
        self.choices.reviewing
    }
}

fn subtle_action(id: &'static str, label: impl Into<SharedString>) -> gpui::Stateful<Div> {
    let label = label.into();
    let t = theme();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        .cursor_pointer()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(24.))
        .px(px(6.))
        .rounded(px(5.))
        .text_size(px(11.5))
        .text_color(rgb(t.link))
        .hover(|s| s.bg(rgb(t.hover)).underline())
        .focus_visible(|s| s.bg(rgb(t.active)).underline())
        .child(label)
}

impl DesktopView {
    pub(super) fn open_adopt_nested_dialog(
        &mut self,
        parent_id: WorktreeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(repos) = self.workspace.discovered_nested.get(&parent_id).cloned() {
            self.open_nested_review(parent_id, None, Some(repos), window, cx);
        }
    }

    pub(super) fn sync_container_discovery_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() {
            return;
        }
        let Some(discovery) = self.workspace.container_discovery.take() else {
            return;
        };
        self.open_container_import_dialog(discovery, window, cx);
    }

    fn open_container_import_dialog(
        &mut self,
        discovery: ContainerDiscovery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_group_label = match discovery.group {
            Some(gid) => self
                .workspace
                .groups
                .iter()
                .find(|g| g.id == Some(gid))
                .map(|g| g.name.clone())
                .unwrap_or_else(|| tr!(UI_NESTED_TARGET_GROUP).to_owned()),
            None => tr!(UNGROUPED).to_owned(),
        };
        let default_placement = if discovery.group.is_some() {
            NestedPlacementChoice::Primary
        } else if discovery.enclosing.is_some()
            || self
                .workspace
                .group_containers
                .values()
                .any(|c| c.root == discovery.container)
        {
            NestedPlacementChoice::ByFolder
        } else {
            NestedPlacementChoice::NewGroup
        };
        // Dropped non-repository folders keep their existing bulk import default.
        let by_folder = discovery.enclosing.is_some()
            || (discovery.refresh.is_none()
                && discovery.repos.iter().any(|r| r.top_folder().is_some()));
        let choices = if discovery.refresh.is_some() {
            RepoChoices::unchecked(discovery.repos)
        } else {
            RepoChoices::quick(discovery.repos)
        };
        let group_name = cx.new(|cx| {
            TextField::new(
                msg::UI_NESTED_ENTER_NEW_GROUP_NAME,
                discovery.folder_name.clone(),
                false,
                cx,
            )
        });
        let focus = self.overlay_focus.clone();
        self.previous_focus = window.focused(cx);
        self.adopt_nested_scroll = gpui::UniformListScrollHandle::new();
        self.overlay = Some(Overlay::Dialog(Dialog::AdoptNested(AdoptNestedDialog {
            source: NestedDialogSource::Container {
                container_root: discovery.container,
                enclosing: discovery.enclosing,
                folder_name: discovery.folder_name,
                target_group: discovery.group,
                target_group_label,
                by_folder,
                refresh: discovery.refresh,
                incomplete: discovery.incomplete,
            },
            choices,
            placement: default_placement,
            group_name,
            truncated: discovery.truncated,
            error: None,
        })));
        focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn adopt_nested_dialog(
        &self,
        form: &AdoptNestedDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let total = form.choices.repos.len();
        let selected_count = form.choices.selected.len();
        let scan = form.scan();
        let is_parent_mode = scan.is_some();
        let status = scan.and_then(|p| p.status(self));
        let ready = status.is_none();
        let can_confirm = selected_count > 0 && ready;
        let matched = form.choices.visible.len();
        let reviewing = form.reviewing();
        let filtered = !reviewing && matched != total;
        let hidden = form.choices.hidden;
        let needs_review = hidden > 0;
        let (heading, subtitle, primary_title) = match &form.source {
            NestedDialogSource::Container {
                folder_name,
                container_root,
                target_group,
                target_group_label,
                ..
            } => (
                tr_format!(UiNestedGitRepositoriesFound, folder_name, total),
                container_root.display().to_string(),
                if target_group.is_some() {
                    tr_format!(UiNestedAddDirectly, target_group_label)
                } else {
                    tr!(UI_NESTED_ADD_UNGROUPED).to_owned()
                },
            ),
            NestedDialogSource::Parent(_) => (String::new(), String::new(), String::new()),
        };
        let refresh = form.refresh();
        let by_folder = matches!(
            form.source,
            NestedDialogSource::Container {
                by_folder: true,
                ..
            }
        );
        let enclosing = match &form.source {
            NestedDialogSource::Container {
                enclosing: Some(t), ..
            } => Some(t),
            _ => None,
        };
        let choice_card = |id: &'static str,
                           active: bool,
                           title: String,
                           desc: String,
                           choice: NestedPlacementChoice| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_selected(active)
                .tab_index(0)
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(3.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgb(if active {
                    theme().brand_border
                } else {
                    theme().border
                }))
                .bg(rgb(if active {
                    theme().brand_bg
                } else {
                    theme().card
                }))
                .hover(|s| s.border_color(rgb(if active { theme().brand } else { theme().muted })))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .w(px(10.))
                                .h(px(10.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgb(if active {
                                    theme().brand
                                } else {
                                    theme().subtle
                                }))
                                .bg(rgb(if active { theme().brand } else { theme().panel })),
                        )
                        .child(
                            elide(title)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.))
                                .text_color(rgb(theme().text)),
                        ),
                )
                .tooltip(tooltip(desc))
                .focus_visible(|s| s.bg(rgb(theme().hover)))
                .cursor_pointer()
                .on_click(cx.listener(move |view, _, _, cx| {
                    if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut view.overlay {
                        form.placement = choice;
                        form.error = None;
                        cx.notify();
                    }
                }))
        };

        let warning = if ready && form.truncated {
            Some(tr!(NESTED_LIMIT))
        } else if ready
            && (scan.is_some_and(ScanPanel::unreadable)
                || matches!(
                    form.source,
                    NestedDialogSource::Container {
                        incomplete: true,
                        ..
                    }
                ))
        {
            Some(tr!(NESTED_UNREADABLE))
        } else {
            None
        };
        let header = if let Some(panel) = scan {
            self.scan_heading(panel, warning, cx)
        } else if let Some(review) = refresh {
            let (added, missing) = review.counts();
            let name = match &form.source {
                NestedDialogSource::Container {
                    target_group_label, ..
                } => target_group_label.as_str(),
                _ => unreachable!(),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(dialog_heading(tr_format!(FolderReviewTitle, name)))
                .child(
                    elide(subtitle)
                        .text_size(px(11.))
                        .text_color(rgb(theme().subtle)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme().muted))
                        .child(tr!(FOLDER_REVIEW_DESCRIPTION)),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme().text))
                        .child(tr_format!(FolderReviewSummary, added, missing)),
                )
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(dialog_heading(heading))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(theme().muted))
                        .child(if form.placement == NestedPlacementChoice::ByFolder {
                            if let Some(parent) = enclosing {
                                let name = parent
                                    .root
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy();
                                tr_format!(FolderAddUnderOwner, name)
                            } else {
                                tr!(FOLDER_ONE_LEVEL).to_owned()
                            }
                        } else {
                            tr!(UI_NESTED_LIST_ONLY).to_owned()
                        }),
                )
                .child(
                    elide(subtitle)
                        .text_size(px(11.5))
                        .text_color(rgb(theme().subtle)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .when(by_folder, |row| {
                            row.child(choice_card(
                                "nested-mode-by-folder",
                                form.placement == NestedPlacementChoice::ByFolder,
                                if enclosing.is_some() {
                                    tr!(SIDEBAR_CHILDREN_BY_DIRECTORY)
                                } else {
                                    tr!(UI_NESTED_GROUP_BY_SUBFOLDER)
                                }
                                .into(),
                                if enclosing.is_some() {
                                    tr!(SIDEBAR_CHILDREN_BY_DIRECTORY)
                                } else {
                                    tr!(FOLDER_ONE_LEVEL)
                                }
                                .into(),
                                NestedPlacementChoice::ByFolder,
                            ))
                        })
                        .child(choice_card(
                            "nested-mode-new-group",
                            form.placement == NestedPlacementChoice::NewGroup,
                            if by_folder {
                                tr!(FOLDER_NEW_GROUP)
                            } else {
                                tr!(UI_NESTED_CREATE_GROUP_FOLDER_RECOMMENDED)
                            }
                            .into(),
                            tr!(UI_NESTED_CREATE_DEDICATED_GROUP_MONITOR_FETCH_ALL_IMPORTED).into(),
                            NestedPlacementChoice::NewGroup,
                        ))
                        .child(choice_card(
                            "nested-mode-primary",
                            form.placement == NestedPlacementChoice::Primary,
                            primary_title,
                            tr!(UI_NESTED_IMPORT_SELECTED_REPOSITORIES_WITHOUT_CREATING_NEW_GROUP)
                                .into(),
                            NestedPlacementChoice::Primary,
                        )),
                )
        };
        // A scan, a filter or a warning must never move the mode switch or
        // the confirmation button. Only the viewport and UI scale size the list.
        let scale = (self.ui_scale as f32 / 100.).max(1.);
        let list_height = if is_parent_mode {
            (viewport_height - px(276. + 96. * scale)).clamp(px(55.), px(204.))
        } else {
            let extra =
                (usize::from(warning.is_some()) + usize::from(form.error.is_some())) as f32 * 30.;
            let available = (viewport_height
                - px(if refresh.is_some() {
                    228. + 50. * scale + extra
                } else {
                    255. + 75. * scale + extra
                }))
            .clamp(px(28.), px(280.));
            (px(28.) * matched as f32).min(available)
        };
        let selection_summary = if reviewing {
            tr_format!(UiNestedSelected, selected_count, total = matched)
        } else if filtered {
            tr_format!(NestedSelectionFiltered, selected = selected_count, matched)
        } else {
            tr_format!(UiNestedSelected, selected_count, total)
        };
        let status_line = if matched == 0 && !ready {
            tr!(NESTED_RESULTS).to_owned()
        } else {
            status.clone().unwrap_or(selection_summary)
        };
        let list_card = div()
            .flex()
            .flex_col()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().panel))
            .overflow_hidden()
            .child(
                div()
                    .h(px(if is_parent_mode { 38. } else { 30. }))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .bg(rgb(theme().card))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme().muted))
                            .child(elide(status_line))
                            .min_w_0(),
                    )
                    .when(ready && needs_review, |bar| {
                        bar.child(
                            subtle_action(
                                "nested-hidden",
                                tr_format!(NestedHidden, count = hidden),
                            )
                            .on_click(cx.listener(|v, _, w, cx| v.review_nested_choices(w, cx))),
                        )
                    })
                    .when(!ready && total > 0, |bar| {
                        bar.child(
                            elide(tr!(NESTED_RETAINED))
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle)),
                        )
                    })
                    .when(ready && matched > 0, |bar| {
                        bar.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    text_button(
                                        "nested-select-all",
                                        if refresh.is_some() {
                                            tr!(FOLDER_ADD_ALL)
                                        } else if filtered {
                                            tr!(NESTED_MATCHES)
                                        } else {
                                            tr!(COMMON_SELECT_ALL)
                                        },
                                        false,
                                    )
                                    .h(px(21.))
                                    .px(px(7.))
                                    .text_size(px(11.))
                                    .on_click(cx.listener(
                                        |view, _, _, cx| {
                                            if let Some(Overlay::Dialog(Dialog::AdoptNested(
                                                form,
                                            ))) = &mut view.overlay
                                            {
                                                form.toggle_matches(true);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                )
                                .child(
                                    text_button(
                                        "nested-select-none",
                                        if filtered {
                                            tr!(NESTED_CLEAR_MATCHES)
                                        } else {
                                            tr!(UI_NESTED_CLEAR)
                                        },
                                        false,
                                    )
                                    .h(px(21.))
                                    .px(px(7.))
                                    .text_size(px(11.))
                                    .on_click(cx.listener(
                                        |view, _, _, cx| {
                                            if let Some(Overlay::Dialog(Dialog::AdoptNested(
                                                form,
                                            ))) = &mut view.overlay
                                            {
                                                form.toggle_matches(false);
                                                cx.notify();
                                            }
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            .when(matched == 0, |d| {
                let empty = if let Some(message) = status.clone() {
                    message
                } else if filtered {
                    tr!(NESTED_NO_MATCH).to_owned()
                } else {
                    tr!(NESTED_NO_NEW).to_owned()
                };
                d.child(
                    div()
                        .h(list_height + px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .items_center()
                        .justify_center()
                        .text_color(rgb(theme().muted))
                        .text_size(px(12.))
                        .child(icon(Icon::Search, theme().subtle))
                        .child(empty)
                        .when(
                            ready && !filtered && scan.is_some_and(ScanPanel::empty_hint),
                            |b| b.child(div().text_size(px(11.)).child(tr!(NESTED_TRY_DEEP))),
                        )
                        .when_some(scan.and_then(ScanPanel::failure), |b, err| {
                            b.child(
                                elide(err.to_owned())
                                    .text_size(px(11.))
                                    .text_color(rgb(theme().error)),
                            )
                        }),
                )
            })
            .when(matched > 0, |d| {
                d.child({
                    let row_h = px(if is_parent_mode { 34. } else { 28. });
                    let list_h = list_height;
                    let weak_view = cx.weak_entity();
                    let list = gpui::uniform_list(
                        "nested-repo-checklist",
                        matched,
                        move |range, window, cx| {
                            let Some(entity) = weak_view.upgrade() else {
                                return Vec::new();
                            };
                            let view = entity.read(cx);
                            let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &view.overlay
                            else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|idx| {
                                    let repo =
                                        form.choices.repos.get(*form.choices.visible.get(idx)?)?;
                                    let checked = form.choices.selected.contains(&repo.root);
                                    let path = repo.root.clone();
                                    Some(
                                        div()
                                            .id(("nested-item", idx))
                                            .w_full()
                                            .min_w_0()
                                            .when(checked, |r| r.bg(rgb(theme().brand_bg)))
                                            .role(Role::CheckBox)
                                            .aria_label(repo.relative_path.clone())
                                            .tooltip(tooltip(repo.root.display().to_string()))
                                            .aria_toggled(if checked {
                                                Toggled::True
                                            } else {
                                                Toggled::False
                                            })
                                            .when(ready, |r| {
                                                r.tab_index(0)
                                                    .cursor_pointer()
                                                    .focus_visible(|s| s.bg(rgb(theme().active)))
                                            })
                                            .when(!ready, |r| r.opacity(0.58))
                                            .h(row_h)
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .px(px(8.))
                                            .rounded(px(4.))
                                            .when(ready, |row| {
                                                row.hover(|s| s.bg(rgb(theme().hover)))
                                            })
                                            .child(super::daily::check_indicator(checked))
                                            .when_some(form.refresh(), |row, review| {
                                                let missing = review.is_missing(&repo.root);
                                                row.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(if missing {
                                                            theme().warning
                                                        } else {
                                                            theme().success
                                                        }))
                                                        .child(if missing {
                                                            tr!(FOLDER_REVIEW_DETACH)
                                                        } else {
                                                            tr!(FOLDER_REVIEW_ADD)
                                                        }),
                                                )
                                            })
                                            .child(icon(
                                                Icon::RepoBook,
                                                if checked {
                                                    theme().brand
                                                } else {
                                                    theme().muted
                                                },
                                            ))
                                            .child(
                                                elide(repo.name.clone())
                                                    .text_ellipsis_middle()
                                                    .max_w(px(235.))
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(rgb(theme().text)),
                                            )
                                            .when_some(
                                                repo.relative_path.rsplit_once('/'),
                                                |d, (parent, _)| {
                                                    d.child(
                                                        elide(parent.to_owned())
                                                            .text_ellipsis_middle()
                                                            .flex_1()
                                                            .text_size(px(11.5))
                                                            .text_color(rgb(theme().subtle)),
                                                    )
                                                },
                                            )
                                            .when(ready, |d| {
                                                d.on_click(window.listener_for(
                                                    &entity,
                                                    move |view, _, _, cx| {
                                                        if let Some(Overlay::Dialog(
                                                            Dialog::AdoptNested(form),
                                                        )) = &mut view.overlay
                                                        {
                                                            if !form.choices.selected.remove(&path)
                                                            {
                                                                form.choices
                                                                    .selected
                                                                    .insert(path.clone());
                                                            }
                                                            form.error = None;
                                                            cx.notify();
                                                        }
                                                    },
                                                ))
                                            }),
                                    )
                                })
                                .collect()
                        },
                    )
                    .track_scroll(&self.adopt_nested_scroll)
                    .h_full()
                    .flex_1()
                    .min_w_0();
                    div()
                        .p(px(4.))
                        .child(div().flex().h(list_h).child(list).when_some(
                            scan.filter(|_| row_h * matched as f32 > list_h),
                            |row, panel| {
                                row.child(
                                    panel.scrollbar.render(
                                        div()
                                            .id("nested-scan-scrollbar")
                                            .w(px(12.))
                                            .h_full()
                                            .flex_shrink_0(),
                                        self.adopt_nested_scroll.clone(),
                                        |_, _| {},
                                        |_| None,
                                    ),
                                )
                            },
                        ))
                })
            });

        let confirm_label = if refresh.is_some() {
            tr_format!(FolderReviewApply, count = selected_count)
        } else if needs_review {
            tr_format!(NestedReviewSelected, count = selected_count)
        } else if is_parent_mode {
            tr_format!(UiNestedAdoptSelected, selected_count)
        } else {
            tr_format!(UiNestedImportSelected, selected_count)
        };

        let parent_for_dismiss = scan
            .filter(|panel| {
                panel.suggested
                    && ready
                    && total > 0
                    && !filtered
                    && !reviewing
                    && form.error.is_none()
                    && selected_count == 0
            })
            .map(|p| p.parent.id);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(header)
            .when_some(scan, |col, panel| {
                if reviewing {
                    col.child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .h(gpui::rems(1.625))
                            .gap(px(8.))
                            .child(
                                subtle_action(
                                    "nested-back-to-matches",
                                    tr!(NESTED_BACK_TO_MATCHES),
                                )
                                .on_click(
                                    cx.listener(|v, _, w, cx| v.return_to_nested_matches(w, cx)),
                                ),
                            )
                            .child(icon(Icon::Search, theme().subtle))
                            .child(
                                elide(panel.filter.read(cx).text().to_owned())
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme().muted)),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(tr!(NESTED_REVIEW_TITLE)),
                            ),
                    )
                } else {
                    col.child(panel.filter.clone())
                }
            })
            .when(
                !is_parent_mode && form.placement == NestedPlacementChoice::NewGroup,
                |col| {
                    col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme().muted))
                                    .child(tr!(UI_NESTED_NEW_GROUP_NAME)),
                            )
                            .child(form.group_name.clone()),
                    )
                },
            )
            .child(list_card)
            .when_some(warning.filter(|_| !is_parent_mode), |col, text| {
                col.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(theme().warning))
                        .child(text),
                )
            })
            .when_some(scan, |col, panel| {
                col.child(self.scan_destination(panel, form, cx))
            })
            .children(form.error.clone().filter(|_| !is_parent_mode).map(|err| {
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().error))
                    .child(err)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .when(is_parent_mode && parent_for_dismiss.is_none(), |b| {
                                b.child(
                                    elide(
                                        form.error
                                            .clone()
                                            .unwrap_or_else(|| tr!(NESTED_LIST_ONLY).into()),
                                    )
                                    .text_size(px(11.))
                                    .text_color(rgb(
                                        if form.error.is_some() {
                                            theme().error
                                        } else {
                                            theme().muted
                                        },
                                    )),
                                )
                            })
                            .when_some(parent_for_dismiss, |left, parent_id| {
                                left.child(
                                    subtle_action("nested-dismiss-all", tr!(NESTED_IGNORE))
                                        .text_color(rgb(theme().subtle))
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            let Some(Overlay::Dialog(Dialog::AdoptNested(active))) =
                                                &view.overlay
                                            else {
                                                return;
                                            };
                                            if !active.scan().is_some_and(|p| {
                                                p.parent.id == parent_id && p.ready(view)
                                            }) {
                                                return;
                                            }
                                            let paths = active
                                                .choices
                                                .repos
                                                .iter()
                                                .map(|r| r.root.clone())
                                                .collect();
                                            view.close_overlay(window, cx);
                                            view.dispatch(
                                                Action::DismissNested {
                                                    parent: parent_id,
                                                    paths,
                                                },
                                                cx,
                                            );
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text_button("nested-cancel", tr!(COMMON_CANCEL), false).on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.close_overlay(window, cx);
                                    }),
                                ),
                            )
                            .child(
                                command_button("nested-confirm", confirm_label, true, can_confirm)
                                    .when(can_confirm, |btn| {
                                        btn.on_click(cx.listener(
                                            |view, event: &gpui::ClickEvent, window, cx| {
                                                // A double click on Review must not confirm it as well.
                                                if event.click_count() <= 1 {
                                                    view.submit_adopt_nested(window, cx);
                                                }
                                            },
                                        ))
                                    }),
                            ),
                    ),
            )
    }

    fn review_nested_choices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut self.overlay
            && form.choices.hidden > 0
        {
            form.choices.review();
            form.error = None;
            self.adopt_nested_scroll = gpui::UniformListScrollHandle::new();
            self.overlay_focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn return_to_nested_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut self.overlay
            && let NestedDialogSource::Parent(panel) = &form.source
        {
            form.choices.refilter(panel.filter.read(cx).text());
            form.error = None;
            self.adopt_nested_scroll = gpui::UniformListScrollHandle::new();
            panel.filter.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn submit_adopt_nested(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &self.overlay
            && form.scan().is_some_and(|p| !p.ready(self))
        {
            return;
        }
        let Some(Overlay::Dialog(Dialog::AdoptNested(form))) = &mut self.overlay else {
            return;
        };
        if form.placement == NestedPlacementChoice::NewGroup
            && form.group_name.read(cx).is_composing()
        {
            return;
        }
        if form.choices.hidden > 0 {
            self.review_nested_choices(window, cx);
            return;
        }
        let Some(paths) = form.choices.import_paths() else {
            form.error = Some(tr!(UI_NESTED_SELECT_LEAST_ONE_REPOSITORY).into());
            cx.notify();
            return;
        };
        let placement = form.placement;
        let group_name = form.group_name.read(cx).text().trim().to_owned();
        if placement == NestedPlacementChoice::NewGroup && group_name.is_empty() {
            form.error = Some(githalo::i18n::GROUP_NAME_REQUIRED.get().into());
            cx.notify();
            return;
        }
        let source = &form.source;
        match source {
            NestedDialogSource::Parent(panel) => {
                let parent = panel.parent.clone();
                let scope = panel.scope();
                self.close_overlay(window, cx);
                let mode = match placement {
                    NestedPlacementChoice::Primary | NestedPlacementChoice::ByFolder => {
                        NestedAdoptMode::UnderParent
                    }
                    NestedPlacementChoice::NewGroup => NestedAdoptMode::NewGroup(group_name),
                };
                self.workspace.adopt_scanned(parent, scope, paths, mode);
                cx.notify();
            }
            NestedDialogSource::Container {
                refresh: Some(review),
                ..
            } => {
                let review = review.clone();
                self.close_overlay(window, cx);
                self.dispatch(Action::ApplyFolderChanges { review, paths }, cx);
            }
            NestedDialogSource::Container {
                enclosing: Some(parent),
                ..
            } if placement == NestedPlacementChoice::ByFolder => {
                let parent = parent.clone();
                self.close_overlay(window, cx);
                self.workspace.adopt_scanned(
                    parent.clone(),
                    parent,
                    paths,
                    NestedAdoptMode::ByDirectory,
                );
                cx.notify();
            }
            NestedDialogSource::Container { container_root, .. }
                if placement == NestedPlacementChoice::ByFolder =>
            {
                let container_root = container_root.clone();
                self.close_overlay(window, cx);
                self.dispatch(
                    Action::ImportContainerByFolder {
                        container: container_root,
                        paths,
                    },
                    cx,
                );
            }
            NestedDialogSource::Container { target_group, .. } => {
                let target_group = *target_group;
                self.close_overlay(window, cx);
                let new_group_name =
                    (placement == NestedPlacementChoice::NewGroup).then_some(group_name);
                self.dispatch(
                    Action::ImportContainerRepos {
                        paths,
                        new_group_name,
                        group: target_group,
                    },
                    cx,
                );
            }
        }
    }
}
