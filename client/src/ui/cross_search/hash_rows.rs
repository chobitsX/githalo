//! The two headings share a single virtual list with commit rows. An index
//! in the UI includes the headings; selection always addresses a real hit.
use super::*;

fn row_index(index: usize, hashes: usize) -> usize {
    index + 1 + usize::from(index >= hashes)
}

// A partial ID should be recognizable in the result, even if it is at
// the end of the hash. The tooltip and copy action always use the full ID.
fn display_hash<'a>(oid: &str, query: &'a str, width: usize, fragment: bool) -> (String, &'a str) {
    let n = oid.len().min(width);
    let needle = &query[..query.len().min(width)];
    if fragment
        && let Some(index) = oid.find(&query.to_ascii_lowercase())
        && index > 0
    {
        let end = index + query.len();
        let text = if end == oid.len() {
            format!(
                "{}…{}",
                &oid[..4],
                &oid[oid.len() - query.len().min(width)..]
            )
        } else {
            format!("{}…{}…", &oid[..4], &oid[index..index + needle.len()])
        };
        let highlight = if end == oid.len() {
            &query[query.len() - needle.len()..]
        } else {
            needle
        };
        return (text, highlight);
    }
    (oid[..n].to_string(), needle)
}

impl CrossSearch {
    pub(super) fn hash_search(&self) -> bool {
        self.applied.as_ref().is_some_and(|q| q.is_hash())
    }
    pub(super) fn row_for_hit(&self, index: usize) -> usize {
        if self.hash_search() {
            row_index(index, self.results.hash_count)
        } else {
            index
        }
    }
}

