//! Display rows for the in-place editor. Gaps exist only in the layout,
//! never in the editable text, clipboard, undo stack or saved contents.
use super::*;
use gpui::Entity;
use similar::{Algorithm, DiffTag, capture_diff_slices_deadline};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
struct Line {
    row: usize,
    changed: bool,
}

#[derive(Default)]
pub(in crate::ui) struct Alignment {
    left: Vec<Line>,
    right: Vec<Line>,
    // The unified view maps working lines to display rows separately.
    // Red rows refer to immutable source line numbers, never byte offsets
    // in the editor. Selection, IME and undo all use only working text.
    unified: Vec<Line>,
    deletions: Vec<(usize, usize)>,
    unified_rows: usize,
    rows: usize,
    pub(in crate::ui) changes: Vec<usize>,
    pub(in crate::ui) added: usize,
    pub(in crate::ui) removed: usize,
    pub(in crate::ui) paused: bool,
}

fn lines(s: &str) -> Option<Vec<&str>> {
    if s.len() > githalo::project_files::MAX_PREVIEW_BYTES {
        return None;
    }
    let mut result = Vec::new();
    for line in s.split_inclusive('\n') {
        if result.len() >= 50_000 || line.len() > 8193 {
            return None;
        }
        result.push(line);
    }
    Some(result)
}

impl Alignment {
    pub(in crate::ui) fn paused() -> Self {
        Self {
            paused: true,
            ..Self::default()
        }
    }
    pub(in crate::ui) fn compare(index: &str, work: &str) -> Self {
        let (Some(old), Some(new)) = (lines(index), lines(work)) else {
            return Self::paused();
        };
        let deadline = Instant::now() + Duration::from_millis(65);
        let ops = capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(deadline));
        if Instant::now() >= deadline {
            return Self::paused();
        }
        let mut a = Self::default();
        for op in ops {
            let (tag, l, r) = op.as_tag_tuple();
            let changed = tag != DiffTag::Equal;
            if changed {
                a.changes.push(r.start + 1);
                a.added += r.len();
                a.removed += l.len();
            }
            if changed {
                let start = a.unified_rows;
                a.deletions
                    .extend(l.clone().enumerate().map(|(i, line)| (start + i, line)));
                a.unified_rows += l.len();
            }
            a.unified.extend((0..r.len()).map(|i| Line {
                row: a.unified_rows + i,
                changed,
            }));
            a.unified_rows += r.len();
            let start = a.rows;
            a.rows += l.len().max(r.len());
            a.left.extend((0..l.len()).map(|i| Line {
                row: start + i,
                changed,
            }));
            a.right.extend((0..r.len()).map(|i| Line {
                row: start + i,
                changed,
            }));
        }
        // There is a caret position after the final newline, but it isn't
        // another inserted line. Include line endings in the comparison.
        if index.is_empty() || index.ends_with('\n') {
            a.left.push(Line {
                row: a.rows,
                changed: false,
            });
        }
        if work.is_empty() || work.ends_with('\n') {
            a.unified.push(Line {
                row: a.unified_rows,
                changed: false,
            });
            a.unified_rows += 1;
            a.right.push(Line {
                row: a.rows,
                changed: false,
            });
        }
        a.rows += usize::from(
            index.is_empty() || work.is_empty() || index.ends_with('\n') || work.ends_with('\n'),
        );
        a
    }
}

pub(in crate::ui) struct ComparePane {
    map: Arc<Alignment>,
    left: bool,
    index: Option<Entity<CodeEditor>>,
    scroll: Rc<Cell<Pixels>>,
}

impl ComparePane {
    pub(in crate::ui) fn pair(map: Arc<Alignment>) -> (Self, Self) {
        let scroll = Rc::new(Cell::new(px(0.)));
        let pane = |left| Self {
            map: map.clone(),
            left,
            index: None,
            scroll: scroll.clone(),
        };
        (pane(true), pane(false))
    }
    pub(in crate::ui) fn unified(mut self, index: Entity<CodeEditor>) -> Self {
        self.index = Some(index);
        self
    }
    pub(super) fn is_unified(&self) -> bool {
        self.index.is_some()
    }
    pub(super) fn added_line(&self, i: usize) -> bool {
        self.is_unified() && self.lines().get(i).is_some_and(|line| line.changed)
    }
    fn rows(&self) -> usize {
        if self.is_unified() {
            self.map.unified_rows
        } else {
            self.map.rows
        }
    }
    fn lines(&self) -> &[Line] {
        if self.is_unified() {
            &self.map.unified
        } else if self.left {
            &self.map.left
        } else {
            &self.map.right
        }
    }
    fn row(&self, i: usize) -> usize {
        let lines = self.lines();
        lines
            .get(i)
            .map(|l| l.row)
            .unwrap_or_else(|| self.rows() + i.saturating_sub(lines.len()))
    }
    pub(super) fn height(&self, count: usize) -> Pixels {
        px(TOP_PADDING
            + (self.rows().max(self.row(count.saturating_sub(1)) + 1) + 2) as f32
                * line_height_px())
    }
    pub(super) fn visible(&self, top: Pixels, bottom: Pixels, count: usize) -> (usize, usize) {
        let index = |y: Pixels| {
            let row = ((f32::from(y) - TOP_PADDING).max(0.) / line_height_px()).floor() as usize;
            if row >= self.rows() {
                self.lines().len() + (row - self.rows())
            } else {
                self.lines().partition_point(|l| l.row < row)
            }
        };
        (
            index(top).saturating_sub(1).min(count),
            (index(bottom) + 1).min(count),
        )
    }
    pub(super) fn deletion_at(&self, y: Pixels) -> bool {
        if !self.is_unified() || y < px(TOP_PADDING) {
            return false;
        }
        let row = ((f32::from(y) - TOP_PADDING) / line_height_px()).floor() as usize;
        self.map
            .deletions
            .binary_search_by_key(&row, |&(row, _)| row)
            .is_ok()
    }

