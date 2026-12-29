use githalo::i18n::LocalizedText;
use githalo::tr;
use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementInputHandler,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Role, ScrollWheelEvent, SharedString, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine, actions, canvas, div, fill,
    point, prelude::*, px, rems, rgb, size,
};

use super::components::{Icon, icon, icon_button, theme};

actions!(
    text_field,
    [
        Backspace,
        DeleteForward,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Up,
        Down,
        SelectUp,
        SelectDown,
        Home,
        End,
        SelectHome,
        SelectEnd,
        Newline,
        SelectAll,
        Cut,
        Copy,
        Paste,
        Undo,
        Redo,
    ]
);

pub(super) fn bind_keys(cx: &mut App) {
    const CONTEXT: Option<&str> = Some("TextField");
    const MULTILINE: Option<&str> = Some("TextField && multiline");
    let (
        select_all,
        cut,
        copy,
        paste,
        home,
        end,
        select_home,
        select_end,
        word_left,
        word_right,
        select_word_left,
        select_word_right,
        undo,
        redo,
    ) = if cfg!(target_os = "macos") {
        (
            "cmd-a",
            "cmd-x",
            "cmd-c",
            "cmd-v",
            "cmd-left",
            "cmd-right",
            "cmd-shift-left",
            "cmd-shift-right",
            "alt-left",
            "alt-right",
            "alt-shift-left",
            "alt-shift-right",
            "cmd-z",
            "cmd-shift-z",
        )
    } else {
        (
            "ctrl-a",
            "ctrl-x",
            "ctrl-c",
            "ctrl-v",
            "home",
            "end",
            "shift-home",
            "shift-end",
            "ctrl-left",
            "ctrl-right",
            "ctrl-shift-left",
            "ctrl-shift-right",
            "ctrl-z",
            "ctrl-shift-z",
        )
    };
    let mut bindings = vec![
        KeyBinding::new("backspace", Backspace, CONTEXT),
        KeyBinding::new("delete", DeleteForward, CONTEXT),
        KeyBinding::new("left", Left, CONTEXT),
        KeyBinding::new("right", Right, CONTEXT),
        KeyBinding::new("shift-left", SelectLeft, CONTEXT),
        KeyBinding::new("shift-right", SelectRight, CONTEXT),
        KeyBinding::new(word_left, WordLeft, CONTEXT),
        KeyBinding::new(word_right, WordRight, CONTEXT),
        KeyBinding::new(select_word_left, SelectWordLeft, CONTEXT),
        KeyBinding::new(select_word_right, SelectWordRight, CONTEXT),
        KeyBinding::new("up", Up, MULTILINE),
        KeyBinding::new("down", Down, MULTILINE),
        KeyBinding::new("shift-up", SelectUp, MULTILINE),
        KeyBinding::new("shift-down", SelectDown, MULTILINE),
        KeyBinding::new("enter", Newline, MULTILINE),
        KeyBinding::new(home, Home, CONTEXT),
        KeyBinding::new(end, End, CONTEXT),
        KeyBinding::new(select_home, SelectHome, CONTEXT),
        KeyBinding::new(select_end, SelectEnd, CONTEXT),
        KeyBinding::new(select_all, SelectAll, CONTEXT),
        KeyBinding::new(cut, Cut, CONTEXT),
        KeyBinding::new(copy, Copy, CONTEXT),
        KeyBinding::new(paste, Paste, CONTEXT),
        KeyBinding::new(undo, Undo, CONTEXT),
        KeyBinding::new(redo, Redo, CONTEXT),
    ];
    if !cfg!(target_os = "macos") {
        bindings.push(KeyBinding::new("ctrl-y", Redo, CONTEXT));
    }
    cx.bind_keys(bindings);
}

#[derive(Clone, Copy)]
pub(super) struct Changed;

pub(super) struct LimitReached;

fn fits_replacement(text: &str, range: &Range<usize>, insert: &str, limit: usize) -> bool {
    insert.len() <= limit.saturating_mul(4)
        && text[..range.start].chars().count()
            + text[range.end..].chars().count()
            + insert.chars().count()
            <= limit
}

