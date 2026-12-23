//! Per-view spreadsheet state. Keep only the current workbook and a small
//! bounded set of recent sheets. Inactive pinned tabs keep navigation only.
mod grid;

use super::components::*;
use githalo::spreadsheet::{self, Problem, Sheet};
use githalo::{tr, tr_format};
use gpui::{
    App, ClipboardItem, Context, CursorStyle, FocusHandle, MouseButton, Pixels, Render,
    ScrollHandle, Window, canvas, div, prelude::*, px, rgb,
};
use grid::{Address, Drag, Layout, Position};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const CACHE_LIMIT: usize = 16 * 1024 * 1024;
const PINNED_LOCATIONS: usize = 16;

// Only the active workbook owns parsed cells, worker tickets or UI handles.
// The parser bounds each location to 128 worksheets, the grid to 64 widths each.
#[derive(Default)]
pub(super) struct Location {
    names: Vec<String>,
    index: usize,
    positions: BTreeMap<String, Position>,
    position: Position,
}

#[derive(Default)]
pub(super) struct PinnedLocations(VecDeque<(PathBuf, u64, Location)>);

impl PinnedLocations {
    pub(super) fn retain_open(&mut self, paths: &HashSet<&PathBuf>) {
        self.0.retain(|(path, _, _)| paths.contains(path));
    }

    fn remember(&mut self, path: PathBuf, revision: u64, location: Location) {
        self.0.retain(|(p, _, _)| *p != path);
        self.0.push_front((path, revision, location));
        self.0.truncate(PINNED_LOCATIONS);
    }

    pub(super) fn take(&mut self, path: &Path, revision: u64) -> Location {
        self.0
            .iter()
            .position(|(p, _, _)| p == path)
            .and_then(|i| self.0.remove(i))
            .filter(|(_, saved, _)| *saved == revision)
            .map(|(_, _, location)| location)
            .unwrap_or_default()
    }
}

pub(super) struct Workbook {
    pub(super) path: PathBuf,
    pub(super) revision: u64,
    pub(super) scale: f32,
    root: PathBuf,
    focus: FocusHandle,
    ticket: Option<Arc<()>>,
    error: Option<Problem>,
    names: Vec<String>,
    index: usize,
    sheet: Option<Arc<Sheet>>,
    recent: VecDeque<Arc<Sheet>>,
    positions: BTreeMap<String, Position>,
    position: Position,
    layout: Layout,
    drag: Option<Drag>,
    resizing: bool,
    follow: bool,
    feedback: Option<bool>,
    tabs: ScrollHandle,
}

