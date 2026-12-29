use super::*;
use crate::ui::admin::comparison_path_parts;
use crate::ui::file_icons::{file_type_icon, folder_type_icon};
use crate::ui::history::mono_font;
use crate::ui::overlay::dialog_heading;
use crate::ui::scrollbar::ListScrollbar;
use gpui::{AnyElement, ElementId, FontWeight, Pixels, Role, SharedString, uniform_list};

const SCROLLBAR_WIDTH: f32 = 12.;

pub(in crate::ui) fn with_vertical_scrollbar(
    list: impl IntoElement,
    scroll: &UniformListScrollHandle,
    scrollbar: &ListScrollbar,
    id: impl Into<ElementId>,
) -> Div {
    div()
        .flex()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .h_full()
        .child(list)
        .child(scrollbar.render(
            div().id(id).w(px(SCROLLBAR_WIDTH)).h_full().flex_shrink_0(),
            scroll.clone(),
            |_, _| {},
            |_| None,
        ))
}

fn file_leaf_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn compare_file_label(file: &ChangedFile) -> String {
    let name = file_leaf_name(&file.path);
    match &file.previous_path {
        Some(old) if old.file_name() != file.path.file_name() => {
            format!("{} → {name}", file_leaf_name(old))
        }
        _ => name,
    }
}

fn compare_file_tooltip(file: &ChangedFile) -> SharedString {
    match &file.previous_path {
        Some(old) => SharedString::from(format!("{} → {}", old.display(), file.path.display())),
        None => SharedString::from(file.path.display().to_string()),
    }
}

fn status_color(status: &str) -> u32 {
    let t = theme();
    match status.as_bytes().first() {
        Some(b'A') => t.success,
        Some(b'D') => t.error,
        Some(b'R' | b'C') => t.warning,
        _ => t.link,
    }
}

fn indent(depth: usize, width: Pixels) -> f32 {
    // At the minimum width, reserve enough room for a useful part of the file name.
    let budget = (f32::from(width) - 145.).clamp(13., 146.);
    (5. + if width < px(208.) { 8. } else { 14. } * depth.min(10) as f32).min(budget)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn compare_dir_row(
    id: impl Into<ElementId>,
    path: &str,
    label: &str,
    depth: usize,
    expanded: bool,
    file_count: usize,
    row_height: f32,
    rounded_row: bool,
    width: Pixels,
    contains_current: bool,
) -> gpui::Stateful<Div> {
    let t = theme();
    let indent = indent(depth, width);
    div()
        .id(id)
        .role(Role::TreeItem)
        .aria_label(label.to_owned())
        .aria_level(depth + 1)
        .aria_expanded(expanded)
        .tooltip(shared_tooltip(SharedString::from(if contains_current {
            format!("{} · {}", path, tr!(COMPARE_CURRENT_INSIDE))
        } else {
            path.to_owned()
        })))
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .h(px(row_height))
        .pl(px(indent))
        .pr(px(6.))
        .gap(px(5.))
        .when(rounded_row, |r| r.rounded(px(4.)))
        .border_l_2()
        .border_color(rgb(if contains_current { t.brand } else { t.panel }))
        .when(contains_current, |r| {
            r.aria_description(tr!(COMPARE_CURRENT_INSIDE))
        })
        .child(icon(
            if expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            t.subtle,
        ))
        .child(folder_type_icon(label, expanded))
        .child(
            elide(label.to_owned())
                .text_ellipsis_middle()
                .flex_1()
                .text_size(px(12.))
                .text_color(rgb(if contains_current {
                    t.brand_text
                } else {
                    t.text
                })),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(10.5))
                .text_color(rgb(t.subtle))
                .child(file_count.to_string()),
        )
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui) fn compare_tree_file_row(
    id: impl Into<ElementId>,
    file: &ChangedFile,
    depth: usize,
    grouped: bool,
    has_directories: bool,
    selected: bool,
    row_height: f32,
    rounded_row: bool,
    width: Pixels,
) -> gpui::Stateful<Div> {
    let t = theme();
    let tip = compare_file_tooltip(file);
    let badge_color = status_color(&file.status);
    let base = div()
        .id(id)
        .role(if grouped {
            Role::TreeItem
        } else {
            Role::ListItem
        })
        .aria_selected(selected)
        .tooltip(shared_tooltip(tip))
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .h(px(row_height))
        .pr(px(6.))
        .when(rounded_row, |r| r.rounded(px(4.)))
        .when(!rounded_row, |r| {
            r.border_l_2()
                .border_color(rgb(if selected { t.brand } else { t.panel }))
        })
        .when(selected, |b| b.bg(rgb(t.active)));

    let content = if grouped {
        let indent = indent(depth, width);
        let name = compare_file_label(file);
        base.aria_level(depth + 1)
            .aria_label(name.clone())
            .pl(px(indent))
            .gap(px(5.))
            .when(has_directories && width >= px(208.), |r| {
                r.child(optional_icon(None, t.subtle))
            })
            .child(file_type_icon(&file.path))
            .child(
                elide(name)
                    .text_ellipsis_middle()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(rgb(t.text)),
            )
    } else {
        let full = file.path.display().to_string();
        let (directory, name) = comparison_path_parts(&full);
        base.aria_label(full.clone())
            .pl(px(8.))
            .gap(px(6.))
            .child(file_type_icon(&file.path))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(12.))
                    .gap(px(6.))
                    .child(
                        elide(name.to_owned())
                            .flex_shrink_0()
                            .max_w_full()
                            .text_ellipsis_middle()
                            .text_color(rgb(t.text)),
                    )
                    .when(!directory.is_empty(), |r| {
                        r.child(
                            elide(directory.to_owned())
                                .text_size(px(11.))
                                .text_ellipsis_middle()
                                .text_color(rgb(t.muted)),
                        )
                    }),
            )
    };

    content.child(
        div()
            .flex_shrink_0()
            .text_size(px(10.5))
            .text_color(rgb(badge_color))
            .child(file.status.clone()),
    )
}

