//! Table widths and the mapping between Markdown blocks and virtual list items
//! are prepared with the document. No text measurement or Git access is needed.
use super::*;
use std::{cell::RefCell, collections::HashMap};

// Bound the amount of rich text shaped in one cell. Only exceptionally long
// cells need continuation items. They keep their text, styles and link targets.
const CELL_BYTES: usize = 4096;
const MAX_ROWS_PER_ITEM: usize = 8;

#[derive(Default)]
pub(super) struct PreviewRows {
    starts: Vec<usize>,
    pub height_hint: Option<gpui::Pixels>,
    pub items: Vec<Item>,
    tables: HashMap<usize, Columns>,
}

pub(super) struct Item {
    pub block: usize,
    rows: Range<usize>,
    offset: usize,
}

struct Columns {
    widths: Vec<f32>,
    total: f32,
}

// Each mounted slice uses its own element ID but shares the table's horizontal
// scroll offset. The offset survives vertical scrolling and editor refreshes.
pub(super) type Scrolls = Rc<RefCell<HashMap<usize, ScrollHandle>>>;

impl PreviewRows {
    pub fn new(doc: &MarkdownDocument) -> Self {
        let mut plan = Self::default();
        for (block, data) in doc.blocks.iter().enumerate() {
            let first = plan.items.len();
            plan.starts.push(first);
            if let MarkdownBlock::Table {
                alignments,
                headers,
                rows,
                ..
            } = data
            {
                // The parser normalizes alignments to the full capped column count.
                let cols = alignments.len();
                let mut widths = vec![88.0_f32; cols];
                let batch = (markdown::MAX_TABLE_COLS / cols.max(1)).clamp(1, MAX_ROWS_PER_ITEM);
                let all = std::iter::once(headers)
                    .filter(|h| !h.is_empty())
                    .chain(rows);
                for (index, row) in all.enumerate() {
                    let header = index == 0 && !headers.is_empty();
                    let mut longest = 0;
                    for (width, cell) in widths.iter_mut().zip(row) {
                        longest = longest.max(cell.text.len());
                        // The estimate saturates after 32 ASCII or 16 CJK characters.
                        let units = cell
                            .text
                            .trim()
                            .chars()
                            .take(32)
                            .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                            .sum::<usize>();
                        let preferred = if header {
                            units.min(30) as f32 * 8.4 + 24.
                        } else {
                            units.min(32) as f32 * 8. + 22.
                        };
                        *width = width.max(preferred);
                    }
                    if longest <= CELL_BYTES
                        && let Some(prev) = plan.items.last_mut()
                        && prev.block == block
                        && prev.offset == 0
                        && prev.rows.len() < batch
                    {
                        prev.rows.end += 1;
                    } else {
                        for offset in (0..longest.max(1)).step_by(CELL_BYTES) {
                            plan.items.push(Item {
                                block,
                                rows: index..index + 1,
                                offset,
                            });
                        }
                    }
                }
                let total = widths.iter().sum();
                plan.tables.insert(block, Columns { widths, total });
            }
            if plan.items.len() == first {
                plan.items.push(Item {
                    block,
                    rows: 0..0,
                    offset: 0,
                });
            }
        }
        if plan.items.len() > doc.blocks.len() {
            // Unmeasured entries otherwise count as zero, making the scrollbar
            // look almost full even when hundreds of rows are still off screen.
            let rows: usize = plan.items.iter().map(|i| i.rows.len().max(1)).sum();
            plan.height_hint = Some(px(39. * rows as f32 / plan.items.len() as f32));
        }
        plan
    }

    pub fn first(&self, block: usize) -> usize {
        self.starts[block]
    }

    pub fn block(&self, item: usize) -> usize {
        self.items
            .get(item)
            .map_or(self.starts.len().saturating_sub(1), |i| i.block)
    }

    pub fn restore(&self, previous: &Self, top: ListOffset) -> ListOffset {
        if self.items.is_empty() {
            return ListOffset::default();
        }
        let Some(old) = previous.items.get(top.item_ix) else {
            return ListOffset::default();
        };
        let block = old.block.min(self.starts.len() - 1);
        let within = top.item_ix - previous.first(old.block);
        let end = self
            .starts
            .get(block + 1)
            .copied()
            .unwrap_or(self.items.len());
        let item_ix = (self.first(block) + within).min(end - 1);
        let target = &self.items[item_ix];
        let same_row = block == old.block
            && target.rows.start == old.rows.start
            && target.offset == old.offset;
        ListOffset {
            item_ix,
            offset_in_item: if same_row { top.offset_in_item } else { px(0.) },
        }
    }

    pub fn retain_scrolls(&self, scrolls: &Scrolls) {
        scrolls
            .borrow_mut()
            .retain(|ix, _| self.tables.contains_key(ix));
    }
}