impl Workbook {
    pub(super) fn new(
        root: PathBuf,
        path: PathBuf,
        revision: u64,
        scale: f32,
        location: Location,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            root,
            path,
            revision,
            scale,
            focus: cx.focus_handle(),
            ticket: None,
            error: None,
            names: location.names,
            index: location.index,
            sheet: None,
            recent: VecDeque::new(),
            positions: location.positions,
            position: location.position,
            layout: Layout::default(),
            drag: None,
            resizing: false,
            follow: false,
            feedback: None,
            tabs: ScrollHandle::new(),
        };
        if view.index != 0 {
            view.tabs.scroll_to_item(view.index);
        }
        view.load(view.index, cx);
        view
    }

    pub(super) fn suspend(&mut self, saved: &mut PinnedLocations) {
        self.ticket = None;
        if !self.names.is_empty() {
            saved.remember(
                self.path.clone(),
                self.revision,
                Location {
                    names: std::mem::take(&mut self.names),
                    index: self.index,
                    positions: std::mem::take(&mut self.positions),
                    position: std::mem::take(&mut self.position),
                },
            );
        }
    }

    pub(super) fn refresh(&mut self, revision: u64, cx: &mut Context<Self>) {
        self.revision = revision;
        self.recent.clear();
        self.load(self.index, cx);
    }

    fn switch(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.index == index || index >= self.names.len() {
            return;
        }
        // Do not put the pre-refresh snapshot back into the current cache.
        let settled = self.ticket.take().is_none();
        self.tabs.scroll_to_item(index);
        if let Some(name) = self.names.get(self.index) {
            self.positions
                .insert(name.clone(), std::mem::take(&mut self.position));
        }
        self.position = self
            .positions
            .remove(&self.names[index])
            .unwrap_or_default();
        self.layout = Layout::default();
        self.drag = None;
        self.feedback = None;
        self.error = None;
        if let Some(old) = self.sheet.take().filter(|s| settled && s.complete) {
            self.recent.push_front(old);
        }
        self.index = index;
        if let Some(i) = self.recent.iter().position(|s| s.index == index) {
            self.sheet = self.recent.remove(i);
        } else {
            self.trim(0);
            self.load(index, cx);
        }
        cx.notify();
    }

    fn trim(&mut self, bytes: usize) {
        let mut size = bytes;
        self.recent.retain(|s| {
            size += s.memory();
            size <= CACHE_LIMIT
        });
        self.recent.truncate(3);
    }

    fn load(&mut self, index: usize, cx: &mut Context<Self>) {
        self.error = None;
        self.feedback = None;
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        self.ticket = Some(owner);
        let path = self.path.clone();
        let root = self.root.clone();
        cx.spawn(async move |view, cx| {
            // Switching tabs quickly should not even start a parser.
            cx.background_executor()
                .timer(Duration::from_millis(55))
                .await;
            if token.strong_count() == 0 {
                return;
            }
            let (tx, rx) = async_channel::bounded(2);
            let worker = token.clone();
            if std::thread::Builder::new()
                .name("githalo-sheet".into())
                .spawn(move || {
                    spreadsheet::load(&root, &path, index, worker, tx);
                })
                .is_err()
            {
                let _ = view.update(cx, |v, cx| {
                    if token.strong_count() != 0 {
                        v.finish(Err(Problem::Unavailable), cx);
                    }
                });
                return;
            }
            while let Ok(result) = rx.recv().await {
                if token.strong_count() == 0 {
                    break;
                }
                if view
                    .update(cx, |v, cx| {
                        if token.strong_count() != 0 {
                            v.finish(result, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn finish(&mut self, result: Result<Sheet, Problem>, cx: &mut Context<Self>) {
        match result {
            Err(e) => {
                self.ticket = None;
                self.error = Some(e);
                self.sheet = None;
            }
            Ok(sheet) => {
                if !sheet.complete && self.sheet.as_ref().is_some_and(|s| s.complete) {
                    return;
                }
                if self.names != sheet.names {
                    self.positions.clear();
                    self.recent.clear();
                    self.position = Position::default();
                    let replaced = !self.names.is_empty();
                    self.names = sheet.names.clone();
                    if replaced && sheet.index != 0 {
                        // The old sheet number can now point at unrelated data.
                        self.index = 0;
                        self.sheet = None;
                        self.tabs.scroll_to_item(0);
                        self.load(0, cx);
                        cx.notify();
                        return;
                    }
                }
                // An early frame contains only the first few hundred cells. Painting
                // it would clamp a restored scroll offset to the partial dimensions.
                if !sheet.complete && !self.position.can_preview(&sheet) {
                    return;
                }
                if sheet.complete {
                    self.ticket = None;
                    if !self.position.fits(&sheet) {
                        self.position = Position::default();
                    }
                }
                self.index = sheet.index;
                self.trim(sheet.memory());
                self.sheet = Some(Arc::new(sheet));
            }
        }
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.sheet else {
            return;
        };
        if self.ticket.is_some() && s.complete {
            return;
        }
        cx.stop_propagation();
        if self.position.active == self.position.anchor {
            self.copied(self.position.copy(s), cx);
            return;
        }
        let sheet = s.clone();
        let pos = self.position.clone();
        let key = (pos.active, pos.anchor);
        cx.spawn(async move |view, cx| {
            let source = sheet.clone();
            let result = cx
                .background_executor()
                .spawn(async move { pos.copy(&source) })
                .await;
            let _ = view.update(cx, |v, cx| {
                if v.sheet
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &sheet))
                    && key == (v.position.active, v.position.anchor)
                {
                    v.copied(result, cx);
                }
            });
        })
        .detach();
    }

    fn copied(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        self.feedback = Some(text.is_some());
        if let Some(text) = text {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &self.sheet {
            self.position.active = Address(s.rows.saturating_sub(1), s.cols.saturating_sub(1));
            self.position.anchor = Address(0, 0);
            self.feedback = None;
            cx.notify();
            cx.stop_propagation();
        }
    }
}

impl Render for Workbook {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme();
        let sheet = self.sheet.clone();
        let body = if let Some(error) = self.error {
            let label = match error {
                Problem::Limit => tr!(SHEET_TOO_LARGE),
                Problem::Timeout => tr!(SHEET_TIMEOUT),
                Problem::Invalid => tr!(SHEET_INVALID),
                Problem::Unavailable => tr!(SHEET_UNAVAILABLE),
                Problem::NoSheets => tr!(SHEET_NONE),
            };
            div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.))
                .text_color(rgb(t.subtle))
                .child(label)
                .child(
                    text_button("sheet-retry", tr!(COMMON_RETRY), false).on_click(cx.listener(
                        |v, _, _, cx| {
                            v.load(v.index, cx);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element()
        } else if let Some(s) = &sheet {
            if s.rows == 0 {
                empty(tr!(SHEET_EMPTY)).into_any_element()
            } else {
                let entity = cx.entity();
                div()
                    .id("sheet-grid")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .cursor(if self.resizing {
                        CursorStyle::ResizeLeftRight
                    } else {
                        CursorStyle::Arrow
                    })
                    .on_scroll_wheel(cx.listener(Self::wheel))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.drag = None))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, _| v.drag = None))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                entity.update(cx, |v, cx| v.paint_grid(bounds, window, cx));
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .into_any_element()
            }
        } else {
            empty(tr!(SHEET_LOADING)).into_any_element()
        };
        let Address(row, col) = self.position.active;
        let selected = sheet.as_ref().and_then(|s| s.cell(row, col));
        let value = selected.map_or("", |cell| cell.value);
        let formula = selected.map_or("", |cell| cell.formula);
        let value = &value[..value.floor_char_boundary(2048)];
        let formula = &formula[..formula.floor_char_boundary(1024)];
        let preview = if formula.is_empty() {
            value.to_owned()
        } else {
            let result = if value.is_empty() {
                tr!(SHEET_NO_RESULT)
            } else {
                value
            };
            format!("={}     →     {result}", formula.trim_start_matches('='))
        };
        let status = if let Some(ok) = self.feedback {
            if ok {
                tr!(MARKDOWN_PREVIEW_COPIED)
            } else {
                tr!(SHEET_COPY_LIMIT)
            }
        } else if self.ticket.is_some() {
            tr!(SHEET_READING)
        } else if sheet.as_ref().is_some_and(|s| s.limited) {
            tr!(SHEET_LIMITED)
        } else {
            tr!(SHEET_SAVED)
        };
        div()
            .id("sheet-view")
            .flex()
            .flex_col()
            .min_h_0()
            .min_w_0()
            .flex_1()
            .bg(rgb(t.panel))
            .track_focus(&self.focus)
            .tab_index(0)
            .key_context("Spreadsheet")
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|v, _: &super::DiffCopy, _, cx| v.copy(cx)))
            .on_action(cx.listener(|v, _: &super::DiffSelectAll, _, cx| v.select_all(cx)))
            .on_action(cx.listener(|v, _: &super::app_menu::MenuCopy, _, cx| v.copy(cx)))
            .on_action(cx.listener(|v, _: &super::app_menu::MenuSelectAll, _, cx| v.select_all(cx)))
            .when(sheet.as_ref().is_some_and(|s| s.rows > 0), |root| {
                root.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(10.))
                        .h(px(32. * self.scale))
                        .flex_shrink_0()
                        .border_b_1()
                        .border_color(rgb(t.border))
                        .child(
                            div()
                                .min_w(px(48.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(rgb(t.brand_text))
                                .child(self.position.label()),
                        )
                        .child(div().text_color(rgb(t.subtle)).child("ƒx"))
                        .child(
                            elide(
                                preview[..preview.floor_char_boundary(2048)]
                                    .replace(['\r', '\n'], " "),
                            )
                            .flex_1()
                            .min_w_0(),
                        )
                        .child(
                            icon_button("copy-cells", Icon::Copy, tr!(SHEET_COPY_VALUES))
                                .on_click(cx.listener(|v, _, _, cx| v.copy(cx))),
                        ),
                )
            })
            .child(body)
            .when(!self.names.is_empty(), |root| {
                root.child(
                    div()
                        .flex()
                        .items_center()
                        .border_t_1()
                        .border_color(rgb(t.border))
                        .px(px(8.))
                        .gap(px(4.))
                        .h(px(37. * self.scale))
                        .flex_shrink_0()
                        .when(
                            self.names.len() > 4 || self.tabs.max_offset().x > px(0.),
                            |bar| {
                                bar.children(
                                    [
                                        (false, Icon::ChevronLeft, tr!(SHEET_PREVIOUS)),
                                        (true, Icon::ChevronRight, tr!(SHEET_NEXT)),
                                    ]
                                    .into_iter()
                                    .map(
                                        |(next, icon, label)| {
                                            let index = if next {
                                                self.index + 1
                                            } else {
                                                self.index.saturating_sub(1)
                                            };
                                            let enabled =
                                                index < self.names.len() && index != self.index;
                                            icon_button(
                                                ("sheet-nav", usize::from(next)),
                                                icon,
                                                label,
                                            )
                                            .size(px(22.))
                                            .when(!enabled, |b| b.opacity(0.4))
                                            .when(
                                                enabled,
                                                |b| {
                                                    b.on_click(cx.listener(
                                                        move |v, _, window, cx| {
                                                            v.switch(index, cx);
                                                            v.focus.focus(window, cx);
                                                        },
                                                    ))
                                                },
                                            )
                                        },
                                    ),
                                )
                            },
                        )
                        .child(
                            div()
                                .id("sheet-tabs")
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .gap(px(4.))
                                .overflow_x_scroll()
                                .track_scroll(&self.tabs)
                                .children(self.names.iter().enumerate().map(|(i, n)| {
                                    let active = i == self.index;
                                    div()
                                        .id(("sheet", i))
                                        .role(gpui::Role::Button)
                                        .aria_label(n.clone())
                                        .tab_index(0)
                                        .px(px(10.))
                                        .py(px(4.))
                                        .rounded(px(5.))
                                        .text_size(px(12. * self.scale))
                                        .text_color(rgb(if active { t.brand_text } else { t.text }))
                                        .when(active, |b| {
                                            b.bg(rgb(t.brand_bg))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                        })
                                        .when(!active, |b| b.hover(|s| s.bg(rgb(t.hover))))
                                        .focus_visible(|s| s.bg(rgb(t.active)))
                                        .child(n.clone())
                                        .flex_shrink_0()
                                        .aria_selected(active)
                                        .on_click(cx.listener(move |v, _, window, cx| {
                                            v.switch(i, cx);
                                            v.focus.focus(window, cx);
                                        }))
                                })),
                        )
                        .when_some(sheet.as_ref(), |d, s| {
                            d.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(t.subtle))
                                    .child(tr_format!(SheetSize, rows = s.rows, cols = s.cols)),
                            )
                        }),
                )
            })
            .when(sheet.is_some(), |root| {
                root.child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(24. * self.scale))
                        .px(px(12.))
                        .gap(px(10.))
                        .flex_shrink_0()
                        .border_t_1()
                        .border_color(rgb(t.border))
                        .bg(rgb(t.editor_chrome_bg))
                        .text_size(px(11.5))
                        .text_color(rgb(
                            if self.feedback == Some(false)
                                || sheet.as_ref().is_some_and(|s| s.limited)
                            {
                                t.warning
                            } else {
                                t.subtle
                            },
                        ))
                        .child(
                            elide(status)
                                .id("sheet-status")
                                .flex_1()
                                .min_w_0()
                                .tooltip(tooltip(status.to_owned())),
                        )
                        .when(self.layout.wide(), |d| {
                            d.child(elide(tr!(SHEET_HELP)).max_w(gpui::relative(0.52)))
                        }),
                )
            })
    }
}