#[derive(Clone)]
struct TextSnapshot {
    text: String,
    anchor: usize,
    caret: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum EditKind {
    Insert,
    Delete,
    Other,
}

const MAX_UNDO_ENTRIES: usize = 100;
const MAX_UNDO_BYTES: usize = 4 * 1024 * 1024;
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(450);

pub(super) struct TextField {
    focus: FocusHandle,
    placeholder: LocalizedText,
    text: String,
    multiline: bool,
    max_chars: Option<usize>,
    search: bool,
    custom_height: Option<Pixels>,
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
    layout: Option<FieldLayout>,
    dragging: bool,
    /// 多行模式下由鼠标滚轮控制的垂直滚动偏移。
    scroll_y: Pixels,
    /// 为 true 时下一帧 layout 将光标自动滚入视口；滚轮滚动时保持 false 防止被弹回。
    follow_caret: bool,
    undo_stack: Vec<TextSnapshot>,
    redo_stack: Vec<TextSnapshot>,
    undo_bytes: usize,
    last_edit_at: Option<Instant>,
    last_edit_kind: Option<EditKind>,
}

struct FieldLayout {
    bounds: Bounds<Pixels>,
    lines: Vec<FieldLine>,
    pan: Point<Pixels>,
    line_height: Pixels,
    content_height: Pixels,
}

struct FieldLine {
    start: usize,
    top: Pixels,
    line: WrappedLine,
}

impl TextField {
    pub(super) fn new(
        placeholder: LocalizedText,
        text: String,
        select_all: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let end = text.len();
        Self {
            focus: cx.focus_handle(),
            placeholder,
            text,
            multiline: false,
            max_chars: None,
            search: false,
            custom_height: None,
            anchor: if select_all { 0 } else { end },
            caret: end,
            marked: None,
            layout: None,
            dragging: false,
            scroll_y: px(0.),
            follow_caret: true,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            undo_bytes: 0,
            last_edit_at: None,
            last_edit_kind: None,
        }
    }

    pub(super) fn multiline(placeholder: LocalizedText, cx: &mut Context<Self>) -> Self {
        Self {
            multiline: true,
            ..Self::new(placeholder, String::new(), false, cx)
        }
    }

    pub(super) fn with_char_limit(mut self, limit: usize) -> Self {
        self.max_chars = Some(limit);
        self
    }

    fn accepts_edit(&self, range: &Range<usize>, insert: &str, cx: &mut Context<Self>) -> bool {
        if let Some(limit) = self.max_chars
            && !fits_replacement(&self.text, range, insert, limit)
        {
            cx.emit(LimitReached);
            return false;
        }
        true
    }

    pub(super) fn search(placeholder: LocalizedText, cx: &mut Context<Self>) -> Self {
        Self {
            search: true,
            ..Self::new(placeholder, String::new(), false, cx)
        }
    }