pub(super) fn panel() -> Div {
    let t = theme();
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .bg(rgb(t.panel))
        .border_1()
        .border_color(rgb(t.border))
        .rounded(px(7.))
}
fn header() -> Div {
    let t = theme();
    div()
        .flex()
        .flex_shrink_0()
        .h(px(32.))
        .items_center()
        .px(px(9.))
        .gap(px(5.))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .bg(rgb(t.sidebar_bg))
        .border_b_1()
        .border_color(rgb(t.border))
}
fn row(id: &'static str, index: usize, selected: bool) -> Control {
    let t = theme();
    div()
        .id((id, index))
        .flex()
        .items_center()
        .w_full()
        .px(px(8.))
        .gap(px(6.))
        .cursor_pointer()
        .border_l_2()
        .border_color(rgb(if selected { t.brand } else { t.panel }))
        .when(selected, |b| b.bg(rgb(t.active)))
        .map(|b| Control::row(b, selected, true))
}

impl BranchComparison {
    fn label(&self, scope: Scope) -> String {
        let label = match scope {
            Scope::Other if self.preview.is_some() => tr!(COMPARE_INCOMING),
            Scope::Other => tr!(COMPARE_OTHER),
            Scope::Local => tr!(COMPARE_LOCAL),
            Scope::Tips => tr!(COMPARE_TIPS),
            Scope::Tree => tr!(COMPARE_TREE),
        };
        let total = scope
            .direction()
            .and_then(|i| self.pages[i].data.as_ref()?.total);
        total.map_or_else(|| label.to_owned(), |n| format!("{label}  {n}"))
    }