    pub(super) fn removed_rows(
        &self,
        top: Pixels,
        bottom: Pixels,
        window: &Window,
        cx: &App,
    ) -> Vec<RemovedRow> {
        let Some(source) = &self.index else {
            return Vec::new();
        };
        let lines = &self.map.deletions;
        let y = |row: usize| px(TOP_PADDING + row as f32 * line_height_px());
        let start = lines.partition_point(|&(row, _)| y(row) < top);
        let end = lines.partition_point(|&(row, _)| y(row) < bottom);
        let editor = source.read(cx);
        let style = window.text_style();
        let font = style.font();
        let size = style.font_size.to_pixels(window.rem_size());
        lines[start..end]
            .iter()
            .filter_map(|&(row, index)| {
                let range = editor.line_byte_range(index);
                let text = clamp_shaped_line(&editor.text[range.clone()]);
                let runs = editor.build_line_runs(index, text, range.start, false, &font);
                let code = window
                    .text_system()
                    .shape_text(SharedString::new(text), size, &runs, None, None)
                    .ok()?
                    .pop()?;
                Some(RemovedRow {
                    top: y(row),
                    number: index + 1,
                    code,
                })
            })
            .collect()
    }

    pub(super) fn scroll(&self) -> Pixels {
        self.scroll.get()
    }
    pub(super) fn publish(&self, y: Pixels) -> bool {
        self.scroll.replace(y) != y
    }
    pub(super) fn paint(&self, layout: &EditorLayout, window: &mut Window) {
        if self.map.paused {
            return;
        }
        let t = theme();
        let bounds = layout.bounds;
        let color = if self.left {
            t.diff_removed_bg
        } else {
            t.diff_added_bg
        };
        let mark = if self.left {
            t.diff_removed_border
        } else {
            t.diff_added_border
        };
        let line_h = px(line_height_px());
        let mut prev = bounds.top();
        for line in &layout.visible_lines {
            let y = bounds.top() + line.top - layout.scroll_y;
            let prev_visible = prev.max(bounds.top());
            let next_visible = y.min(bounds.bottom());
            if next_visible > prev_visible + px(0.5) {
                window.paint_quad(fill(
                    Bounds::new(
                        point(bounds.left(), prev_visible),
                        size(bounds.size.width, next_visible - prev_visible),
                    ),
                    rgb(t.diff_empty_bg),
                ));
            }
            prev = y + line_h;
            if self.lines().get(line.line_idx).is_some_and(|l| l.changed) {
                window.paint_quad(fill(
                    Bounds::new(point(bounds.left(), y), size(bounds.size.width, line_h)),
                    rgb(color),
                ));
                window.paint_quad(fill(
                    Bounds::new(point(bounds.left(), y), size(px(3.), line_h)),
                    rgb(mark),
                ));
            }
        }
    }
}

pub(super) struct RemovedRow {
    top: Pixels,
    number: usize,
    pub(super) code: WrappedLine,
}

