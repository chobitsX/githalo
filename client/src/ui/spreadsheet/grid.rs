//! One canvas for both axes. The dimensions of a sparse worksheet never
//! determine how many elements or text runs we create in a frame.
use super::*;
use gpui::{
    Bounds, ContentMask, Font, FontWeight, Point, TextAlign, TextRun, fill, point, rgba, size,
};

type Rect = Bounds<Pixels>;

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Address(pub u32, pub u32);

fn column(mut i: u32) -> String {
    let mut text = String::new();
    loop {
        text.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 {
            return text;
        }
        i = i / 26 - 1;
    }
}

impl Address {
    pub(super) fn label(self) -> String {
        format!("{}{}", column(self.1), self.0 + 1)
    }
}

#[derive(Default, Clone)]
pub(super) struct Position {
    pub active: Address,
    pub anchor: Address,
    x: f32,
    y: f32,
    widths: BTreeMap<u32, f32>,
}

impl Position {
    pub(super) fn fits(&self, sheet: &Sheet) -> bool {
        let (_, Address(row, col)) = self.corners();
        row < sheet.rows && col < sheet.cols
    }

    pub(super) fn can_preview(&self, sheet: &Sheet) -> bool {
        self.x == 0. && self.y == 0. && self.fits(sheet)
    }