    fn commits(&self, index: usize, cx: &mut Context<DesktopView>) -> Div {
        let t = theme();
        let page = &self.pages[index];
        let scope = self.scope;
        let pending = page.task.is_some();
        let mut title = header()
            .child(icon(Icon::HistoryClock, t.muted))
            .child(elide(self.label(scope)).flex_1());
        if page.offset > 0 || page.more {
            for (id, glyph, label, offset, enabled) in [
                (
                    "compare-prev",
                    Icon::ChevronLeft,
                    tr!(COMPARE_PREVIOUS),
                    page.offset.saturating_sub(INCOMING_LIMIT),
                    page.offset > 0,
                ),
                (
                    "compare-next",
                    Icon::ChevronRight,
                    tr!(COMPARE_NEXT),
                    page.offset + INCOMING_LIMIT,
                    page.more,
                ),
            ] {
                title = title.child(
                    available_icon_button(id, glyph, label, enabled && !pending)
                        .size(px(22.))
                        .when(enabled && !pending, |b| {
                            b.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(c) = v.comparison_mut() {
                                    c.load_page(index, offset, cx);
                                    cx.notify();
                                }
                            }))
                        }),
                );
            }
        }
        let mut body = panel().child(title).child(
            row("compare-all", index, self.commit.is_none())
                .h(px(34.))
                .text_size(px(12.))
                .child(icon(Icon::Folder, t.muted))
                .child(tr!(COMPARE_ALL))
                .on_click(cx.listener(move |v, _, _, cx| {
                    if let Some(c) = v.comparison_mut() {
                        c.select(scope, None, cx)
                    }
                })),
        );
        if let Some(err) = &page.error {
            body = body.child(
                div()
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .child(
                        elide(err.clone())
                            .id("page-error")
                            .tooltip(tooltip(err.clone()))
                            .flex_1(),
                    )
                    .child(
                        text_button("page-retry", tr!(COMMON_RETRY), false).on_click(cx.listener(
                            move |v, _, _, cx| {
                                if let Some(c) = v.comparison_mut() {
                                    c.load_page(index, c.pages[index].offset, cx);
                                    cx.notify();
                                }
                            },
                        )),
                    ),
            );
        }
        let Some(data) = page.data.clone() else {
            return body.when(pending, |b| b.child(empty(tr!(COMPARE_LOADING))));
        };
        if data.latest.is_empty() {
            return body.child(empty(tr!(COMPARE_EMPTY)));
        }
        let selected = self.commit.clone();
        let weak = cx.weak_entity();
        body.child(
            with_vertical_scrollbar(
                uniform_list("compare-commits", data.latest.len(), move |range, w, _| {
                    let Some(entity) = weak.upgrade() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            let item = data.latest.get(i)?;
                            let oid = item.oid.clone();
                            let active = selected.as_ref() == Some(&oid);
                            let t = theme();
                            Some(
                                row("compare-commit", i, active)
                                    .h(px(51.))
                                    .border_b_1()
                                    .border_color(rgb(if active { t.brand } else { t.border }))
                                    .tooltip(tooltip(format!(
                                        "{}\n{} · {}",
                                        item.subject, item.author, oid
                                    )))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.))
                                            .line_height(px(17.))
                                            .child(elide(item.subject.clone()).text_size(px(12.)))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(7.))
                                                    .text_size(px(11.))
                                                    .child(
                                                        div()
                                                            .font_family(mono_font())
                                                            .text_color(rgb(t.link))
                                                            .child(oid[..8].to_owned()),
                                                    )
                                                    .child(
                                                        elide(item.author.clone())
                                                            .text_color(rgb(t.muted)),
                                                    ),
                                            ),
                                    )
                                    .when(!pending, |b| {
                                        b.on_click(w.listener_for(&entity, move |v, _, _, cx| {
                                            if let Some(c) = v.comparison_mut() {
                                                c.select(scope, Some(oid.clone()), cx)
                                            }
                                        }))
                                    })
                                    .into_any_element(),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&page.scroll)
                .flex_1()
                .min_h_0()
                .min_w_0()
                .h_full(),
                &page.scroll,
                &page.scrollbar,
                ("compare-commits-scrollbar", index),
            )
            .when(pending, |b| b.opacity(0.6)),
        )
    }
}