impl RemovedRow {
    pub(super) fn paint(&self, layout: &EditorLayout, window: &mut Window, cx: &mut App) {
        let t = theme();
        let bounds = layout.bounds;
        let y = bounds.top() + self.top - layout.scroll_y;
        let height = px(line_height_px());
        if y + height <= bounds.top() || y >= bounds.bottom() {
            return;
        }
        window.paint_quad(fill(
            Bounds::new(point(bounds.left(), y), size(bounds.size.width, height)),
            rgb(t.diff_removed_bg),
        ));
        window.paint_quad(fill(
            Bounds::new(point(bounds.left(), y), size(px(3.), height)),
            rgb(t.diff_removed_border),
        ));
        let label = format!("−{}", self.number);
        let runs = [TextRun {
            len: label.len(),
            font: window.text_style().font(),
            color: rgb(t.diff_removed_fg).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let num = window.text_system().shape_line(
            SharedString::new(label),
            px(code_style::diff_gutter_font_size_px()),
            &runs,
            None,
        );
        let _ = num.paint(
            point(
                bounds.left() + layout.gutter_width - px(8.) - num.width(),
                y + px(1.),
            ),
            height,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        window.with_content_mask(
            Some(ContentMask {
                bounds: layout.code_bounds,
            }),
            |window| {
                let pos = point(layout.code_bounds.left() - layout.scroll_x, y);
                let _ = self
                    .code
                    .paint(pos, height, TextAlign::Left, None, window, cx);
            },
        );
    }
}

impl CodeEditor {
    pub(in crate::ui) fn set_comparison(
        &mut self,
        pane: Option<ComparePane>,
        cx: &mut Context<Self>,
    ) {
        // Preserve the current screen position of a visible working caret
        // across a layout change, otherwise keep the first readable line.
        let caret = self.line_index_at(self.caret);
        let top = self.layout.as_ref().and_then(|layout| {
            let lines = &layout.visible_lines;
            lines
                .iter()
                .find(|r| {
                    r.line_idx == caret
                        && r.top >= self.scroll_y
                        && r.top < self.scroll_y + layout.bounds.size.height
                })
                .or_else(|| lines.iter().find(|r| r.top >= self.scroll_y))
                .map(|r| r.line_idx)
        });
        let first = self.comparison.is_none();
        let old = top.map(|i| self.line_top(i));
        self.comparison = pane;
        if !first
            && let Some(i) = top
            && let Some(y) = old
        {
            self.scroll_y = (self.scroll_y + self.line_top(i) - y).max(px(0.));
        }
        if let Some(p) = &self.comparison
            && !p.left
        {
            p.publish(self.scroll_y);
        }
        self.layout = None;
        self.wrap_cache = None;
        cx.notify();
    }

    pub(in crate::ui) fn compare_goto(
        &mut self,
        line: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.goto_line(line, window, cx);
        let i = self.line_index_at(self.caret);
        let padding = self
            .layout
            .as_ref()
            .map_or(px(line_height_px() * 4.), |l| l.bounds.size.height * 0.35);
        self.scroll_y = (self.line_top(i) - padding).max(px(0.));
        self.follow_caret = true;
        if let Some(p) = &self.comparison {
            p.publish(self.scroll_y);
        }
    }

    pub(super) fn aligned_top(&self, i: usize) -> Option<Pixels> {
        self.comparison
            .as_ref()
            .map(|p| px(TOP_PADDING + p.row(i) as f32 * line_height_px()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unified_rows_exclude_deleted_lines_from_editable_offsets() {
        let a = Alignment::compare("a\nb\nc\nd\n", "a\nB\nd\n");
        assert_eq!(a.deletions, [(1, 1), (2, 2)]);
        assert_eq!(
            a.unified.iter().map(|l| l.row).collect::<Vec<_>>(),
            [0, 3, 4, 5]
        );
        assert_eq!(a.unified_rows, 6);
        assert_eq!(a.right[1].row, 1);
        assert_eq!(a.changes, [2]);
        let removed = Alignment::compare("old\nold 2\n", "");
        assert_eq!(removed.unified[0].row, 2);
        assert_eq!(removed.deletions.len(), 2);
        let added = Alignment::compare("", "中文\n");
        assert!(added.deletions.is_empty());
        assert!(added.unified[0].changed);
    }

    #[test]
    fn split_rows_map_insertions_deletions_and_terminal_newlines() {
        let a = Alignment::compare("a\nold\nold2\nz\n", "a\nnew\nz\n");
        assert_eq!((a.removed, a.added), (2, 1));
        assert_eq!(a.left[3].row, a.right[2].row);
        assert_eq!(a.changes, [2]);
        assert!(a.right[1].changed);
        assert!(!a.left[3].changed);
        let a = Alignment::compare("", "新\n文\n");
        assert_eq!((a.removed, a.added), (0, 2));
        assert_eq!(a.left[0].row, 2);
        assert_eq!(Alignment::compare("a\n", "a").changes, [1]);
        assert!(Alignment::compare("a", "a").changes.is_empty());
    }

    #[test]
    fn large_documents_jump_by_index_and_extreme_inputs_pause() {
        let text = "text\n".repeat(15_000);
        let alignment = Alignment::compare(&text, &format!("title\n{text}"));
        assert!(!alignment.paused);
        let (left, right) = ComparePane::pair(Arc::new(alignment));
        assert_eq!(left.row(12_000), right.row(12_001));
        let (start, end) = right.visible(px(190_000.), px(190_500.), 15_002);
        assert!(start > 1000 && end - start < 80);
        assert!(Alignment::compare("", &"x".repeat(9000)).paused);
        assert!(Alignment::compare("", &"\n".repeat(55_000)).paused);
    }
}