impl DesktopView {
    pub(super) fn hash_list(&self, small: bool, cx: &mut Context<Self>) -> Div {
        let s = &self.cross;
        let hashes = s.results.hash_count;
        let messages = s.results.hits.len() - hashes;
        let count = s.results.hits.len() + 1 + usize::from(messages > 0);
        let rows = uniform_list(
            "cross-hash-results",
            count,
            cx.processor(move |view, range: Range<usize>, _, cx| {
                let t = theme();
                let s = &view.cross;
                let Some(q) = s.applied.as_ref() else {
                    return Vec::new();
                };
                let active = s.usable();
                range
                    .filter_map(|row| {
                        let height = rems(if small { 3.95 } else { 3.65 });
                        if row == 0 || row == hashes + 1 {
                            let first = row == 0;
                            let ink = if first { t.brand_text } else { t.muted };
                            let label = if first && s.results.fragment_search {
                                tr!(CROSS_FRAGMENT_HITS)
                            } else if first {
                                tr!(CROSS_HASHES)
                            } else {
                                tr!(CROSS_MESSAGES)
                            };
                            let date = if first {
                                tr!(CROSS_ALL_DATES).to_owned()
                            } else {
                                format!("{} – {}", q.start, q.end)
                            };
                            let n = if first { hashes } else { messages };
                            return Some(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .h(height)
                                    .px(px(12.))
                                    .gap(px(6.))
                                    .border_b_1()
                                    .border_color(rgb(t.border))
                                    .bg(rgb(t.sidebar_bg))
                                    .text_size(rems(0.78))
                                    .text_color(rgb(ink))
                                    .child(icon(
                                        if first {
                                            Icon::Target
                                        } else {
                                            Icon::HistoryClock
                                        },
                                        ink,
                                    ))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                                    .child(
                                        div()
                                            .rounded(px(4.))
                                            .px(px(5.))
                                            .bg(rgb(if first { t.brand_bg } else { t.panel }))
                                            .child(n.to_string()),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        elide(date).text_size(rems(0.70)).text_color(rgb(t.muted)),
                                    )
                                    .into_any_element(),
                            );
                        }
                        let index = row - 1 - usize::from(row > hashes);
                        let hit = s.results.hits.get(index)?;
                        let primary = index < hashes;
                        let repo = view.workspace.repo(hit.target.id);
                        let name =
                            repo.map_or_else(|| tr!(CROSS_MISSING).into(), |r| r.name.clone());
                        let path = s
                            .paths
                            .get(&hit.target.id)
                            .cloned()
                            .unwrap_or_else(|| name.clone());
                        let selected = index == s.selected;
                        let target = hit.target.clone();
                        let oid = hit.oid.clone();
                        let tip = format!(
                            "{}\n{}\n{}\n{}",
                            target.root.display(),
                            oid,
                            hit.subject,
                            hit.body
                        );
                        let (shown, needle) = display_hash(
                            &hit.oid,
                            &q.term,
                            s.oid_width,
                            primary && s.results.fragment_search,
                        );
                        let hash = div()
                            .id(("cross-copy-id", index))
                            .tooltip(tooltip(tr!(SETTINGS_COPY_HASH).to_owned()))
                            .font_family(history::mono_font())
                            .text_color(rgb(t.link))
                            .when(active, |d| {
                                d.cursor_pointer().hover(|h| h.underline()).on_click({
                                    let value = oid.clone();
                                    move |_, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            value.clone(),
                                        ));
                                        cx.stop_propagation();
                                    }
                                })
                            })
                            .child(highlight_subject(&shown, needle));
                        let meta = div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .gap(px(7.))
                            .text_size(rems(0.72))
                            .text_color(rgb(t.muted))
                            .child(hash)
                            .child(elide(hit.author.clone()).flex_1())
                            .child(elide(if small {
                                hit.time[..10].to_owned()
                            } else {
                                hit.time.clone()
                            }));
                        let repo_label = div()
                            .flex()
                            .min_w_0()
                            .gap(px(5.))
                            .items_center()
                            .child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(rgb(if primary { t.brand } else { t.link })),
                            )
                            .child(
                                elide(name)
                                    .text_size(rems(0.76))
                                    .font_weight(FontWeight::SEMIBOLD),
                            );
                        let path = elide(path)
                            .text_ellipsis_middle()
                            .text_color(rgb(t.subtle))
                            .text_size(rems(0.7));
                        let title = div()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(0.81))
                            .child(highlight_subject(&hit.subject, &q.term));
                        let repo = div()
                            .flex()
                            .min_w_0()
                            .overflow_hidden()
                            .when(!small, |r| r.flex_col().w(gpui::relative(0.30)).gap(px(3.)))
                            .when(small, |r| r.items_center().gap(px(8.)))
                            .child(repo_label)
                            .child(path);
                        let content = div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .when(!small, |d| d.flex_1().gap(px(3.)))
                            .child(title)
                            .child(meta);
                        Some(
                            div()
                                .id(("cross-row", index))
                                .w_full()
                                .h(height)
                                .overflow_hidden()
                                .relative()
                                .flex()
                                .px(px(12.))
                                .line_height(rems(1.10))
                                .when(small, |d| d.flex_col().justify_center())
                                .when(!small, |d| d.items_center().gap(px(12.)))
                                .border_b_1()
                                .border_color(rgb(t.border))
                                .tooltip(tooltip(tip))
                                .when(selected, |d| d.bg(rgb(t.active)).child(selection_bar()))
                                .when(active && !selected, |d| d.hover(|h| h.bg(rgb(t.hover))))
                                .when(!active, |d| d.opacity(0.65))
                                .child(repo)
                                .child(content)
                                .when(active, |d| {
                                    d.cursor_pointer().on_click(cx.listener(
                                        move |v, e: &gpui::ClickEvent, w, cx| {
                                            // A completion or a retry may have reshuffled rows since paint.
                                            if !v
                                                .cross
                                                .results
                                                .hits
                                                .get(index)
                                                .is_some_and(|h| h.target == target && h.oid == oid)
                                            {
                                                return;
                                            }
                                            if e.click_count() >= 2 && v.cross.selected == index {
                                                v.locate_hit(w, cx)
                                            } else {
                                                v.select_hit(index, cx)
                                            }
                                        },
                                    ))
                                })
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&s.scroll)
        .flex_1()
        .min_h_0();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragments_show_the_matching_part_of_the_id() {
        let id = "a582decc830676fe63b852583f0c4adf864f3cb1";
        assert_eq!(display_hash(id, "f864f3cb1", 10, true).0, "a582…f864f3cb1");
        assert_eq!(display_hash(id, "76FE63B8", 10, true).0, "a582…76fe63b8…");
        assert_eq!(display_hash(id, "a582dec", 10, false).0, "a582decc83");
    }
    #[test]
    fn navigation_skips_both_headings() {
        assert_eq!(row_index(0, 0), 2);
        assert_eq!(row_index(0, 2), 1);
        assert_eq!(row_index(1, 2), 2);
        assert_eq!(row_index(2, 2), 4);
    }
}