    pub(super) fn set_height(&mut self, height: Option<Pixels>, cx: &mut Context<Self>) {
        if self.custom_height != height {
            self.custom_height = height;
            self.layout = None;
            cx.notify();
        }
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn is_composing(&self) -> bool {
        self.marked.is_some()
    }

    pub(super) fn clear(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.reset(cx);
        window.notify_text_input_changed(&self.focus);
    }

    pub(super) fn reset(&mut self, cx: &mut Context<Self>) {
        self.set_text(String::new(), cx);
    }

    pub(super) fn set_text(&mut self, value: String, cx: &mut Context<Self>) {
        self.restore_text(value, cx);
        cx.emit(Changed);
    }

    // Restoring a saved query must not enqueue an input event that scrolls the list to the top.
    pub(super) fn restore_text(&mut self, value: String, cx: &mut Context<Self>) {
        let len = value.len();
        self.text = value;
        self.anchor = len;
        self.caret = len;
        self.marked = None;
        self.layout = None;
        self.scroll_y = px(0.);
        self.follow_caret = true;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.undo_bytes = 0;
        self.last_edit_at = None;
        self.last_edit_kind = None;
        cx.notify();
    }

    pub(super) fn replace_merge_result(
        &mut self,
        value: String,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.record_undo(EditKind::Other);
        self.text = value;
        self.caret = self.text.find("<<<<<<<").unwrap_or(self.text.len());
        self.anchor = self.caret;
        self.marked = None;
        self.layout = None;
        self.follow_caret = true;
        self.changed(window, cx);
    }

    fn record_undo(&mut self, kind: EditKind) {
        let now = Instant::now();
        let coalesce = kind != EditKind::Other
            && self.last_edit_kind == Some(kind)
            && self
                .last_edit_at
                .is_some_and(|t| now.saturating_duration_since(t) <= UNDO_COALESCE_WINDOW)
            && !self.undo_stack.is_empty();
        self.last_edit_at = Some(now);
        self.last_edit_kind = Some(kind);
        self.redo_stack.clear();
        if coalesce {
            return;
        }
        let snap = TextSnapshot {
            text: self.text.clone(),
            anchor: self.anchor,
            caret: self.caret,
        };
        self.undo_bytes = self.undo_bytes.saturating_add(snap.text.len());
        self.undo_stack.push(snap);
        while self.undo_stack.len() > MAX_UNDO_ENTRIES
            || (self.undo_bytes > MAX_UNDO_BYTES && self.undo_stack.len() > 1)
        {
            let removed = self.undo_stack.remove(0);
            self.undo_bytes = self.undo_bytes.saturating_sub(removed.text.len());
        }
    }

    pub(super) fn undo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let Some(prev) = self.undo_stack.pop() else {
            return;
        };
        self.undo_bytes = self.undo_bytes.saturating_sub(prev.text.len());
        self.redo_stack.push(TextSnapshot {
            text: std::mem::replace(&mut self.text, prev.text),
            anchor: self.anchor,
            caret: self.caret,
        });
        if self.redo_stack.len() > MAX_UNDO_ENTRIES {
            self.redo_stack.remove(0);
        }
        self.anchor = prev.anchor.min(self.text.len());
        self.caret = prev.caret.min(self.text.len());
        self.marked = None;
        self.layout = None;
        self.follow_caret = true;
        self.last_edit_at = None;
        self.last_edit_kind = None;
        self.changed(window, cx);
    }

    pub(super) fn redo(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.is_composing() {
            return;
        }
        let Some(next) = self.redo_stack.pop() else {
            return;
        };
        let current = TextSnapshot {
            text: std::mem::replace(&mut self.text, next.text),
            anchor: self.anchor,
            caret: self.caret,
        };
        self.undo_bytes = self.undo_bytes.saturating_add(current.text.len());
        self.undo_stack.push(current);
        self.anchor = next.anchor.min(self.text.len());
        self.caret = next.caret.min(self.text.len());
        self.marked = None;
        self.layout = None;
        self.follow_caret = true;
        self.last_edit_at = None;
        self.last_edit_kind = None;
        self.changed(window, cx);
    }

    fn changed(&self, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        cx.emit(Changed);
        cx.notify();
    }

    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    fn previous(&self) -> usize {
        self.text[..self.caret]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self) -> usize {
        self.text[self.caret..]
            .chars()
            .next()
            .map_or(self.caret, |c| self.caret + c.len_utf8())
    }