    fn corners(&self) -> (Address, Address) {
        (
            Address(
                self.active.0.min(self.anchor.0),
                self.active.1.min(self.anchor.1),
            ),
            Address(
                self.active.0.max(self.anchor.0),
                self.active.1.max(self.anchor.1),
            ),
        )
    }
    pub(super) fn label(&self) -> String {
        if self.anchor == self.active {
            return self.active.label();
        }
        let (a, b) = self.corners();
        format!("{}:{}", a.label(), b.label())
    }
    pub(super) fn copy(&self, sheet: &Sheet) -> Option<String> {
        let (a, b) = self.corners();
        if (b.0 - a.0 + 1) as u64 * (b.1 - a.1 + 1) as u64 > 10_000 {
            return None;
        }
        let mut text = String::new();
        for r in a.0..=b.0 {
            if r > a.0 {
                text.push('\n');
            }
            for c in a.1..=b.1 {
                if c > a.1 {
                    text.push('\t');
                }
                if let Some(v) = sheet.cell(r, c) {
                    if text.len() + v.value.len() > 1024 * 1024 {
                        return None;
                    }
                    if a != b && v.value.contains(['\t', '\r', '\n', '"']) {
                        text.push('"');
                        text.push_str(&v.value.replace('"', "\"\""));
                        text.push('"');
                    } else {
                        text.push_str(v.value);
                    }
                }
            }
        }
        Some(text)
    }
    fn select(&mut self, a: Address, extend: bool) {
        self.active = a;
        if !extend {
            self.anchor = a;
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Drag {
    Select,
    Column(u32, f32, f32),
    Thumb(bool, f32, f32),
}

#[derive(Default)]
pub(super) struct Layout {
    bounds: Rect,
    scale: f32,
    cols: Vec<(u32, f32, f32)>,
    max_x: f32,
    max_y: f32,
    h: Option<(Rect, f32)>,
    v: Option<(Rect, f32)>,
}

const ROW: f32 = 29.;
const GUTTER: f32 = 54.;

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(point(px(x), px(y)), size(px(w.max(0.)), px(h.max(0.))))
}

fn thumb(track: f32, total: f32, offset: f32) -> Option<(f32, f32, f32)> {
    if total <= track || track < 36. {
        return None;
    }
    let len = (track * track / total).clamp(28., track - 2.);
    let ratio = (total - track) / (track - len);
    Some((offset / ratio, len, ratio))
}

impl Layout {
    pub(super) fn wide(&self) -> bool {
        self.width() > 640. * self.scale
    }

    fn width(&self) -> f32 {
        (f32::from(self.bounds.size.width) - GUTTER * self.scale - 9.).max(1.)
    }
    fn height(&self) -> f32 {
        (f32::from(self.bounds.size.height) - ROW * self.scale - 9.).max(1.)
    }
    fn col_start(&self, sheet: &Sheet, pos: &Position, c: u32) -> f32 {
        // At most 64 manual overrides per sheet.
        (sheet.column_start(c)
            + pos
                .widths
                .range(..c)
                .map(|(&col, w)| w - (sheet.column_start(col + 1) - sheet.column_start(col)))
                .sum::<f32>())
            * self.scale
    }
    fn visible(&mut self, pos: &mut Position, sheet: &Sheet, follow: bool) {
        let h = ROW * self.scale;
        self.max_x = (self.col_start(sheet, pos, sheet.cols) - self.width()).max(0.);
        self.max_y = (sheet.rows as f32 * h - self.height()).max(0.);
        if follow {
            let top = pos.active.0 as f32 * h;
            let x = self.col_start(sheet, pos, pos.active.1);
            let right = self.col_start(sheet, pos, pos.active.1 + 1);
            pos.y = pos.y.max(top + h - self.height()).min(top);
            pos.x = pos.x.max(right - self.width()).min(x);
        }
        pos.x = pos.x.clamp(0., self.max_x);
        pos.y = pos.y.clamp(0., self.max_y);
        let mut left = 0;
        let mut right = sheet.cols;
        while left < right {
            let mid = (left + right) / 2;
            if self.col_start(sheet, pos, mid + 1) <= pos.x {
                left = mid + 1;
            } else {
                right = mid;
            }
        }
        self.cols.clear();
        let mut x = self.col_start(sheet, pos, left) - pos.x;
        for c in left..sheet.cols {
            if x >= self.width() {
                break;
            }
            let w = pos
                .widths
                .get(&c)
                .copied()
                .unwrap_or_else(|| sheet.column_start(c + 1) - sheet.column_start(c))
                * self.scale;
            self.cols.push((c, x, w));
            x += w;
        }
    }
    fn here(&self, p: Point<Pixels>) -> (f32, f32) {
        let p = p - self.bounds.origin;
        (
            f32::from(p.x) - GUTTER * self.scale,
            f32::from(p.y) - ROW * self.scale,
        )
    }
    pub(super) fn edge(&self, p: Point<Pixels>) -> Option<(u32, f32)> {
        let (x, y) = self.here(p);
        if y >= 0. || x < 0. {
            return None;
        }
        self.cols
            .iter()
            .find(|(_, a, w)| (x - a - w).abs() <= 4.)
            .map(|(c, _, w)| (*c, *w / self.scale))
    }
    fn hit(&self, pos: &Position, sheet: &Sheet, p: Point<Pixels>) -> Option<Address> {
        let (x, y) = self.here(p);
        if y < 0. || x < 0. || y >= self.height() || x >= self.width() {
            return None;
        }
        let row = ((pos.y + y) / (ROW * self.scale)) as u32;
        let col = self.cols.iter().find(|(_, a, w)| x >= *a && x < *a + *w)?.0;
        (row < sheet.rows).then_some(Address(row, col))
    }
}

struct Painter<'a> {
    window: &'a mut Window,
    cx: &'a mut App,
    font: Font,
    scale: f32,
}

impl Painter<'_> {
    fn label(&mut self, area: Rect, s: &str, ink: u32, align: TextAlign, bold: bool) {
        if s.is_empty() {
            return;
        }
        let mut font = self.font.clone();
        if bold {
            font.weight = FontWeight::SEMIBOLD;
        }
        let height = area.size.height;
        let available = area.size.width - px(15. * self.scale);
        let shape = |text: String| {
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color: rgb(ink).into(),
                underline: None,
                strikethrough: None,
                background_color: None,
            };
            self.window
                .text_system()
                .shape_line(text.into(), px(12.5 * self.scale), &[run], None)
        };
        let mut line = shape(s[..s.floor_char_boundary(192)].replace(['\r', '\n', '\t'], " "));
        if line.width() > available || line.text.len() < s.len() {
            let i = line.closest_index_for_x((available - px(14. * self.scale)).max(px(0.)));
            let tail = s
                .chars()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<String>();
            if available > px(120. * self.scale) && !tail.contains(['\n', '\r', '\t']) {
                let suffix = shape(format!("…{tail}"));
                let split =
                    line.closest_index_for_x((available - suffix.width() - px(5.)).max(px(0.)));
                line = shape(format!("{}…{tail}", &line.text[..split]));
            } else {
                line = shape(format!("{}…", &line.text[..i]));
            }
        }
        let spare = (area.size.width - line.width()).max(px(0.));
        let dx = match align {
            TextAlign::Center => spare * 0.5,
            TextAlign::Right => spare - px(8. * self.scale),
            _ => px(8. * self.scale),
        };
        let _ = line.paint(
            area.origin + point(dx, px(0.)),
            height,
            TextAlign::Left,
            None,
            self.window,
            self.cx,
        );
    }

    fn cell(&mut self, area: Rect, bg: u32) {
        self.window.paint_quad(fill(area, rgb(theme().border)));
        self.window.paint_quad(fill(
            Rect::new(
                area.origin,
                size(area.size.width - px(1.), area.size.height - px(1.)),
            ),
            rgb(bg),
        ));
    }
}

