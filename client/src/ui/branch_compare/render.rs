use super::*;
use crate::ui::admin::compare_diff_list;
use crate::ui::history::{code_font, mono_font};
use crate::ui::overlay::dialog_heading;
use gpui::{AnyElement, FontWeight, Pixels, Role, uniform_list};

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
            .w_full()
            .when(pending, |b| b.opacity(0.6)),
        )
    }

    fn file_panel(&self, f: &Files, cx: &mut Context<DesktopView>) -> Div {
        let t = theme();
        let list = f.list.clone();
        let selected = f.selected;
        let weak = cx.weak_entity();
        let busy = self.listing.is_some();
        panel()
            .child(
                header()
                    .child(icon(Icon::Folder, t.muted))
                    .child(elide(tr!(COMMON_CHANGED_FILES)))
                    .child(
                        div()
                            .text_color(rgb(t.subtle))
                            .child(list.len().to_string()),
                    ),
            )
            .child(
                uniform_list("branch-compare-files", list.len(), move |range, w, _| {
                    let Some(entity) = weak.upgrade() else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            let file = list.get(i)?;
                            let t = theme();
                            let color = match file.status.as_bytes().first() {
                                Some(b'A') => t.success,
                                Some(b'D') => t.error,
                                Some(b'R' | b'C') => t.warning,
                                _ => t.link,
                            };
                            let name = file.path.display().to_string();
                            Some(
                                row("branch-compare-file", i, i == selected)
                                    .h(px(28.))
                                    .tooltip(tooltip(name.clone()))
                                    .child(
                                        elide(name)
                                            .text_ellipsis_middle()
                                            .flex_1()
                                            .text_size(px(12.)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(color))
                                            .child(file.status.clone()),
                                    )
                                    .when(!busy, |b| {
                                        b.on_click(w.listener_for(&entity, move |v, _, _, cx| {
                                            let ignore = v.diff_ignore_whitespace;
                                            if let Some(c) = v.comparison_mut() {
                                                c.select_file(i, ignore, cx);
                                            }
                                        }))
                                    })
                                    .into_any_element(),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&f.scroll)
                .flex_1()
                .min_h_0()
                .w_full(),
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
                .child(compare_diff_list(lines.clone(), &f.diff_scroll))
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
