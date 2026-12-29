use super::*;
use crate::ui::admin::{compare_diff_list, comparison_path_parts};
use crate::ui::file_icons::{file_type_icon, folder_type_icon};
use crate::ui::history::{code_font, mono_font};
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

type HeaderAction = Rc<dyn Fn(&mut DesktopView, &mut Context<DesktopView>)>;
type GroupedAction = Rc<dyn Fn(&mut DesktopView, bool, &mut Context<DesktopView>)>;

pub(in crate::ui) struct CompareFileHeaderActions {
    pub(in crate::ui) id_prefix: &'static str,
    pub(in crate::ui) file_count: usize,
    pub(in crate::ui) busy: bool,
    pub(in crate::ui) on_expand_all: HeaderAction,
    pub(in crate::ui) on_collapse_all: HeaderAction,
    pub(in crate::ui) on_set_grouped: GroupedAction,
}

pub(in crate::ui) fn compare_file_header(
    tree: &CompareFileTree,
    actions: CompareFileHeaderActions,
    cx: &mut Context<DesktopView>,
) -> Div {
    let t = theme();
    let prefix = actions.id_prefix;
    let grouped = tree.is_grouped();
    let has_dirs = tree.has_directories();
    let can_expand = !actions.busy && tree.can_expand_all();
    let can_collapse = !actions.busy && tree.can_collapse_all();
    let on_expand = actions.on_expand_all;
    let on_collapse = actions.on_collapse_all;
    let on_group = actions.on_set_grouped.clone();
    let on_flat = actions.on_set_grouped;

    header()
        .px(px(7.))
        .gap(px(4.))
        .child(icon(Icon::Folder, t.muted))
        .child(elide(tr!(COMMON_CHANGED_FILES)).min_w_0())
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(t.subtle))
                .child(actions.file_count.to_string()),
        )
        .child(div().flex_1().min_w_0())
        .when(grouped && has_dirs, |bar| {
            bar.child(
                icon_button((prefix, 1usize), Icon::ExpandAll, tr!(COMMIT_EXPAND_ALL))
                    .size(px(20.))
                    .when(!can_expand, |b| b.opacity(0.35))
                    .when(can_expand, |b| {
                        b.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                            on_expand(v, cx);
                        }))
                    }),
            )
            .child(
                icon_button(
                    (prefix, 2usize),
                    Icon::CollapseAll,
                    tr!(COMMIT_COLLAPSE_ALL_DIRECTORIES),
                )
                .size(px(20.))
                .when(!can_collapse, |b| b.opacity(0.35))
                .when(can_collapse, |b| {
                    b.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                        on_collapse(v, cx);
                    }))
                }),
            )
        })
        .when(has_dirs, |bar| {
            bar.child(
                diff_toggle_group()
                    .child(
                        diff_toggle_option((prefix, 3usize), grouped, !actions.busy)
                            .h(px(20.))
                            .px(px(4.))
                            .aria_label(tr!(SIDEBAR_VIEW_FOLDERS))
                            .tooltip(tooltip(tr!(SIDEBAR_VIEW_FOLDERS).to_owned()))
                            .child(icon(
                                Icon::FolderHierarchy,
                                if grouped { t.brand_text } else { t.subtle },
                            ))
                            .when(!actions.busy, |b| {
                                b.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                                    on_group(v, true, cx);
                                }))
                            }),
                    )
                    .child(
                        diff_toggle_option((prefix, 4usize), !grouped, !actions.busy)
                            .h(px(20.))
                            .px(px(4.))
                            .aria_label(tr!(SIDEBAR_VIEW_FLAT))
                            .tooltip(tooltip(tr!(SIDEBAR_VIEW_FLAT).to_owned()))
                            .child(icon(
                                Icon::FlatList,
                                if !grouped { t.brand_text } else { t.subtle },
                            ))
                            .when(!actions.busy, |b| {
                                b.cursor_pointer().on_click(cx.listener(move |v, _, _, cx| {
                                    on_flat(v, false, cx);
                                }))
                            }),
                    ),
            )
        })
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
) -> gpui::Stateful<Div> {
    let t = theme();
    let indent = 6. + 14. * depth.min(10) as f32;
    div()
        .id(id)
        .role(Role::TreeItem)
        .aria_label(label.to_owned())
        .aria_level(depth + 1)
        .aria_expanded(expanded)
        .tooltip(shared_tooltip(SharedString::from(path.to_owned())))
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .h(px(row_height))
        .pl(px(indent))
        .pr(px(6.))
        .gap(px(5.))
        .cursor_pointer()
        .when(rounded_row, |r| r.rounded(px(4.)))
        .when(!rounded_row, |r| r.border_l_2().border_color(rgb(t.panel)))
        .hover(move |s| s.bg(rgb(t.hover)))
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
                .text_color(rgb(t.text)),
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
        .cursor_pointer()
        .when(rounded_row, |r| {
            r.rounded(px(4.))
                .when(selected, |r| r.bg(rgb(t.active)))
                .hover(move |s| s.bg(rgb(if selected { t.active } else { t.hover })))
        })
        .when(!rounded_row, |r| {
            r.border_l_2()
                .border_color(rgb(if selected { t.brand } else { t.panel }))
                .when(selected, |b| b.bg(rgb(t.active)))
                .when(!selected, |b| b.hover(move |s| s.bg(rgb(t.hover))))
        });

    let content = if grouped {
        let indent = 6. + 14. * depth.min(10) as f32;
        let name = compare_file_label(file);
        base.aria_level(depth + 1)
            .aria_label(name.clone())
            .pl(px(indent))
            .gap(px(5.))
            .when(has_directories, |r| r.child(optional_icon(None, t.subtle)))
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
                    .when(!directory.is_empty(), |r| {
                        r.child(
                            elide(directory.to_owned())
                                .text_ellipsis_middle()
                                .text_color(rgb(t.muted)),
                        )
                    })
                    .child(
                        elide(name.to_owned())
                            .flex_shrink_0()
                            .max_w_full()
                            .text_ellipsis_middle()
                            .text_color(rgb(t.text)),
                    ),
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

fn panel() -> Div {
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
fn row(id: &'static str, index: usize, selected: bool) -> gpui::Stateful<Div> {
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
        .when(!selected, |b| b.hover(|s| s.bg(rgb(t.hover))))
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
                    icon_button(id, glyph, label)
                        .size(px(22.))
                        .when(!enabled || pending, |b| b.opacity(0.4))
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

    fn file_panel(&self, f: &Files, cx: &mut Context<DesktopView>) -> Div {
        let list = f.list.clone();
        let rows = f.tree.rows_arc();
        let grouped = f.tree.is_grouped();
        let has_dirs = f.tree.has_directories();
        let selected = f.selected;
        let weak = cx.weak_entity();
        let busy = self.listing.is_some();
        let header_bar = compare_file_header(
            &f.tree,
            CompareFileHeaderActions {
                id_prefix: "branch-compare-files-header",
                file_count: list.len(),
                busy,
                on_expand_all: Rc::new(|v, cx| {
                    if let Some(c) = v.comparison_mut() {
                        c.expand_all_file_dirs(cx);
                    }
                }),
                on_collapse_all: Rc::new(|v, cx| {
                    if let Some(c) = v.comparison_mut() {
                        c.collapse_all_file_dirs(cx);
                    }
                }),
                on_set_grouped: Rc::new(|v, grouped, cx| {
                    if let Some(c) = v.comparison_mut() {
                        c.set_files_grouped(grouped, cx);
                    }
                }),
            },
            cx,
        );
        let row_count = rows.len();
        panel().child(header_bar).child(
            with_vertical_scrollbar(
                uniform_list("branch-compare-files", row_count, move |range, w, _| {
                    let Some(entity) = weak.upgrade() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| match rows.get(i)? {
                            CompareFileRow::Directory {
                                path,
                                label,
                                depth,
                                expanded,
                                file_count,
                            } => {
                                let dir_path = path.clone();
                                Some(
                                    compare_dir_row(
                                        ("branch-compare-dir", i),
                                        path,
                                        label,
                                        *depth,
                                        *expanded,
                                        *file_count,
                                        28.,
                                        false,
                                    )
                                    .when(!busy, |b| {
                                        b.on_click(w.listener_for(&entity, move |v, _, _, cx| {
                                            if let Some(c) = v.comparison_mut() {
                                                c.toggle_file_dir(&dir_path, cx);
                                            }
                                        }))
                                    })
                                    .into_any_element(),
                                )
                            }
                            CompareFileRow::File {
                                source_index,
                                depth,
                            } => {
                                let source_index = *source_index;
                                let file = list.get(source_index)?;
                                Some(
                                    compare_tree_file_row(
                                        ("branch-compare-file", source_index),
                                        file,
                                        *depth,
                                        grouped,
                                        has_dirs,
                                        source_index == selected,
                                        28.,
                                        false,
                                    )
                                    .when(!busy, |b| {
                                        b.on_click(w.listener_for(&entity, move |v, _, _, cx| {
                                            let ignore = v.diff_ignore_whitespace;
                                            if let Some(c) = v.comparison_mut() {
                                                c.select_file(source_index, ignore, cx);
                                            }
                                        }))
                                    })
                                    .into_any_element(),
                                )
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&f.scroll)
                .flex_1()
                .min_h_0()
                .min_w_0()
                .h_full(),
                &f.scroll,
                &f.files_scrollbar,
                "branch-compare-files-scrollbar",
            )
            .id("branch-compare-files-container")
            .role(if grouped { Role::Tree } else { Role::List })
            .aria_label(tr!(COMMON_CHANGED_FILES)),
        )
    }
}

impl DesktopView {
    fn branch_patch(&self, c: &BranchComparison, f: &Files, cx: &mut Context<Self>) -> Div {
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
            .when(!busy && !matches!(f.range, DiffRange::Commit(_)), |h| {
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
            Some(Patch::Image(req)) if !busy => self.image_preview(req, true, cx),
            Some(Patch::Lines(lines)) if !lines.is_empty() => div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .font_family(code_font())
                .text_size(px(githalo::code_style::font_size_px()))
                .line_height(px(githalo::code_style::row_height_px()))
                .child(compare_diff_list(
                    lines.clone(),
                    &f.diff_scroll,
                    &f.diff_scrollbar,
                ))
                .into_any_element(),
            Some(Patch::Lines(_)) => empty(tr!(COMMON_NO_TEXT_DIFF_FILE)).into_any_element(),
            Some(Patch::Error(e)) => empty(e.clone()).text_color(rgb(t.error)).into_any_element(),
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
                            .hover(|b| b.bg(rgb(t.hover)))
                            .child(label)
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if let Some(c) = v.comparison_mut() {
                                    c.select(s, None, cx);
                                }
                            }))
                    }),
            );
        let pending = c.listing.is_some() || c.reading.is_some();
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
            let files = c
                .file_panel(f, cx)
                .when(c.listing.is_some(), |b| b.opacity(0.58));
            let diff = self
                .branch_patch(c, f, cx)
                .when(pending && f.patch.is_some(), |b| b.opacity(0.58));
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