    fn word_left(&self) -> usize {
        let slice = &self.text[..self.caret];
        let mut iter = slice.char_indices().rev().peekable();
        while let Some(&(_, c)) = iter.peek() {
            if c.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        let Some(&(first_idx, first_ch)) = iter.peek() else {
            return 0;
        };
        let target_word = is_word_char(first_ch);
        let mut pos = first_idx;
        for (idx, c) in iter {
            if c.is_whitespace() || is_word_char(c) != target_word {
                break;
            }
            pos = idx;
        }
        pos
    }

    fn word_right(&self) -> usize {
        let slice = &self.text[self.caret..];
        let mut iter = slice.char_indices().peekable();
        while let Some(&(_, c)) = iter.peek() {
            if c.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        let Some(&(_, first_ch)) = iter.peek() else {
            return self.text.len();
        };
        let target_word = is_word_char(first_ch);
        for (idx, c) in iter {
            if c.is_whitespace() || is_word_char(c) != target_word {
                return self.caret + idx;
            }
        }
        self.text.len()
    }

    fn word_range_at(&self, byte_idx: usize) -> Range<usize> {
        if self.text.is_empty() {
            return 0..0;
        }
        let idx = byte_idx.min(self.text.len());
        let (char_start, ch) = if let Some(ch) = self.text[idx..].chars().next() {
            (idx, ch)
        } else if let Some((s, ch)) = self.text[..idx].char_indices().next_back() {
            (s, ch)
        } else {
            return 0..0;
        };
        let cls = char_class(ch);
        let mut start = char_start;
        for (i, c) in self.text[..char_start].char_indices().rev() {
            if char_class(c) != cls {
                break;
            }
            start = i;
        }
        let mut end = char_start + ch.len_utf8();
        for (off, c) in self.text[end..].char_indices() {
            if char_class(c) != cls {
                return start..(end + off);
            }
        }
        end = self.text.len();
        start..end
    }

    fn line_range_at(&self, byte_idx: usize) -> Range<usize> {
        let idx = byte_idx.min(self.text.len());
        let start = self.text[..idx].rfind('\n').map_or(0, |o| o + 1);
        let end = self.text[idx..]
            .find('\n')
            .map_or(self.text.len(), |o| idx + o);
        start..end
    }

    fn move_caret(&mut self, target: usize, extend: bool, window: &Window, cx: &mut Context<Self>) {
        if !extend {
            self.anchor = target;
        }
        self.caret = target;
        self.follow_caret = true;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn step(&mut self, right: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let selection = self.selection();
        let target = match (right, extend || selection.is_empty()) {
            (true, true) => self.next(),
            (false, true) => self.previous(),
            (true, false) => selection.end,
            (false, false) => selection.start,
        };
        self.move_caret(target, extend, window, cx);
    }

    fn step_word(&mut self, right: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let target = if right {
            self.word_right()
        } else {
            self.word_left()
        };
        self.move_caret(target, extend, window, cx);
    }

    fn move_vertical(&mut self, down: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(layout) = &self.layout else {
            return;
        };
        let Some(mut point) = layout.position(self.caret) else {
            return;
        };
        let lh = layout.line_height;
        point.y += if down { lh } else { -lh };
        self.move_caret(layout.byte_at(point), extend, window, cx);
    }

    fn move_line_edge(&mut self, end: bool, extend: bool, window: &Window, cx: &mut Context<Self>) {
        let target = if end {
            self.text[self.caret..]
                .find('\n')
                .map_or(self.text.len(), |offset| self.caret + offset)
        } else {
            self.text[..self.caret]
                .rfind('\n')
                .map_or(0, |offset| offset + 1)
        };
        self.move_caret(target, extend, window, cx);
    }

    fn delete(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection().is_empty() {
            self.anchor = if forward {
                self.next()
            } else {
                self.previous()
            };
        }
        if self.selection().is_empty() {
            return;
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn copy(&self, cx: &App) {
        let selection = self.selection();
        if !selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.text[selection].to_owned()));
        }
    }

    fn byte_at(&self, position: Point<Pixels>) -> usize {
        self.layout.as_ref().map_or(self.text.len(), |layout| {
            let mut position = position - layout.bounds.origin + layout.pan;
            if !self.multiline {
                position.y = px(0.);
            }
            layout.byte_at(position).min(self.text.len())
        })
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        window.request_virtual_keyboard();
        let target = self.byte_at(event.position);
        if event.click_count >= 3 {
            let range = self.line_range_at(target);
            self.dragging = false;
            self.anchor = range.start;
            self.move_caret(range.end, true, window, cx);
        } else if event.click_count == 2 {
            let range = self.word_range_at(target);
            self.dragging = false;
            self.anchor = range.start;
            self.move_caret(range.end, true, window, cx);
        } else {
            self.dragging = true;
            self.move_caret(target, event.modifiers.shift, window, cx);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.dragging {
            self.move_caret(self.byte_at(event.position), true, window, cx);
        }
    }

    fn scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.multiline {
            return;
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let max_y = (layout.content_height - layout.bounds.size.height).max(px(0.));
        if max_y <= px(0.) {
            return;
        }
        let delta = event.delta.pixel_delta(layout.line_height);
        let next = (self.scroll_y - delta.y).clamp(px(0.), max_y);
        if (next - self.scroll_y).abs() > px(0.25) {
            self.scroll_y = next;
            self.follow_caret = false;
            cx.notify();
        }
    }

    fn as_utf16(&self, bytes: Range<usize>) -> Range<usize> {
        self.text[..bytes.start].encode_utf16().count()
            ..self.text[..bytes.end].encode_utf16().count()
    }

    fn byte_range(&self, range: Range<usize>) -> Range<usize> {
        let end_or_next_char = |offset| {
            let mut units = 0;
            for (byte, c) in self.text.char_indices() {
                if units >= offset {
                    return byte;
                }
                units += c.len_utf16();
            }
            self.text.len()
        };
        end_or_next_char(range.start)..end_or_next_char(range.end)
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn char_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if is_word_char(c) {
        1
    } else {
        2
    }
}

impl FieldLayout {
    fn position(&self, index: usize) -> Option<Point<Pixels>> {
        let line = &self.lines[self
            .lines
            .partition_point(|line| line.start <= index)
            .checked_sub(1)?];
        let position = line
            .line
            .position_for_index(index - line.start, self.line_height)?;
        Some(point(position.x, position.y + line.top))
    }

    fn byte_at(&self, position: Point<Pixels>) -> usize {
        let Some(index) = self
            .lines
            .partition_point(|line| line.top <= position.y)
            .checked_sub(1)
        else {
            return 0;
        };
        let line = &self.lines[index];
        let y = position.y - line.top;
        if y >= line.line.size(self.line_height).height {
            return line.start + line.line.len();
        }
        let index = line
            .line
            .closest_index_for_position(point(position.x, y), self.line_height);
        line.start + index.unwrap_or_else(|index| index)
    }
}

impl EventEmitter<Changed> for TextField {}
impl EventEmitter<LimitReached> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let bytes = self.byte_range(range);
        actual_range.replace(self.as_utf16(bytes.clone()));
        Some(self.text[bytes].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.as_utf16(self.selection()),
            reversed: self.caret < self.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bytes = self.byte_range(range);
        self.anchor = bytes.start;
        self.move_caret(bytes.end, true, window, cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.clone().map(|range| self.as_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.changed(window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = range
            .map(|range| self.byte_range(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        // Reject very large pastes before normalizing or shaping them.
        if self
            .max_chars
            .is_some_and(|limit| text.len() > limit.saturating_mul(4))
        {
            cx.emit(LimitReached);
            return;
        }
        let text = if self.multiline {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\r', '\n'], " ")
        };
        if !self.accepts_edit(&target, &text, cx) || (target.is_empty() && text.is_empty()) {
            return;
        }
        let kind = if target.is_empty() && text.chars().count() == 1 && text != "\n" {
            EditKind::Insert
        } else if text.is_empty() && self.text[target.clone()].chars().count() == 1 {
            EditKind::Delete
        } else {
            EditKind::Other
        };
        self.record_undo(kind);
        self.text.replace_range(target.clone(), &text);
        self.anchor = target.start + text.len();
        self.caret = self.anchor;
        self.marked = None;
        self.layout = None;
        self.follow_caret = true;
        self.changed(window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_marked = self.marked.is_some();
        let target = range
            .map(|range| self.byte_range(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        if !self.accepts_edit(&target, text, cx) {
            return;
        }
        if !was_marked && (!target.is_empty() || !text.is_empty()) {
            self.record_undo(EditKind::Other);
        }
        let start_utf16 = self.text[..target.start].encode_utf16().count();
        self.text.replace_range(target.clone(), text);
        let end = target.start + text.len();
        self.marked = (!text.is_empty()).then_some(target.start..end);
        let inserted_units = text.encode_utf16().count();
        let bytes = selected
            .map(|selected| {
                self.byte_range(
                    start_utf16 + selected.start.min(inserted_units)
                        ..start_utf16 + selected.end.min(inserted_units),
                )
            })
            .unwrap_or(end..end);
        self.anchor = bytes.start;
        self.caret = bytes.end;
        self.layout = None;
        self.follow_caret = true;
        window.notify_text_input_changed(&self.focus);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let bytes = self.byte_range(range);
        let position = layout.position(bytes.start)?;
        let end = layout.position(bytes.end)?;
        let origin = bounds.origin - layout.pan;
        let left = (origin.x + position.x).clamp(bounds.left(), bounds.right());
        let right = if end.y == position.y {
            (origin.x + end.x).clamp(left, bounds.right())
        } else {
            bounds.right()
        };
        let top = (origin.y + position.y).clamp(bounds.top(), bounds.bottom());
        Some(Bounds::from_corners(
            point(left, top),
            point(right, (top + layout.line_height).min(bounds.bottom())),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        self.layout.as_ref()?.bounds.localize(&position)?;
        let offset = self.byte_at(position);
        Some(self.text[..offset].encode_utf16().count())
    }
}

impl TextField {
    fn scaled_line_height(window: &Window) -> Pixels {
        (rems(1.0625).to_pixels(window.rem_size())).max(px(14.))
    }

    fn layout(&self, bounds: Bounds<Pixels>, focused: bool, window: &Window) -> FieldLayout {
        let style = window.text_style();
        let display = if self.text.is_empty() {
            self.placeholder.get()
        } else {
            &self.text
        };
        let height = Self::scaled_line_height(window);
        let wrap = self
            .multiline
            .then_some((bounds.size.width - px(2.)).max(px(1.)));
        let selection = self.selection();
        let mut start = 0;
        let mut top = px(0.);
        let mut lines = Vec::new();
        for text in display.split('\n') {
            let end = start + text.len();
            let (mark_start, mark_end) = self
                .marked
                .as_ref()
                .map_or((start, start), |mark| (mark.start, mark.end));
            let mut cuts = [
                start,
                end,
                selection.start.clamp(start, end),
                selection.end.clamp(start, end),
                mark_start.clamp(start, end),
                mark_end.clamp(start, end),
            ];
            cuts.sort_unstable();
            let runs = cuts
                .windows(2)
                .filter(|cut| cut[0] < cut[1])
                .map(|cut| {
                    let offset = cut[0];
                    TextRun {
                        len: cut[1] - offset,
                        font: style.font(),
                        color: rgb(if self.text.is_empty() {
                            theme().subtle
                        } else {
                            theme().text
                        })
                        .into(),
                        background_color: (focused && selection.contains(&offset))
                            .then(|| rgb(theme().editor_selection_bg).into()),
                        underline: (mark_start <= offset && offset < mark_end).then(|| {
                            UnderlineStyle {
                                color: Some(rgb(theme().link).into()),
                                thickness: px(1.),
                                wavy: false,
                            }
                        }),
                        strikethrough: None,
                    }
                })
                .collect::<Vec<_>>();
            if let Ok(mut shaped) = window.text_system().shape_text(
                SharedString::new(text),
                style.font_size.to_pixels(window.rem_size()),
                &runs,
                wrap,
                None,
            ) && let Some(line) = shaped.pop()
            {
                let line_height = line.size(height).height;
                lines.push(FieldLine { start, top, line });
                top += line_height;
            }
            start = end + 1;
        }
        let mut layout = FieldLayout {
            bounds,
            lines,
            pan: point(px(0.), px(0.)),
            line_height: height,
            content_height: top,
        };
        let previous = self.layout.as_ref().map_or(layout.pan, |layout| layout.pan);
        let max_y = (top - bounds.size.height).max(px(0.));
        if self.multiline {
            let base_y = self.scroll_y.clamp(px(0.), max_y);
            if focused
                && self.follow_caret
                && let Some(caret) = layout.position(self.caret)
            {
                layout.pan.y = base_y
                    .max(caret.y + height - bounds.size.height)
                    .min(caret.y)
                    .clamp(px(0.), max_y);
            } else {
                layout.pan.y = base_y;
            }
        } else if focused
            && let Some(caret) = layout.position(self.caret)
            && let Some(line) = layout.lines.first()
        {
            let max = (line.line.width() - bounds.size.width + px(3.)).max(px(0.));
            layout.pan.x = previous
                .x
                .max(caret.x - bounds.size.width + px(3.))
                .min(caret.x)
                .clamp(px(0.), max);
        }
        layout
    }
}

pub(super) fn single_line_height(window: &Window) -> Pixels {
    rems(1.625).to_pixels(window.rem_size()).max(px(24.))
}

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let line_height = Self::scaled_line_height(window);
        let measure_entity = cx.entity();
        let paint_entity = cx.entity();
        let text_canvas = canvas(
            move |bounds, window, cx| measure_entity.read(cx).layout(bounds, focused, window),
            move |bounds, layout, window, cx| {
                let field = paint_entity.read(cx);
                let focus = field.focus.clone();
                let caret = (focused && field.selection().is_empty())
                    .then(|| layout.position(field.caret))
                    .flatten();
                let origin = bounds.origin - layout.pan;
                window.handle_input(
                    &focus,
                    ElementInputHandler::new(bounds, paint_entity.clone()),
                    cx,
                );
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let height = layout.line_height;
                    for field_line in &layout.lines {
                        let top = origin.y + field_line.top;
                        if top >= bounds.bottom() {
                            break;
                        }
                        if top + field_line.line.size(height).height <= bounds.top() {
                            continue;
                        }
                        let anchor = point(origin.x, top);
                        let _ = field_line.line.paint_background(
                            anchor,
                            height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        let _ = field_line.line.paint(
                            anchor,
                            height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                    if let Some(caret) = caret {
                        window.paint_quad(fill(
                            Bounds::new(origin + caret, size(px(1.), height)),
                            rgb(theme().link),
                        ));
                    }
                });
                let new_scroll_y = layout.pan.y;
                paint_entity.update(cx, |field, _| {
                    if field.multiline {
                        field.scroll_y = new_scroll_y;
                    }
                    field.layout = Some(layout);
                });
            },
        );
        let box_height = self.custom_height.unwrap_or_else(|| {
            if self.multiline {
                line_height * 4. + px(12.)
            } else {
                single_line_height(window)
            }
        });
        let canvas_height = if self.multiline {
            (box_height - px(12.)).max(line_height * 2.)
        } else {
            line_height
        };
        let text_canvas = text_canvas.w_full().h(canvas_height);

        let input = div()
            .id("input")
            .w_full()
            .h(box_height)
            .flex()
            .when(self.multiline, |el| el.items_start().py(px(6.)))
            .when(!self.multiline, |el| el.items_center())
            .px(px(7.))
            .when(self.search && !self.text.is_empty(), |field| {
                field.pr(rems(1.75))
            })
            .bg(rgb(theme().panel))
            .border_1()
            .border_color(rgb(if focused {
                theme().link
            } else {
                theme().border
            }))
            .rounded(px(4.))
            .cursor(CursorStyle::IBeam)
            .key_context(if self.multiline {
                "TextField multiline"
            } else {
                "TextField"
            })
            .role(Role::TextInput)
            .aria_label(self.placeholder.get())
            .aria_value(self.text.clone())
            .track_focus(&self.focus)
            .tab_index(0)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll_wheel(cx.listener(Self::scroll_wheel))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|field, _, _, _| field.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|field, _, _, _| field.dragging = false),
            )
            .on_action(cx.listener(|field, _: &Backspace, w, cx| field.delete(false, w, cx)))
            .on_action(cx.listener(|field, _: &DeleteForward, w, cx| field.delete(true, w, cx)))
            .on_action(cx.listener(|field, _: &Left, w, cx| field.step(false, false, w, cx)))
            .on_action(cx.listener(|field, _: &Right, w, cx| field.step(true, false, w, cx)))
            .on_action(cx.listener(|field, _: &SelectLeft, w, cx| field.step(false, true, w, cx)))
            .on_action(cx.listener(|field, _: &SelectRight, w, cx| field.step(true, true, w, cx)))
            .on_action(
                cx.listener(|field, _: &WordLeft, w, cx| field.step_word(false, false, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &WordRight, w, cx| field.step_word(true, false, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &SelectWordLeft, w, cx| field.step_word(false, true, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &SelectWordRight, w, cx| field.step_word(true, true, w, cx)),
            )
            .on_action(cx.listener(|field, _: &Up, w, cx| field.move_vertical(false, false, w, cx)))
            .on_action(
                cx.listener(|field, _: &Down, w, cx| field.move_vertical(true, false, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &SelectUp, w, cx| field.move_vertical(false, true, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &SelectDown, w, cx| field.move_vertical(true, true, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &Home, w, cx| field.move_line_edge(false, false, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &End, w, cx| field.move_line_edge(true, false, w, cx)),
            )
            .on_action(
                cx.listener(|field, _: &SelectHome, w, cx| {
                    field.move_line_edge(false, true, w, cx)
                }),
            )
            .on_action(
                cx.listener(|field, _: &SelectEnd, w, cx| field.move_line_edge(true, true, w, cx)),
            )
            .on_action(cx.listener(|field, _: &Newline, w, cx| {
                if !field.is_composing() {
                    field.replace_text_in_range(None, "\n", w, cx);
                }
            }))
            .on_action(cx.listener(|field, _: &SelectAll, w, cx| {
                field.anchor = 0;
                field.move_caret(field.text.len(), true, w, cx);
            }))
            .on_action(cx.listener(|field, _: &Copy, _, cx| field.copy(cx)))
            .on_action(cx.listener(|field, _: &Cut, w, cx| {
                if !field.selection().is_empty() {
                    field.copy(cx);
                    field.replace_text_in_range(None, "", w, cx);
                }
            }))
            .on_action(cx.listener(|field, _: &Paste, w, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    field.replace_text_in_range(None, &text, w, cx);
                }
            }))
            .on_action(cx.listener(|field, _: &Undo, w, cx| field.undo(w, cx)))
            .on_action(cx.listener(|field, _: &Redo, w, cx| field.redo(w, cx)))
            .when(self.search, |field| {
                field.gap(px(5.)).child(icon(Icon::Search, theme().subtle))
            })
            .child(text_canvas.when(self.search, |canvas| canvas.flex_1().min_w_0()));
        if !self.search {
            return input.into_any_element();
        }
        div()
            .relative()
            .w_full()
            .child(input)
            .when(!self.text.is_empty(), |group| {
                group.child(
                    div()
                        .absolute()
                        .right(px(4.))
                        .top_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .child(
                            icon_button(
                                "clear-search",
                                Icon::Close,
                                tr!(UI_TEXT_FIELD_CLEAR_SEARCH),
                            )
                            .size(rems(1.15))
                            .on_click(cx.listener(
                                |field, _, window, cx| {
                                    field.clear(window, cx);
                                    field.focus.focus(window, cx);
                                },
                            )),
                        ),
                )
            })
            .into_any_element()
    }
}

#[test]
fn limited_multiline_edit_preserves_unicode_and_rejects_oversized_pastes() {
    let note = "中文\n🚀";
    assert!(fits_replacement(note, &(0..6), "备注", 4));
    assert!(!fits_replacement(note, &(0..0), "a", 4));
    assert!(fits_replacement(note, &(0..0), "", 4));
    assert!(!fits_replacement(
        note,
        &(0..note.len()),
        &"x".repeat(1_000_000),
        512
    ));
}
