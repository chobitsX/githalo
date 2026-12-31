//! Window-local shaping cache. Only previously painted, unwrapped text can
//! be reused. Bounds, hit testing, selection and overlays are live every frame.
use super::*;
use gpui::{
    Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, TextStyle, WhiteSpace,
};

const SLOTS: usize = 128;
const MAX_LINE: usize = 384;
const FILES: usize = 4;

#[derive(Default)]
pub(super) struct LayoutCache(RefCell<VecDeque<WindowLines>>);

struct WindowLines {
    rows: Weak<PatchRows>,
    syntax: Option<Weak<PatchSyntax>>,
    light: bool,
    lines: Rc<Lines>,
}

impl LayoutCache {
    pub(super) fn bind(&self, patch: &ParsedPatch) {
        let mut windows = self.0.borrow_mut();
        let rows = Arc::downgrade(&patch.rows);
        let syntax = patch.borrow_syntax().as_ref().map(Arc::downgrade);
        let light = githalo::theme::is_light();
        let old = windows
            .iter()
            .position(|w| w.rows.ptr_eq(&rows))
            .and_then(|i| windows.remove(i));
        let lines = old
            .filter(|w| {
                w.light == light
                    && match (&w.syntax, &syntax) {
                        (None, None) => true,
                        (Some(a), Some(b)) => a.ptr_eq(b),
                        _ => false,
                    }
            })
            .map(|w| w.lines)
            .unwrap_or_default();
        patch.selection.0.borrow_mut().layouts = Rc::downgrade(&lines);
        windows.push_front(WindowLines {
            rows,
            syntax,
            light,
            lines,
        });
        windows.truncate(FILES);
    }
}

#[derive(Default)]
pub(in crate::ui::history) struct Lines(RefCell<Vec<Option<Entry>>>);
struct Entry {
    row: usize,
    side: DiffSelectionSide,
    measured: Rc<RefCell<Option<Measured>>>,
}
struct Measured {
    text: StyledText,
    style: TextStyle,
    rem: Pixels,
    scale: f32,
    painted: bool,
}

pub(in crate::ui::history) struct Tracked {
    original: TextLayout,
    shared: Option<Rc<RefCell<Option<Measured>>>>,
}
impl Tracked {
    pub(in crate::ui::history) fn layout(&self) -> TextLayout {
        if let Some(slot) = &self.shared
            && let Some(measured) = slot.borrow().as_ref()
        {
            return measured.text.layout().clone();
        }
        self.original.clone()
    }

    pub(in crate::ui::history) fn line(
        text: StyledText,
        selection: Option<&DiffSelection>,
        side: DiffSelectionSide,
        row: usize,
        cacheable: bool,
    ) -> (Self, AnyElement) {
        let original = text.layout().clone();
        if cacheable && let Some(lines) = selection.and_then(|s| s.0.borrow().layouts.upgrade()) {
            let i = match side {
                DiffSelectionSide::SplitLeft => row % (SLOTS / 2) * 2,
                DiffSelectionSide::SplitRight => row % (SLOTS / 2) * 2 + 1,
                DiffSelectionSide::Unified => row % SLOTS,
            };
            let mut slots = lines.0.borrow_mut();
            if slots.len() <= i {
                slots.resize_with(i + 1, || None)
            }
            if slots[i]
                .as_ref()
                .is_none_or(|item| item.row != row || item.side != side)
            {
                slots[i] = Some(Entry {
                    row,
                    side,
                    measured: Default::default(),
                });
            }
            let shared = slots[i].as_ref().unwrap().measured.clone();
            return (
                Self {
                    original,
                    shared: Some(shared.clone()),
                },
                Line {
                    text: Some(text),
                    shared,
                }
                .into_any_element(),
            );
        }
        (
            Self {
                original,
                shared: None,
            },
            text.into_any_element(),
        )
    }
}

struct Line {
    text: Option<StyledText>,
    shared: Rc<RefCell<Option<Measured>>>,
}