fn cell_range(text: &str, offset: usize) -> Range<usize> {
    text.floor_char_boundary(offset)..text.floor_char_boundary(offset + CELL_BYTES)
}

fn cell_frame(width: f32, align: TableAlign, decorated: bool) -> Div {
    // A row-direction flex item takes its unbroken intrinsic width. A column
    // gives text a definite cross-axis width and lets wrapped lines grow the row.
    let cell = div()
        .w(px(width))
        .flex_grow(1.)
        .flex_shrink_0()
        .min_w_0()
        .px(px(12.))
        .flex()
        .flex_col()
        .justify_center()
        .whitespace_normal()
        .overflow_hidden();
    // GPUI offsets glyphs but not link hit regions or inline backgrounds when
    // aligning wrapped lines. Align the rich text box itself in those cells.
    let (cell, alignment) = match align {
        TableAlign::Left => (cell.items_start(), TextAlign::Left),
        TableAlign::Center => (cell.items_center(), TextAlign::Center),
        TableAlign::Right => (cell.items_end(), TextAlign::Right),
    };
    cell.text_align(if decorated {
        TextAlign::Left
    } else {
        alignment
    })
}

pub(super) fn render(
    ix: usize,
    alignments: &[TableAlign],
    headers: &[RichText],
    rows: &[Vec<RichText>],
    truncated_rows: usize,
    rctx: &BlockRenderContext,
) -> AnyElement {
    let item = &rctx.layout.items[ix];
    let block = item.block;
    let columns = &rctx.layout.tables[&block];
    if columns.widths.is_empty() || item.rows.is_empty() {
        return div().into_any_element();
    }
    let t = theme();
    let first = ix == rctx.layout.first(block);
    let last = rctx
        .layout
        .items
        .get(ix + 1)
        .is_none_or(|next| next.block != block);
    let scroll = rctx
        .table_scrolls
        .borrow_mut()
        .entry(block)
        .or_default()
        .clone();
    let header_count = usize::from(!headers.is_empty());
    let content = div()
        .w_full()
        .min_w(px(columns.total))
        .flex()
        .flex_col()
        .children(item.rows.clone().map(|index| {
            let header = index < header_count;
            let row = if header {
                headers
            } else {
                &rows[index - header_count]
            };
            let bg = if header {
                t.md_table_header_bg
            } else if (index - header_count) % 2 == 1 {
                t.md_table_stripe_bg
            } else {
                t.panel
            };
            let continued = item.offset != 0;
            let continues = rctx.layout.items.get(ix + 1).is_some_and(|next| {
                next.block == block && next.offset != 0 && next.rows.start == index
            });
            div()
                .w_full()
                .flex()
                .bg(rgb(bg))
                .when(index > 0 && !continued, |r| {
                    r.border_t_1().border_color(rgb(if index == header_count {
                        t.border_strong
                    } else {
                        t.border
                    }))
                })
                .children(columns.widths.iter().enumerate().map(|(col, &width)| {
                    let text = row.get(col);
                    let decorated = text.is_some_and(|text| !text.spans.is_empty());
                    let cell = cell_frame(width, alignments[col], decorated)
                        .when(!continued, |d| d.pt(px(if header { 8. } else { 7. })))
                        .when(!continues, |d| d.pb(px(if header { 8. } else { 7. })))
                        .when(col > 0, |d| d.border_l_1().border_color(rgb(t.border)))
                        .text_color(rgb(t.text))
                        .when(header, |d| {
                            d.text_size(rems(0.84)).font_weight(FontWeight::SEMIBOLD)
                        })
                        .when(!header, |d| d.text_size(rems(0.85)).line_height(rems(1.48)));
                    let Some(text) = text else {
                        return cell;
                    };
                    let range = cell_range(&text.text, item.offset);
                    if range.is_empty() {
                        return cell;
                    }
                    let key = (index - item.rows.start) * markdown::MAX_TABLE_COLS + col;
                    cell.child(render_rich_slice(
                        ("md-cell", key),
                        text,
                        range,
                        rctx.weak.clone(),
                    ))
                }))
        }));
    div()
        .w_full()
        .border_x_1()
        .border_color(rgb(t.border))
        .bg(rgb(t.panel))
        .overflow_hidden()
        .when(first, |d| d.rounded_t(px(8.)).border_t_1())
        .when(last, |d| d.rounded_b(px(8.)).border_b_1().mb(px(14.)))
        .child(
            div()
                .id(("md-table-scroll", ix))
                .w_full()
                .overflow_x_scroll()
                .restrict_scroll_to_axis()
                .track_scroll(&scroll)
                .child(content),
        )
        .when(last && truncated_rows > 0, |d| {
            d.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .border_t_1()
                    .border_color(rgb(t.border))
                    .bg(rgb(t.md_table_header_bg))
                    .text_size(px(11.5))
                    .text_color(rgb(t.subtle))
                    .child(tr_format!(
                        MarkdownPreviewMoreRowsOmittedSwitchSourceInspect,
                        truncated_rows
                    )),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_alignment_wraps_in_a_bounded_cell() {
        for align in [TableAlign::Left, TableAlign::Center, TableAlign::Right] {
            for decorated in [false, true] {
                let mut cell = cell_frame(278., align, decorated);
                let style = cell.style();
                assert_eq!(style.flex_direction, Some(gpui::FlexDirection::Column));
                assert_eq!(style.text.white_space, Some(gpui::WhiteSpace::Normal));
                assert_eq!(style.overflow.x, Some(gpui::Overflow::Hidden));
                assert_eq!(style.flex_shrink, Some(0.));
                if decorated {
                    assert_eq!(style.text.text_align, Some(TextAlign::Left));
                }
            }
        }
    }

    #[test]
    fn wide_table_uses_one_width_plan_and_bounded_batches() {
        let n = markdown::MAX_TABLE_COLS;
        let header = "|x".repeat(n);
        let divider = "|---".repeat(n);
        let body = format!("{header}|\n").repeat(markdown::MAX_TABLE_ROWS - 1);
        let long = "长".repeat(40);
        let doc = markdown::parse_markdown(
            &format!("{header}|\n{divider}|\n{body}|{long}|last|\n|ignored|\n\n## Tail"),
            true,
        );
        let MarkdownBlock::Table { truncated_rows, .. } = &doc.blocks[0] else {
            panic!("expected table");
        };
        assert_eq!(*truncated_rows, 1);
        let plan = PreviewRows::new(&doc);
        assert_eq!(plan.tables.len(), 1);
        let widths = &plan.tables[&0].widths;
        assert_eq!(widths.len(), n);
        assert_eq!(widths[0], 278.);
        assert_eq!(widths[1], 88.);
        let tail = doc.find_anchor("#tail").unwrap();
        let items = &plan.items[..plan.first(tail)];
        assert_eq!(items.len(), markdown::MAX_TABLE_ROWS + 1);
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item.rows, i..i + 1);
            assert_eq!(plan.block(i), 0);
        }
        assert_eq!(plan.block(plan.first(tail)), tail);
    }

    #[test]
    fn oversized_link_keeps_every_character_and_style_across_utf8_boundaries() {
        let title = "链接🦀".repeat(1100);
        let doc = markdown::parse_markdown(
            &format!(
                "| Changes | Author |\n|---|---|\n| [**{title}**](#details) | Jane |\n| next | row |"
            ),
            true,
        );
        let plan = PreviewRows::new(&doc);
        let MarkdownBlock::Table { rows, .. } = &doc.blocks[0] else {
            panic!("expected table");
        };
        let text = &rows[0][0];
        let mut result = String::new();
        for item in plan.items.iter().filter(|i| i.rows.contains(&1)) {
            assert_eq!(item.rows, 1..2);
            let bytes = cell_range(&text.text, item.offset);
            let mut spans = slice_spans(text, bytes.clone());
            let (range, style) = spans.next().unwrap();
            assert_eq!(range, 0..bytes.len());
            assert!(style.bold && spans.next().is_none());
            assert_eq!(text.links[style.link_idx.unwrap()].url, "#details");
            assert_eq!(
                cell_range(&rows[0][1].text, item.offset).is_empty(),
                item.offset != 0
            );
            result.push_str(&text.text[bytes]);
        }
        assert_eq!(result, title);
        assert_eq!(plan.items.last().unwrap().rows, 2..3);
    }

    #[test]
    fn reparse_preserves_position_and_clamps_removed_slices_before_next_heading() {
        let plan = |n| {
            PreviewRows::new(&markdown::parse_markdown(
                &format!("| A | B |\n|---|---|\n{}\n# Next", "|1|2|\n".repeat(n)),
                true,
            ))
        };
        let old = plan(100);
        let top = ListOffset {
            item_ix: 7,
            offset_in_item: px(123.),
        };
        let restored = old.restore(&old, top);
        assert_eq!(restored.item_ix, top.item_ix);
        assert_eq!(restored.offset_in_item, top.offset_in_item);
        let short = plan(1);
        let clamped = short.restore(&old, top);
        assert_eq!(clamped.item_ix, 0);
        assert_eq!(clamped.offset_in_item, px(0.));
        let next = short.restore(
            &old,
            ListOffset {
                item_ix: old.first(1),
                ..top
            },
        );
        assert_eq!(next.item_ix, short.first(1));
        assert_eq!(PreviewRows::default().restore(&old, top).item_ix, 0);
    }
}
