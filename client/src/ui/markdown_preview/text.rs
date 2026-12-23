//! Reuse the actual shaped glyphs. Only rows painted inside the current
//! viewport participate in hit testing; measuring a list item adds no hits.
use super::*;
use gpui::{
    App, Element, GlobalElementId, InspectorElementId, LayoutId, LineLayout, Pixels, Point,
};
use std::cell::RefCell;

#[derive(Default, Clone)]
pub(super) struct Frame {
    rows: Rc<RefCell<Vec<Row>>>,
    selection: Range<usize>,
    source: std::sync::Weak<TextIndex>,
}

struct Row {
    bounds: Bounds<Pixels>,
    origin: Pixels,
    layout: Arc<LineLayout>,
    base: usize,
    bytes: Range<usize>,
    block: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub inside: bool,
    pub caret: usize,
    pub glyph: usize,
    pub block: usize,
}

impl Frame {
    pub fn new(selection: Range<usize>, source: &Arc<TextIndex>) -> Self {
        Self {
            selection,
            source: Arc::downgrade(source),
            ..Default::default()
        }
    }

    pub fn current(&self, source: &Arc<TextIndex>) -> bool {
        std::ptr::eq(self.source.as_ptr(), Arc::as_ptr(source))
    }

    // Hover needs only a link, never a caret. Plain rows skip glyph searches.
    pub fn link_at(&self, pos: Point<Pixels>, index: &TextIndex) -> Option<usize> {
        if !index.has_links() {
            return None;
        }
        let rows = self.rows.borrow();
        let row = rows.iter().find(|r| r.bounds.contains(&pos))?;
        let range = row.base + row.bytes.start..row.base + row.bytes.end;
        if !index.intersects_link(range) {
            return None;
        }
        let glyph = row.layout.index_for_x(pos.x - row.origin)?;
        index.link_at(row.base + glyph)
    }

    pub fn hit(&self, pos: Point<Pixels>, nearest: bool) -> Option<Hit> {
        let rows = self.rows.borrow();
        let mut best = f32::INFINITY;
        let mut target = None;
        for row in rows.iter() {
            let b = &row.bounds;
            if b.contains(&pos) {
                target = Some(row);
                break;
            }
            let dx = f32::from(pos.x - pos.x.clamp(b.left(), b.right()));
            let dy = f32::from(pos.y - pos.y.clamp(b.top(), b.bottom()));
            // Accept a small horizontal margin as a drag origin, but never
            // expand the clickable area of a nearby link.
            if !nearest && (dy != 0. || dx.abs() > 12.) {
                continue;
            }
            let score = dx * dx + dy * dy;
            if score < best {
                best = score;
                target = Some(row);
            }
        }
        let row = target?;
        let x = pos.x - row.origin;
        let clamp = |i: usize| row.base + i.clamp(row.bytes.start, row.bytes.end);
        Some(Hit {
            inside: row.bounds.contains(&pos),
            caret: clamp(row.layout.closest_index_for_x(x)),
            glyph: clamp(row.layout.index_for_x(x).unwrap_or(row.bytes.end)),
            block: row.block,
        })
    }

    pub fn wrap(&self, text: StyledText, start: usize, block: usize) -> AnyElement {
        Selectable {
            text,
            start,
            block,
            frame: self.clone(),
        }
        .into_any_element()
    }
}

struct Selectable {
    text: StyledText,
    start: usize,
    block: usize,
    frame: Frame,
}

impl IntoElement for Selectable {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Selectable {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text.prepaint(id, inspector, bounds, state, window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        paint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let clip = window.content_mask().bounds;
        if !bounds.intersects(&clip) {
            return;
        }
        let text = self.text.layout();
        let selection = &self.frame.selection;
        let selected = !selection.is_empty()
            && selection.end > self.start
            && selection.start < self.start + text.len();
        if selected {
            let _ = text.paint_background(window, cx);
        }
        let height = text.line_height();
        let mut y = bounds.top();
        let mut base = self.start;
        let mut rows = self.frame.rows.borrow_mut();
        let align = window.text_style().text_align;
        for line in text.line_layouts() {
            let layout = &line.unwrapped_layout;
            let boundary = |i: usize| {
                let b = line.wrap_boundaries[i];
                let glyph = &layout.runs[b.run_ix].glyphs[b.glyph_ix];
                (glyph.index, glyph.position.x)
            };
            let n = line.wrap_boundaries.len();
            let first = (((clip.top() - y) / height).floor() as usize).min(n + 1);
            for row in first..=n {
                let top = y + height * row;
                if top >= clip.bottom() {
                    break;
                }
                let (start, x0) = if row == 0 {
                    (0, px(0.))
                } else {
                    boundary(row - 1)
                };
                let (end, x1) = if row == n {
                    (layout.len, layout.width)
                } else {
                    boundary(row)
                };
                if end <= start || x1 <= x0 {
                    continue;
                }
                let free = bounds.size.width - (x1 - x0);
                let left = bounds.left()
                    + match align {
                        TextAlign::Left => px(0.),
                        TextAlign::Center => free / 2.,
                        TextAlign::Right => free,
                    };
                let visible = Bounds::new(point(left, top), size(x1 - x0, height)).intersect(&clip);
                if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                    continue;
                }
                let origin = left - x0;
                if selected && selection.start < base + end && selection.end > base + start {
                    // Only the two end points need a glyph lookup, even on very
                    // long wrapped lines. Whole rows use the wrap boundaries.
                    let from = if selection.start <= base + start {
                        x0
                    } else {
                        layout.x_for_index(selection.start - base)
                    };
                    let to = if selection.end >= base + end {
                        x1
                    } else {
                        layout.x_for_index(selection.end - base)
                    };
                    if to > from {
                        window.paint_quad(fill(
                            Bounds::new(point(origin + from, top), size(to - from, height)),
                            rgb(theme().editor_selection_bg),
                        ));
                    }
                }
                rows.push(Row {
                    bounds: visible,
                    origin,
                    layout: layout.clone(),
                    base,
                    bytes: start..end,
                    block: self.block,
                });
            }
            base += layout.len + 1;
            y += height * (n + 1);
            if y >= clip.bottom() {
                break;
            }
        }
        if selected {
            let _ = text.paint_foreground(window, cx);
        } else {
            self.text
                .paint(id, inspector, bounds, state, paint, window, cx);
        }
    }
}