impl IntoElement for Line {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Line {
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
        let mut stored = self.shared.borrow_mut();
        let style = window.text_style();
        let rem = window.rem_size();
        let scale = window.scale_factor();
        let hit = stored
            .as_ref()
            .is_some_and(|v| v.painted && v.style == style && v.rem == rem && v.scale == scale)
            && style.white_space == WhiteSpace::Nowrap
            && style.text_overflow.is_none();
        if !hit && let Some(text) = self.text.take() {
            *stored = Some(Measured {
                text,
                style,
                rem,
                scale,
                painted: false,
            });
        }
        stored
            .as_mut()
            .unwrap()
            .text
            .request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.shared
            .borrow_mut()
            .as_mut()
            .unwrap()
            .text
            .prepaint(id, inspector, bounds, layout, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut stored = self.shared.borrow_mut();
        let item = stored.as_mut().unwrap();
        item.text
            .paint(id, inspector, bounds, layout, state, window, cx);
        item.painted = true;
    }
}

pub(in crate::ui::history) fn eligible(bytes: usize, selected: bool) -> bool {
    !selected && bytes <= MAX_LINE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> ParsedPatch {
        PatchData::parse("@@ -1 +1 @@\n-old\n+new\n", Some(Path::new("main.rs")), 4)
            .finish()
            .0
    }

    #[test]
    fn revisit_layouts_are_scoped_to_the_rows_colors_and_reader() {
        let cache = LayoutCache::default();
        let original = file();
        cache.bind(&original);
        let cells = original.selection.0.borrow().layouts.clone();
        let again = ParsedPatch::from_rows(original.rows.clone(), None);
        cache.bind(&again);
        assert!(cells.ptr_eq(&again.selection.0.borrow().layouts));
        let other = file();
        cache.bind(&other);
        assert!(!cells.ptr_eq(&other.selection.0.borrow().layouts));
        *again.syntax.borrow_mut() = Some(again.prepare_rehighlight().unwrap().run());
        cache.bind(&again);
        assert!(cells.upgrade().is_none());
        assert!(again.selection.0.borrow().layouts.upgrade().is_some());
        for _ in 0..FILES {
            cache.bind(&file());
        }
        assert!(again.selection.0.borrow().layouts.upgrade().is_none());
        assert_eq!(cache.0.borrow().len(), FILES);
        let fresh = file();
        cache.bind(&fresh);
        drop(cache);
        assert!(fresh.selection.0.borrow().layouts.upgrade().is_none());
    }

    #[test]
    fn revisit_layout_slots_separate_left_right_and_unified_and_skip_selected_text() {
        let cache = LayoutCache::default();
        let p = file();
        cache.bind(&p);
        let line = |side, row, can| {
            Tracked::line(StyledText::new("abc"), Some(&p.selection), side, row, can)
                .0
                .shared
        };
        use DiffSelectionSide::*;
        let left = line(SplitLeft, 10, true).unwrap();
        assert!(Rc::ptr_eq(&left, &line(SplitLeft, 10, true).unwrap()));
        assert!(!Rc::ptr_eq(&left, &line(SplitRight, 10, true).unwrap()));
        assert!(!Rc::ptr_eq(&left, &line(Unified, 10, true).unwrap()));
        assert!(line(SplitLeft, 10, eligible(3, true)).is_none());
        assert!(line(SplitLeft, 10, eligible(MAX_LINE + 1, false)).is_none());
        assert!(line(SplitLeft, 10, eligible(MAX_LINE, false)).is_some());
        for i in 0..SLOTS * 3 {
            let _ = line(Unified, i, true);
        }
        let bucket = p.selection.0.borrow().layouts.upgrade().unwrap();
        assert_eq!(bucket.0.borrow().len(), SLOTS);
        assert!(!Rc::ptr_eq(&left, &line(SplitLeft, 10, true).unwrap()));
    }
}