impl Workbook {
    pub(super) fn paint_grid(&mut self, bounds: Rect, window: &mut Window, cx: &mut App) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let t = theme();
        let l = &mut self.layout;
        let scale = self.scale;
        l.bounds = bounds;
        l.scale = scale;
        let pos = &mut self.position;
        l.visible(pos, sheet, std::mem::take(&mut self.follow));
        let row_h = ROW * scale;
        let gutter = GUTTER * scale;
        let x = f32::from(bounds.origin.x);
        let y = f32::from(bounds.origin.y);
        let left = x + gutter;
        let top = y + row_h;
        let first = (pos.y / row_h).floor() as u32;
        let end = (((pos.y + l.height()) / row_h).ceil() as u32).min(sheet.rows);
        let (a, b) = pos.corners();
        let font = window.text_style().font();
        let mask = rect(left, top, l.width(), l.height());
        // Draw the data first. The frozen header and gutter cover partially
        // visible cells without a separate horizontal or vertical list.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let mut p = Painter {
                window,
                cx,
                font,
                scale,
            };
            let mut focus = None;
            for row in first..end {
                let ry = top + (row - first) as f32 * row_h - (pos.y % row_h);
                for &(col, dx, w) in &l.cols {
                    let area = rect(left + dx, ry, w, row_h);
                    let selected = (a.0..=b.0).contains(&row) && (a.1..=b.1).contains(&col);
                    let is_active = Address(row, col) == pos.active;
                    let bg = if selected { t.brand_bg } else { t.panel };
                    p.cell(area, bg);
                    if is_active {
                        focus = Some(area);
                    }
                    if let Some(cell) = sheet.cell(row, col) {
                        let missing = cell.value.is_empty() && !cell.formula.is_empty();
                        let value = if missing { "—" } else { cell.value };
                        let align = if cell.numeric {
                            TextAlign::Right
                        } else {
                            TextAlign::Left
                        };
                        p.label(
                            area,
                            value,
                            if missing { t.subtle } else { t.text },
                            align,
                            false,
                        );
                    }
                }
                let selected = (a.0..=b.0).contains(&row);
                let area = rect(x, ry, gutter, row_h);
                p.cell(
                    area,
                    if selected {
                        t.active
                    } else {
                        t.editor_chrome_bg
                    },
                );
                p.label(
                    area,
                    &(row + 1).to_string(),
                    if selected { t.brand_text } else { t.subtle },
                    TextAlign::Center,
                    selected,
                );
            }
            for &(col, dx, w) in &l.cols {
                let selected = (a.1..=b.1).contains(&col);
                let area = rect(left + dx, y, w, row_h);
                p.cell(
                    area,
                    if selected {
                        t.active
                    } else {
                        t.editor_chrome_bg
                    },
                );
                p.label(
                    area,
                    &column(col),
                    if selected { t.brand_text } else { t.subtle },
                    TextAlign::Center,
                    selected,
                );
            }
            p.cell(rect(x, y, gutter, row_h), t.editor_chrome_bg);
            if let Some(area) = focus {
                p.window
                    .with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                        let mut quad = gpui::outline(area, rgb(t.brand), Default::default());
                        quad.border_widths = px(2.).into();
                        window.paint_quad(quad);
                    });
            }
            // Reserve real tracks. Partial rows must not be visible below the thumb.
            p.window.paint_quad(fill(
                rect(x, top + l.height(), l.width() + gutter + 9., 9.),
                rgb(t.panel),
            ));
            p.window.paint_quad(fill(
                rect(left + l.width(), y, 9., l.height() + row_h),
                rgb(t.panel),
            ));
            l.h = thumb(l.width(), l.width() + l.max_x, pos.x)
                .map(|(off, len, ratio)| (rect(left + off, top + l.height() + 1., len, 7.), ratio));
            l.v = thumb(l.height(), l.height() + l.max_y, pos.y)
                .map(|(off, len, ratio)| (rect(left + l.width() + 1., top + off, 7., len), ratio));
            for (area, _) in [l.h, l.v].into_iter().flatten() {
                p.window
                    .paint_quad(fill(area, rgba(t.scrollbar_thumb_rgba)));
            }
        });
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &gpui::MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        let p = event.position;
        let l = &self.layout;
        self.focus.focus(window, cx);
        let pos = &mut self.position;
        self.drag = None;
        if let Some((area, ratio)) = l.h
            && area.contains(&p)
        {
            self.drag = Some(Drag::Thumb(false, f32::from(p.x), ratio));
        } else if let Some((area, ratio)) = l.v
            && area.contains(&p)
        {
            self.drag = Some(Drag::Thumb(true, f32::from(p.y), ratio));
        } else if let Some((col, width)) = l.edge(p) {
            if event.click_count >= 2 {
                pos.widths.remove(&col);
            } else {
                self.drag = Some(Drag::Column(col, f32::from(p.x), width));
            }
        } else if let Some(address) = l.hit(pos, sheet, p) {
            pos.select(address, event.modifiers.shift);
            self.drag = Some(Drag::Select);
        }
        self.feedback = None;
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn mouse_move(
        &mut self,
        e: &gpui::MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sheet) = &self.sheet else {
            return;
        };
        if !e.dragging() {
            self.drag = None;
        }
        let p = e.position;
        let pos = &mut self.position;
        let resize = self.layout.edge(p).is_some() || matches!(self.drag, Some(Drag::Column(..)));
        if self.resizing != resize {
            self.resizing = resize;
            cx.notify();
        }
        match self.drag {
            Some(Drag::Select) => {
                if let Some(a) = self.layout.hit(pos, sheet, p)
                    && a != pos.active
                {
                    pos.select(a, true);
                    cx.notify();
                }
            }
            Some(Drag::Thumb(vertical, start, ratio)) => {
                let at = if vertical {
                    f32::from(p.y)
                } else {
                    f32::from(p.x)
                };
                if vertical {
                    pos.y += (at - start) * ratio;
                } else {
                    pos.x += (at - start) * ratio;
                }
                self.drag = Some(Drag::Thumb(vertical, at, ratio));
                cx.notify();
            }
            Some(Drag::Column(col, start, width)) => {
                if pos.widths.len() >= 64 && !pos.widths.contains_key(&col) {
                    pos.widths.pop_first();
                }
                pos.widths.insert(
                    col,
                    (width + (f32::from(p.x) - start) / self.scale).clamp(60., 550.),
                );
                cx.notify();
            }
            _ => {}
        }
    }

    pub(super) fn wheel(
        &mut self,
        e: &gpui::ScrollWheelEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let d = e.delta.pixel_delta(px(ROW * self.scale));
        if e.modifiers.shift && d.x == px(0.) {
            self.position.x -= f32::from(d.y);
        } else {
            self.position.x -= f32::from(d.x);
            self.position.y -= f32::from(d.y);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn key(&mut self, e: &gpui::KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &self.sheet else {
            return;
        };
        if s.rows == 0 || s.cols == 0 {
            return;
        }
        let Address(mut r, mut c) = self.position.active;
        let page = (self.layout.height() / (ROW * self.scale)).max(1.) as u32;
        match e.keystroke.key.as_str() {
            "up" => r = r.saturating_sub(1),
            "down" => r += 1,
            "left" => c = c.saturating_sub(1),
            "right" => c += 1,
            "pageup" => r = r.saturating_sub(page),
            "pagedown" => r += page,
            "home" => c = 0,
            "end" => c = s.cols - 1,
            _ => return,
        }
        self.position.select(
            Address(r.min(s.rows - 1), c.min(s.cols - 1)),
            e.keystroke.modifiers.shift,
        );
        self.follow = true;
        self.feedback = None;
        cx.notify();
        cx.stop_propagation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreadsheet_pinned_tab_restores_sheet_range_offsets_and_widths_after_partial_load() {
        let mut saved = PinnedLocations::default();
        let path = PathBuf::from("财务/报表.xlsx");
        let position = Position {
            active: Address(900, 17),
            anchor: Address(895, 15),
            x: 1510.,
            y: 25000.,
            widths: BTreeMap::from([(15, 200.)]),
        };
        let other = Position {
            active: Address(5, 8),
            ..Default::default()
        };
        saved.remember(
            path.clone(),
            7,
            Location {
                names: vec!["总计".into(), "明细".into()],
                index: 1,
                positions: BTreeMap::from([("总计".into(), other)]),
                position,
            },
        );
        let mut restored = saved.take(&path, 7);
        assert_eq!(restored.names[restored.index], "明细");
        assert_eq!(restored.positions["总计"].active, Address(5, 8));
        let mut sheet = Sheet::default();
        sheet.rows = 400;
        sheet.cols = 30;
        assert!(!restored.position.can_preview(&sheet));
        assert!(Position::default().can_preview(&sheet));
        sheet.rows = 1200;
        assert!(restored.position.fits(&sheet));
        assert!(!restored.position.can_preview(&sheet));
        let mut layout = Layout {
            bounds: rect(0., 0., 850., 550.),
            scale: 1.,
            ..Default::default()
        };
        layout.visible(&mut restored.position, &sheet, false);
        assert_eq!(restored.position.label(), "P896:R901");
        assert_eq!((restored.position.x, restored.position.y), (1510., 25000.));
        assert_eq!(restored.position.widths[&15], 200.);
        sheet.cols = 16;
        assert!(!restored.position.fits(&sheet));
    }

    #[test]
    fn spreadsheet_pinned_locations_reject_closed_renamed_and_reloaded_tabs_and_evict_oldest() {
        let mut saved = PinnedLocations::default();
        let path = |i: usize| PathBuf::from(format!("tab-{i}.xlsx"));
        let location = || Location {
            names: vec!["first".into(), "second".into()],
            index: 1,
            ..Default::default()
        };
        for i in 0..=PINNED_LOCATIONS {
            saved.remember(path(i), 1, location());
        }
        assert_eq!(saved.0.len(), PINNED_LOCATIONS);
        assert_eq!(saved.take(&path(0), 1).index, 0);
        assert_eq!(saved.take(&path(1), 2).index, 0);
        assert_eq!(saved.take(&path(1), 1).index, 0);
        let still_open = path(3);
        let renamed = PathBuf::from("renamed.xlsx");
        saved.retain_open(&HashSet::from([&still_open, &renamed]));
        assert_eq!(saved.take(&path(2), 1).index, 0);
        assert_eq!(saved.take(&renamed, 1).index, 0);
        assert_eq!(saved.take(&still_open, 1).index, 1);
        assert!(saved.0.is_empty());
    }

    #[test]
    fn spreadsheet_column_names_and_ranges() {
        assert_eq!(column(25), "Z");
        assert_eq!(column(26), "AA");
        assert_eq!(column(16383), "XFD");
        let p = Position {
            active: Address(1, 3),
            anchor: Address(5, 0),
            ..Default::default()
        };
        assert_eq!(p.label(), "A2:D6");
    }
    #[test]
    fn spreadsheet_sparse_grid_only_lays_out_visible_columns() {
        let mut sheet = Sheet::default();
        sheet.rows = 1_048_576;
        sheet.cols = 16_384;
        let mut pos = Position {
            active: Address(1_048_575, 16_383),
            ..Default::default()
        };
        let mut l = Layout {
            bounds: rect(0., 0., 850., 550.),
            scale: 1.,
            ..Default::default()
        };
        l.visible(&mut pos, &sheet, true);
        assert!(l.cols.len() < 9);
        assert_eq!(l.cols.last().unwrap().0, 16_383);
        assert!(pos.x > 1_000_000. && pos.y > 10_000_000.);
    }
}