impl DesktopView {
    fn branch_patch(
        &self,
        c: &BranchComparison,
        f: &Files,
        code_width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let file = f.list[f.shown].path.display().to_string();
        let busy = c.listing.is_some() || c.reading.is_some();
        let title = header()
            .child(
                elide(file.clone())
                    .text_ellipsis_middle()
                    .flex_1()
                    .id("compare-file-path")
                    .tooltip(tooltip(file)),
            )
            .when(
                code_width >= px(456. * self.ui_scale as f32 / 100.)
                    && matches!(f.patch, Some(Patch::Text(_))),
                |h| {
                    h.child(self.diff_mode_toggle_for(
                        "branch-preview-layout",
                        self.split_for_width(code_width),
                        true,
                        cx,
                    ))
                },
            )
            .when(!busy && matches!(f.patch, Some(Patch::Error(_))), |h| {
                h.child(f.navigator.retry(cx))
            })
            .when(!busy && !matches!(f.range, DiffRange::Tree(_)), |h| {
                let range = f.range.clone();
                let files = f.list.clone();
                let labels = if let DiffRange::Between(a, b) = &range {
                    // A one-sided comparison can begin at the merge base.
                    // Don't label that commit with the name of a different tip.
                    let label = |oid: &str| {
                        if oid == c.pair.range.base() {
                            c.pair.local.clone()
                        } else if oid == c.pair.range.tip() {
                            c.pair.other.clone()
                        } else {
                            oid.chars().take(8).collect()
                        }
                    };
                    Some((label(a), label(b)))
                } else {
                    None
                };
                let target = c.pair.target.clone();
                h.child(
                    icon_button(
                        "branch-archive",
                        Icon::DownloadTray,
                        tr!(ARCHIVE_CHANGES_MENU),
                    )
                    .size(px(22.))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if !v.comparison_mut().is_some_and(|c| {
                            c.listing.is_none()
                                && c.reading.is_none()
                                && c.files.as_ref().is_some_and(|f| f.range == range)
                        }) {
                            return;
                        }
                        let (base, tip) = match &range {
                            DiffRange::Between(a, b) => (Some(a.clone()), b.clone()),
                            DiffRange::Commit(id) => (None, id.clone()),
                            DiffRange::Tree(_) => return,
                        };
                        v.open_archive(
                            target.clone(),
                            crate::ui::archive::Source::Comparison {
                                base,
                                tip,
                                labels: labels.clone(),
                                files: files.clone(),
                            },
                            w,
                            cx,
                        );
                    })),
                )
            })
            .when(!matches!(f.range, DiffRange::Commit(_)), |h| {
                if busy || matches!(f.patch, Some(Patch::Error(_))) {
                    return h.child(
                        div()
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.4)
                            .child(icon(Icon::Maximize, t.muted)),
                    );
                }
                h.child(
                    icon_button(
                        "expand-compare",
                        Icon::Maximize,
                        tr!(SETTINGS_FULLSCREEN_FULL_FILE),
                    )
                    .size(px(22.))
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, w, cx| v.expand_compare_file(w, cx))),
                )
            });
        let patch: AnyElement = match &f.patch {
            Some(Patch::Image(req)) => self.image_preview(req, true, cx),
            Some(Patch::Text(diff)) => {
                // While the next range is loading, label the content actually on screen.
                let labels = match &f.range {
                    DiffRange::Between(a, b) => (&a[..8], &b[..8]),
                    DiffRange::Commit(id) => (tr!(IMAGE_DIFF_BEFORE), &id[..8]),
                    DiffRange::Tree(id) => (&id[..8], tr!(SETTINGS_WORKING_TREE)),
                };
                diff.render(self, "branch-preview-lines", code_width, labels, cx)
            }
            Some(Patch::Error(e)) => empty(e.clone()).text_color(rgb(t.error)).into_any_element(),
            _ if c.hint_delay.is_some() => div().into_any_element(),
            _ => empty(tr!(SETTINGS_LOADING_DIFF_ACTION)).into_any_element(),
        };
        panel().child(title).child(patch)
    }

    pub(in crate::ui) fn branch_comparison(
        &self,
        c: &BranchComparison,
        width: Pixels,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = theme();
        let narrow = width < px(925.);
        let body_h = (height - px(181.)).clamp(px(182.), px(840.));
        let (from, to) = match c.scope {
            Scope::Other => (c.pair.other.clone(), c.pair.local.clone()),
            Scope::Local | Scope::Tips => (c.pair.local.clone(), c.pair.other.clone()),
            Scope::Tree => (c.pair.other.clone(), tr!(SETTINGS_WORKING_TREE).to_owned()),
        };
        let title = div()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(dialog_heading(tr!(COMPARE_TITLE)))
            .child(route(from, to))
            .child(div().flex_1())
            .when(c.has_preview(), |bar| {
                bar.child(
                    text_button("compare-back", tr!(COMPARE_BACK), false).on_click(cx.listener(
                        |v, _, w, cx| {
                            v.return_to_pull(w, cx);
                        },
                    )),
                )
            })
            .child(
                icon_button("close-comparison", Icon::Close, tr!(COMMON_CLOSE))
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, w, cx| v.close_overlay(w, cx))),
            );
        let scopes = div()
            .flex()
            .gap(px(6.))
            .items_center()
            .border_b_1()
            .border_color(rgb(t.border))
            .children(
                [Scope::Other, Scope::Local, Scope::Tips, Scope::Tree]
                    .into_iter()
                    .enumerate()
                    .map(|(i, s)| {
                        let active = s == c.scope;
                        let label = c.label(s);
                        div()
                            .id(("compare-scope", i))
                            .role(Role::Button)
                            .tab_index(0)
                            .aria_label(label.clone())
                            .cursor_pointer()
                            .h(px(32.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .text_size(px(12.))
                            .border_b_2()
                            .border_color(rgb(if active { t.brand } else { t.panel }))
                            .text_color(rgb(if active { t.brand_text } else { t.muted }))
                            .when(active, |b| b.font_weight(FontWeight::SEMIBOLD))
                            .map(|b| Control::new(b, true, Tone::choice(active)))
                            .child(label)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(c) = v.comparison_mut() {
                                    c.select(s, None, cx);
                                }
                            }))
                    }),
            );
        let pending = c.hint_delay.is_none() && (c.listing.is_some() || c.reading.is_some());
        let hint = if let Some(f) = c.files.as_ref().filter(|_| c.listing.is_some()) {
            match &f.range {
                DiffRange::Tree(id) => format!("{} → {}", &id[..8], tr!(SETTINGS_WORKING_TREE)),
                DiffRange::Between(a, b) => format!("{} → {}", &a[..8], &b[..8]),
                DiffRange::Commit(id) => id[..8].to_owned(),
            }
        } else if let Some(oid) = &c.commit {
            format!("{} · {}", &oid[..8], tr!(COMPARE_SINGLE_HINT))
        } else {
            c.scope.hint().into()
        };
        let note = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(11.5))
            .text_color(rgb(t.muted))
            .child(
                elide(hint.clone())
                    .id("comparison-hint")
                    .tooltip(tooltip(hint))
                    .flex_1(),
            )
            .when(pending, |b| {
                b.child(div().text_color(rgb(t.link)).child(tr!(COMPARE_LOADING)))
            });
        let commits = c.scope.direction().map(|i| c.commits(i, cx));
        let master = div().flex().gap(px(7.)).min_w_0().min_h_0();
        let body = if let Some(f) = c.files.as_ref().filter(|f| !f.list.is_empty()) {
            let file_width = if narrow {
                if commits.is_some() {
                    (width - px(7.)) * 0.5
                } else {
                    width
                }
            } else {
                width * 0.235
            };
            let files = FilePanel {
                nav: &f.navigator,
                tree: &f.tree,
                files: &f.list,
                busy: c.listing.is_some(),
                branch: true,
            }
            .render(
                file_width,
                tr!(SETTINGS_NO_FILE_DIFFERENCES_BETWEEN_REVISIONS),
                cx,
            )
            .when(pending && c.listing.is_some(), |b| b.opacity(0.78));
            let code_width = if narrow {
                width
            } else if commits.is_some() {
                width - file_width - width * 0.265 - px(14.)
            } else {
                width - file_width - px(7.)
            };
            let diff = self
                .branch_patch(c, f, code_width - px(2.), cx)
                .when(pending && f.patch.is_some(), |b| b.opacity(0.78));
            if narrow {
                master
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .gap(px(7.))
                            .h(body_h * 0.44)
                            .children(commits.map(|p| p.flex_1()))
                            .child(files.flex_1()),
                    )
                    .child(diff.flex_1())
            } else {
                master
                    .children(commits.map(|p| p.w(width * 0.265)))
                    .child(files.w(width * 0.235))
                    .child(diff.flex_1())
            }
        } else {
            let message = if let Some(e) = &c.error {
                e.clone()
            } else if c.listing.is_some() {
                tr!(SETTINGS_COMPARING_FILE_CHANGES_ACTION).into()
            } else if c.scope == Scope::Tree {
                tr!(SETTINGS_NO_DIFFERENCES_WORKING_TREE).into()
            } else {
                tr!(SETTINGS_NO_FILE_DIFFERENCES_BETWEEN_REVISIONS).into()
            };
            let placeholder = panel().flex_1().child(empty(message));
            if narrow {
                master
                    .flex_col()
                    .children(commits.map(|p| p.h(body_h * 0.44)))
                    .child(placeholder)
            } else {
                master
                    .children(commits.map(|p| p.w(width * 0.265)))
                    .child(placeholder)
            }
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(12.))
            .child(title)
            .child(scopes)
            .child(note)
            .child(body.h(body_h))
    }
}
