//! Shared image comparison for history, working changes and revision previews.
use githalo::{
    image_diff::{Decoded, Problem, Request, Side, Version},
    tr, tr_format,
};
use gpui::{
    AnyElement, Bounds, ContentMask, Context, CursorStyle, Div, HitboxBehavior, MouseButton,
    Pixels, Point, RenderImage, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::DesktopView;
use super::components::*;
use super::file_viewer::format_bytes;

const CACHE_BYTES: usize = 64 * 1024 * 1024;
const CACHE_PAIRS: usize = 6;

struct Picture {
    texture: Arc<RenderImage>,
    width: u32,
    height: u32,
    bits: u16,
    format: &'static str,
    bytes: usize,
}

impl Picture {
    fn new(data: Decoded) -> Self {
        let texture = Arc::new(RenderImage::new(vec![image::Frame::new(data.pixels)]));
        Self {
            texture,
            width: data.width,
            height: data.height,
            bits: data.bits,
            format: data.format,
            bytes: data.bytes,
        }
    }
    fn description(&self) -> String {
        tr_format!(
            ImageDiffInfo,
            width = self.width,
            height = self.height,
            format = self.format,
            bits = self.bits,
            size = format_bytes(self.bytes as u64)
        )
    }
}

type Loaded = Result<Picture, Problem>;
#[derive(Default)]
struct Pair {
    before: Option<Loaded>,
    after: Option<Loaded>,
}

impl Pair {
    fn pictures(&self) -> impl Iterator<Item = &Picture> {
        self.before
            .iter()
            .chain(&self.after)
            .filter_map(|v| v.as_ref().ok())
    }
    fn bounds(&self) -> (f32, f32) {
        self.pictures().fold((1., 1.), |(w, h), p| {
            (w.max(p.width as f32), h.max(p.height as f32))
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Diff,
    File,
}

struct Entry {
    view: View,
    key: Request,
    used: Cell<bool>,
    slow: Cell<bool>,
    pair: RefCell<Option<Rc<Pair>>>,
    task: RefCell<Option<gpui::Task<()>>>,
    controls: Rc<Controls>,
}

// The permit follows the actual synchronous decoder, even if a newer
// selection drops the foreground task while the decoder is still running.
struct DecodePermit(async_channel::Receiver<()>);

impl Drop for DecodePermit {
    fn drop(&mut self) {
        let _ = self.0.try_recv();
    }
}

pub(super) struct Images {
    gate: (async_channel::Sender<()>, async_channel::Receiver<()>),
    previous: RefCell<Weak<Entry>>,
    previous_file: RefCell<Weak<Entry>>,
    entries: RefCell<VecDeque<Rc<Entry>>>,
    working: RefCell<(std::sync::Weak<githalo::staging::ChangeDiff>, u64)>,
}

impl Default for Images {
    fn default() -> Self {
        Self {
            gate: async_channel::bounded(1),
            previous: Default::default(),
            previous_file: Default::default(),
            entries: Default::default(),
            working: Default::default(),
        }
    }
}

impl Images {
    // Drop GPU atlas handles as well as CPU data. The visible comparison is
    // pinned. Superseded requests hold only a weak reference to their slot.
    pub(super) fn begin_frame(
        &self,
        fullscreen_image: Option<&Request>,
        mut release: impl FnMut(Arc<RenderImage>),
    ) {
        for slot in [&self.previous, &self.previous_file] {
            let mut previous = slot.borrow_mut();
            if !previous.upgrade().is_some_and(|e| e.used.get()) {
                *previous = Weak::new();
            }
        }
        let mut bytes = 0;
        let mut count = 0;
        self.entries.borrow_mut().retain(|entry| {
            let visible = entry.used.replace(false);
            let value = entry.pair.borrow();
            let Some(pair) = value.as_ref() else {
                // The fullscreen reader paints the last complete file while its
                // replacement decodes. Keep that exact request through redraws.
                return visible
                    || (entry.view == View::Diff && fullscreen_image == Some(&entry.key));
            };
            let weight = pair
                .pictures()
                .map(|img| img.texture.as_bytes(0).map_or(0, <[u8]>::len))
                .sum::<usize>();
            if !visible
                && ((entry.view == View::Diff && entry.key.generation != 0)
                    || count >= CACHE_PAIRS
                    || bytes + weight > CACHE_BYTES
                    || pair.before.as_ref().is_some_and(Result::is_err)
                    || pair.after.as_ref().is_some_and(Result::is_err))
            {
                for image in pair.pictures() {
                    release(image.texture.clone());
                }
                return false;
            }
            count += 1;
            bytes += weight;
            true
        });
    }

    pub(super) fn working(&self, diff: &Arc<githalo::staging::ChangeDiff>) -> Option<Request> {
        let mut preview = self.working.borrow_mut();
        let weak = Arc::downgrade(diff);
        if !weak.ptr_eq(&preview.0) {
            preview.0 = weak;
            preview.1 = preview.1.wrapping_add(1).max(1);
        }
        Request::working(diff, preview.1)
    }

    pub(super) fn diff_ready(&self, request: &Request, cx: &mut Context<DesktopView>) -> bool {
        self.get(request, View::Diff, cx).pair.borrow().is_some()
    }

    fn get(&self, request: &Request, view: View, cx: &mut Context<DesktopView>) -> Rc<Entry> {
        let mut entries = self.entries.borrow_mut();
        if let Some(pos) = entries
            .iter()
            .position(|entry| entry.view == view && entry.key == *request)
        {
            let hit = entries.remove(pos).unwrap();
            hit.used.set(true);
            entries.push_front(hit.clone());
            return hit;
        }
        let entry = Rc::new(Entry {
            view,
            key: request.clone(),
            used: Cell::new(true),
            slow: Cell::new(false),
            pair: Default::default(),
            task: Default::default(),
            controls: Rc::new(Controls::default()),
        });
        let weak = Rc::downgrade(&entry);
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(160))
                .await;
            if let Some(entry) = weak.upgrade()
                && entry.pair.borrow().is_none()
                && entry.used.get()
            {
                entry.slow.set(true);
                let _ = view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        let weak = Rc::downgrade(&entry);
        let source = request.clone();
        let (acquire, release) = self.gate.clone();
        let executor = cx.background_executor().clone();
        // Coalesce keyboard navigation before starting a potentially large decode.
        let task = cx.spawn(async move |view, cx| {
            executor.timer(std::time::Duration::from_millis(12)).await;
            if acquire.send(()).await.is_err() {
                return;
            }
            let permit = DecodePermit(release);
            let result = executor
                .spawn(async move {
                    let _permit = permit;
                    let read = |side: &Side| side.load(&source.target.root).map(Picture::new);
                    Pair {
                        before: source.before.as_ref().map(read),
                        after: source.after.as_ref().map(read),
                    }
                })
                .await;
            if let Some(entry) = weak.upgrade() {
                *entry.pair.borrow_mut() = Some(Rc::new(result));
                let _ = view.update(cx, |v, cx| {
                    if v.workspace.image_diff.as_ref() == Some(&entry.key) {
                        v.sync_commit_reader(cx);
                    }
                    cx.notify();
                });
            }
        });
        *entry.task.borrow_mut() = Some(task);
        entries.push_front(entry.clone());
        entry
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Pan(Point<Pixels>),
    Divider,
}

struct Controls {
    wipe: Cell<bool>,
    grid: Cell<bool>,
    ratio: Cell<f32>,
    zoom: Cell<Option<f32>>,
    current: Cell<f32>,
    pan: Cell<(f32, f32)>,
    drag: Cell<Option<Drag>>,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            wipe: Cell::new(false),
            grid: Cell::new(false),
            ratio: Cell::new(0.5),
            zoom: Cell::new(None),
            current: Cell::new(1.),
            pan: Cell::new((0., 0.)),
            drag: Cell::new(None),
        }
    }
}

impl Controls {
    fn reset(&self, zoom: Option<f32>) {
        self.zoom.set(zoom);
        self.pan.set((0., 0.));
        self.drag.set(None);
    }
    fn scale(&self, by: f32) {
        self.scale_at(by, Point::default());
    }

    // The same pixel stays under the pointer on both sides.
    fn scale_at(&self, by: f32, anchor: Point<Pixels>) {
        if by == 1. || !by.is_finite() {
            return;
        }
        let old = self.zoom.get().unwrap_or(self.current.get()).max(0.001);
        let new = (old * by).clamp(0.01, 32.);
        let (x, y) = self.pan.get();
        let (ax, ay) = (f32::from(anchor.x), f32::from(anchor.y));
        self.pan
            .set((ax + (x - ax) * new / old, ay + (y - ay) * new / old));
        self.zoom.set(Some(new));
    }
}

fn message(problem: Problem) -> &'static str {
    match problem {
        Problem::TooLarge => tr!(IMAGE_DIFF_TOO_LARGE),
        Problem::Missing => tr!(IMAGE_DIFF_MISSING),
        Problem::Invalid => tr!(IMAGE_DIFF_INVALID),
        Problem::Unsupported => tr!(IMAGE_DIFF_UNSUPPORTED),
        Problem::Lfs => tr!(IMAGE_DIFF_LFS),
    }
}

fn version_label(side: &Side) -> String {
    match &side.version {
        Version::Commit(oid) => oid.chars().take(8).collect(),
        Version::Index => tr!(COMMIT_INDEX).into(),
        Version::Worktree => tr!(COMMIT_WORKING_TREE).into(),
        Version::Parent(oid, num) => format!("{}^{num}", oid.chars().take(8).collect::<String>()),
    }
}

impl DesktopView {
    fn image_zoom_controls(&self, controls: &Rc<Controls>, cx: &mut Context<Self>) -> Div {
        let t = theme();
        let mut tools = div().flex().items_center().flex_shrink_0().gap(px(3.));
        for (id, kind, label, factor) in [
            ("image-zoom-out", Icon::Minus, tr!(IMAGE_DIFF_ZOOM_OUT), 0.8),
            ("image-zoom-in", Icon::Add, tr!(IMAGE_DIFF_ZOOM_IN), 1.25),
        ] {
            let c = controls.clone();
            tools = tools.child(
                icon_button(id, kind, label)
                    .size(px(22.))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        c.scale(factor);
                        cx.notify();
                    })),
            );
        }
        for (id, caption, tip, scale) in [
            ("image-actual", "1:1", tr!(IMAGE_DIFF_ACTUAL_SIZE), Some(1.)),
            (
                "image-fit",
                tr!(IMAGE_DIFF_FIT),
                tr!(IMAGE_DIFF_FIT_TITLE),
                None,
            ),
        ] {
            let c = controls.clone();
            tools = tools.child(
                text_button(id, caption, false)
                    .h(px(22.))
                    .px(px(5.))
                    .text_size(px(11.))
                    .aria_label(tip)
                    .tooltip(tooltip(tip.to_owned()))
                    .selected(c.zoom.get() == scale)
                    .when(c.zoom.get() == scale, |b| {
                        b.border_color(rgb(t.brand_border))
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        c.reset(scale);
                        cx.notify();
                    })),
            );
        }
        let grid = controls.grid.get();
        let c = controls.clone();
        tools = tools.child(
            text_button("image-grid", "", false)
                .gap_0()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            let ink = if grid { t.brand_text } else { t.muted };
                            for row in 0..4 {
                                for col in (row % 2..4).step_by(2) {
                                    let pos = bounds.origin
                                        + point(px(col as f32 * 3.), px(row as f32 * 3.));
                                    window.paint_quad(fill(
                                        Bounds::new(pos, size(px(3.), px(3.))),
                                        rgb(ink),
                                    ));
                                }
                            }
                        },
                    )
                    .size(px(12.)),
                )
                .h(px(22.))
                .w(px(23.))
                .px_0()
                .text_size(px(15.))
                .aria_label(tr!(IMAGE_DIFF_GRID))
                .tooltip(tooltip(tr!(IMAGE_DIFF_GRID).to_owned()))
                .when(grid, |d| {
                    d.bg(rgb(t.brand_bg)).text_color(rgb(t.brand_text))
                })
                .on_click(cx.listener(move |_, _, _, cx| {
                    c.grid.set(!grid);
                    cx.notify();
                })),
        );

        tools
    }

    /// A single file has no added/deleted status. Put its metadata and
    /// controls into the host toolbar and use all remaining space for pixels.
    pub(super) fn file_image_preview(
        &self,
        target: &githalo::worktree::WorktreeTarget,
        side: Side,
        generation: u64,
        cx: &mut Context<Self>,
    ) -> (Div, AnyElement) {
        let request = Request {
            target: target.clone(),
            before: None,
            after: Some(side),
            generation,
        };
        let current = self.images.get(&request, View::File, cx);
        let pending = current.pair.borrow().is_none();
        let previous = self.images.previous_file.borrow().upgrade().filter(|e| {
            pending
                && e.key.target == request.target
                && e.key.after.as_ref().map(|s| &s.version)
                    == request.after.as_ref().map(|s| &s.version)
        });
        let hold = previous.is_some();
        let entry = previous.as_ref().unwrap_or(&current);
        entry.used.set(true);
        let pair = entry.pair.borrow().clone().unwrap_or_default();
        let mut label = String::new();
        let body = match &pair.after {
            Some(Ok(pic)) => {
                if let Some(old) = previous.as_ref().and_then(|e| e.key.after.as_ref()) {
                    let name = old.path.file_name().unwrap_or_default().to_string_lossy();
                    label = tr_format!(ImageDiffPrevious, name);
                } else {
                    *self.images.previous_file.borrow_mut() = Rc::downgrade(&current);
                    label = pic.description();
                }
                picture_area(pair.clone(), entry.controls.clone(), false, false)
            }
            Some(Err(error)) => empty(message(*error)),
            None => div().flex_1(),
        };
        let tools = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .text_size(px(11.5))
            .text_color(rgb(theme().muted))
            .child(
                elide(label.clone())
                    .flex_1()
                    .id("image-file-metadata")
                    .tooltip(tooltip(label)),
            )
            .when(pending && current.slow.get(), |d| {
                d.child(elide(tr!(IMAGE_DIFF_LOADING)))
            })
            .child(self.image_zoom_controls(&current.controls, cx));
        let body = body.when(hold, |d| d.child(div().absolute().inset_0().occlude()));
        (tools, body.into_any_element())
    }

    pub(super) fn image_preview(
        &self,
        request: &Request,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = self.images.get(request, View::Diff, cx);
        // Keep a read-only, explicitly labelled snapshot during same-worktree
        // history navigation. Never carry mutable index / disk previews across.
        let pending = entry.pair.borrow().is_none();
        let history = self.workspace.image_diff.as_ref() == Some(request);
        let previous = if history && pending {
            self.images
                .previous
                .borrow()
                .upgrade()
                .filter(|e| e.key.target == request.target)
        } else {
            None
        };
        let hold = previous.is_some();
        let slow = entry.slow.get() && pending;
        let entry = previous.unwrap_or(entry);
        entry.used.set(true);
        let request = &entry.key;
        let pair = entry.pair.borrow().clone().unwrap_or_default();
        if history && !pending && pair.pictures().next().is_some() {
            *self.images.previous.borrow_mut() = Rc::downgrade(&entry);
        }
        let controls = entry.controls.clone();
        let both = request.before.is_some() && request.after.is_some();
        let can_wipe = pair.pictures().count() == 2 || (both && pending && !hold);
        let wipe = can_wipe && controls.wipe.get();
        let t = theme();
        let mut tools = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(32.))
            .gap(px(3.))
            .px(px(6.))
            .border_b_1()
            .border_color(rgb(t.border))
            .bg(rgb(t.sidebar_bg));
        if can_wipe {
            let c = controls.clone();
            let label = if wipe {
                tr!(IMAGE_DIFF_PAIR)
            } else {
                tr!(IMAGE_DIFF_WIPE)
            };
            tools = tools.child(
                text_button("image-view-mode", label, false)
                    .h(px(22.))
                    .px(px(6.))
                    .text_size(px(11.))
                    .tooltip(tooltip(tr!(IMAGE_DIFF_WIPE_TITLE).to_owned()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        c.wipe.set(!wipe);
                        c.ratio.set(0.5);
                        c.reset(None);
                        cx.notify();
                    })),
            );
        }
        if hold {
            let file = request
                .after
                .as_ref()
                .or(request.before.as_ref())
                .expect("a displayed image has a source");
            let name = file.path.file_name().unwrap_or_default().to_string_lossy();
            tools = tools.child(
                elide(tr_format!(ImageDiffPrevious, name))
                    .text_size(px(11.))
                    .text_color(rgb(t.muted)),
            );
        } else if !compact {
            tools = tools.child(
                elide(if wipe {
                    tr!(IMAGE_DIFF_WIPE_TITLE)
                } else {
                    tr!(IMAGE_DIFF_PAN)
                })
                .ml(px(5.))
                .text_size(px(11.))
                .text_color(rgb(t.muted))
                .min_w_0(),
            );
        }
        tools = tools.child(div().flex_1());
        if slow {
            tools = tools.child(
                elide(tr!(IMAGE_DIFF_LOADING))
                    .text_size(px(11.))
                    .text_color(rgb(t.muted)),
            );
        }
        tools = tools.child(self.image_zoom_controls(&controls, cx));

        let mut content = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(compact, |d| d.flex_col());
        for (is_old, side, image) in [
            (true, &request.before, &pair.before),
            (false, &request.after, &pair.after),
        ] {
            let Some(side) = side.as_ref() else {
                continue;
            };
            let title = match (both, is_old) {
                (true, true) => tr!(IMAGE_DIFF_BEFORE),
                (true, false) => tr!(IMAGE_DIFF_AFTER),
                (false, true) => tr!(IMAGE_DIFF_DELETED),
                (false, false) => tr!(IMAGE_DIFF_ADDED),
            };
            let pic = image.as_ref().and_then(|r| r.as_ref().ok());
            let info = pic.map_or_else(String::new, Picture::description);
            let label = version_label(side);
            let hint = format!("{label}  {}  {info}", side.path.display());
            let head = div()
                .id(if is_old {
                    "image-before"
                } else {
                    "image-after"
                })
                .flex()
                .items_center()
                .h(px(26.))
                .min_w_0()
                .flex_shrink_0()
                .gap(px(6.))
                .px(px(8.))
                .text_size(px(11.))
                .bg(rgb(t.chrome))
                .border_b_1()
                .border_color(rgb(t.border))
                .tooltip(tooltip(hint.clone()))
                .aria_label(hint)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(if is_old { t.muted } else { t.brand_text }))
                        .child(title),
                )
                .child(elide(label).text_color(rgb(t.text)).flex_shrink_0())
                .child(
                    elide(if compact {
                        pic.map_or_else(String::new, |i| {
                            format!("{} × {}  {}", i.width, i.height, i.format)
                        })
                    } else {
                        info
                    })
                    .min_w_0()
                    .flex_1()
                    .text_right()
                    .text_color(rgb(t.muted)),
                );
            let mut pane = div()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .when(both && !is_old && !compact, |p| {
                    p.border_l_1().border_color(rgb(t.border))
                })
                .when(both && !is_old && compact, |p| {
                    p.border_t_1().border_color(rgb(t.border))
                })
                .child(head);
            if !wipe {
                pane = match image {
                    Some(Ok(_)) => {
                        pane.child(picture_area(pair.clone(), controls.clone(), is_old, false))
                    }
                    Some(Err(reason)) => pane.child(empty(message(*reason))),
                    None => pane.child(div().flex_1()),
                };
            }
            content = content.child(pane);
        }
        let layout = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .bg(rgb(t.panel))
            .child(tools);
        let layout = if wipe {
            layout
                .child(content.flex_none().h(px(if compact { 52. } else { 26. })))
                .child(picture_area(pair, controls, true, true))
        } else {
            layout.child(content)
        };
        layout
            .relative()
            .when(hold, |d| d.child(div().absolute().inset_0().occlude()))
            .into_any_element()
    }
}

// Share the hit area between cursor feedback and the start of a swipe.
fn divider_bounds(area: Bounds<Pixels>, ratio: f32) -> Bounds<Pixels> {
    let x = area.left() + area.size.width * ratio;
    Bounds::new(
        point(x - px(12.), area.top()),
        size(px(24.), area.size.height),
    )
    .intersect(&area)
}

fn picture_cursor(can_pan: bool, dragging: Option<Drag>) -> CursorStyle {
    match dragging {
        Some(Drag::Divider) => CursorStyle::ResizeLeftRight,
        Some(Drag::Pan(_)) => CursorStyle::ClosedHand,
        None if can_pan => CursorStyle::OpenHand,
        None => CursorStyle::Arrow,
    }
}

fn picture_area(pair: Rc<Pair>, controls: Rc<Controls>, old: bool, wipe: bool) -> Div {
    let area = Rc::new(Cell::new(Bounds::default()));
    let (bounds_cell, drag_area) = (area.clone(), area.clone());
    let (wheel_area, pinch_area) = (area.clone(), area.clone());
    let pinch = controls.clone();
    let ratio = controls.ratio.get();
    let draggable = Rc::new(Cell::new(false));
    let can_pan = draggable.clone();
    let (paint, down, movement, up, wheel) = (
        controls.clone(),
        controls.clone(),
        controls.clone(),
        controls.clone(),
        controls.clone(),
    );
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .relative()
        .overflow_hidden()
        .child(
            canvas(
                move |bounds, window, _| {
                    let image = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    let divider = wipe.then(|| {
                        window.insert_hitbox(divider_bounds(bounds, ratio), HitboxBehavior::Normal)
                    });
                    (image, divider)
                },
                move |bounds, (image, divider), window, _| {
                    bounds_cell.set(bounds);
                    let movable = paint_pair(window, bounds, &pair, &paint, old, wipe);
                    can_pan.set(movable);
                    let drag = paint.drag.get();
                    window.set_cursor_style(picture_cursor(movable, drag), &image);
                    if let Some(divider) = divider
                        && drag.is_none()
                    {
                        window.set_cursor_style(CursorStyle::ResizeLeftRight, &divider);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .on_scroll_wheel(move |event, window, cx| {
            let dy = f32::from(event.delta.pixel_delta(px(16.)).y);
            if dy == 0. {
                return;
            }
            wheel.scale_at(
                (dy * 0.007).clamp(-0.4, 0.4).exp(),
                event.position - wheel_area.get().center(),
            );
            window.refresh();
            cx.stop_propagation();
        })
        .on_pinch(move |event, window, cx| {
            pinch.scale_at(
                (1. + event.delta).max(0.1),
                event.position - pinch_area.get().center(),
            );
            window.refresh();
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            let rect = area.get();
            if event.click_count >= 2 {
                down.reset(if down.zoom.get().is_none() {
                    Some(1.)
                } else {
                    None
                });
            } else if wipe && divider_bounds(rect, down.ratio.get()).contains(&event.position) {
                down.drag.set(Some(Drag::Divider));
            } else if draggable.get() {
                down.drag.set(Some(Drag::Pan(event.position)));
            } else {
                return;
            }
            window.refresh();
            cx.stop_propagation();
        })
        .on_mouse_move(move |event, window, _| {
            if event.pressed_button != Some(MouseButton::Left) {
                if movement.drag.take().is_some() {
                    window.refresh();
                }
                return;
            }
            match movement.drag.get() {
                Some(Drag::Pan(start)) => {
                    let (x, y) = movement.pan.get();
                    movement.pan.set((
                        x + f32::from(event.position.x - start.x),
                        y + f32::from(event.position.y - start.y),
                    ));
                    movement.drag.set(Some(Drag::Pan(event.position)));
                }
                Some(Drag::Divider) => {
                    let rect = drag_area.get();
                    movement.ratio.set(
                        (f32::from(event.position.x - rect.left())
                            / f32::from(rect.size.width).max(1.))
                        .clamp(0.01, 0.99),
                    );
                }
                None => return,
            }
            window.refresh();
        })
        .on_mouse_up(MouseButton::Left, move |_, window, _| {
            if up.drag.take().is_some() {
                window.refresh();
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, _| {
            if controls.drag.take().is_some() {
                window.refresh();
            }
        })
}

fn paint_pair(
    window: &mut Window,
    area: Bounds<Pixels>,
    pair: &Pair,
    controls: &Controls,
    old: bool,
    wipe: bool,
) -> bool {
    let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
    if w <= 1. || h <= 1. {
        return false;
    }
    let (max_w, max_h) = pair.bounds();
    let dpi = window.scale_factor();
    let fit = ((w - 20.) / max_w).min((h - 20.) / max_h).clamp(0.001, 1.);
    let scale = controls.zoom.get().map_or(fit, |z| z / dpi);
    controls.current.set(scale * dpi);
    let (x, y) = controls.pan.get();
    let dx = ((max_w * scale - w) / 2. + 10.).max(0.);
    let dy = ((max_h * scale - h) / 2. + 10.).max(0.);
    let (x, y) = (x.clamp(-dx, dx), y.clamp(-dy, dy));
    controls.pan.set((x, y));
    let mid = area.center() + point(px(x), px(y));
    let at = area.left() + px(w * controls.ratio.get());
    let paint = |window: &mut Window, which: bool, clip: Bounds<Pixels>| {
        let Some(Ok(pic)) = (if which { &pair.before } else { &pair.after }) else {
            return;
        };
        let dims = size(px(pic.width as f32 * scale), px(pic.height as f32 * scale));
        let bounds = Bounds::new(mid - point(dims.width / 2., dims.height / 2.), dims);
        let clip = clip.intersect(&bounds);
        if clip.size.width <= px(0.) || clip.size.height <= px(0.) {
            return;
        }
        window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
            if controls.grid.get() {
                // Bound the number of quads regardless of zoom or image size.
                let cell = (w / 64.).max(h / 48.).max(12.);
                let cols = (w / cell).ceil() as usize;
                let rows = (h / cell).ceil() as usize;
                window.paint_quad(fill(clip, rgb(theme().card)));
                for row in 0..rows {
                    for col in ((row % 2)..cols).step_by(2) {
                        let origin =
                            area.origin + point(px(col as f32 * cell), px(row as f32 * cell));
                        window.paint_quad(fill(
                            Bounds::new(origin, size(px(cell), px(cell))),
                            rgb(theme().border),
                        ));
                    }
                }
            }
            let _ = window.paint_image(
                bounds,
                bounds,
                Default::default(),
                pic.texture.clone(),
                0,
                false,
            );
        });
    };
    if wipe {
        paint(
            window,
            true,
            Bounds::from_corners(area.origin, point(at, area.bottom())),
        );
        paint(
            window,
            false,
            Bounds::from_corners(point(at, area.top()), area.bottom_right()),
        );
        window.paint_quad(fill(
            Bounds::new(
                point(at - px(1.), area.top()),
                size(px(2.), area.size.height),
            ),
            rgb(theme().brand),
        ));
        window.paint_quad(
            fill(
                Bounds::new(
                    point(at - px(4.), area.center().y - px(16.)),
                    size(px(8.), px(32.)),
                ),
                rgb(theme().brand),
            )
            .corner_radii(gpui::Corners::all(px(4.))),
        );
    } else {
        paint(window, old, area);
    }
    dx > 0.5 || dy > 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_keeps_only_the_selected_decode_while_painting_an_older_file() {
        use githalo::worktree::{WorktreeId, WorktreeTarget};

        let images = Images::default();
        let request = Request {
            target: WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root: "sample".into(),
                path_revision: 1,
            },
            before: None,
            after: Some(Side {
                version: Version::Commit("a".repeat(40)),
                path: "docs/preview.png".into(),
            }),
            generation: 0,
        };
        let pending = |view, key| {
            Rc::new(Entry {
                view,
                key,
                used: Cell::new(true),
                slow: Cell::new(false),
                pair: Default::default(),
                task: Default::default(),
                controls: Rc::new(Controls::default()),
            })
        };
        let mut other = request.clone();
        other.target.path_revision += 1;
        images.entries.borrow_mut().extend([
            pending(View::Diff, request.clone()),
            pending(View::File, request.clone()),
            pending(View::Diff, other.clone()),
        ]);
        for _ in 0..100 {
            images.begin_frame(Some(&request), |_| unreachable!());
        }
        let entries = images.entries.borrow();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].view == View::Diff);
        assert_eq!(entries[0].key, request);
        drop(entries);
        images.begin_frame(Some(&other), |_| unreachable!());
        assert!(images.entries.borrow().is_empty());
        images
            .entries
            .borrow_mut()
            .push_back(pending(View::Diff, request.clone()));
        images.begin_frame(Some(&request), |_| unreachable!());
        images.begin_frame(None, |_| unreachable!());
        assert!(images.entries.borrow().is_empty());
    }

    #[test]
    fn image_cursor_matches_the_available_gesture() {
        let viewport = Bounds::new(point(px(40.), px(10.)), size(px(400.), px(200.)));
        let divider = divider_bounds(viewport, 0.25);
        assert!(divider.contains(&point(px(140.), px(100.))));
        assert!(!divider.contains(&point(px(170.), px(100.))));
        assert_eq!(picture_cursor(false, None), CursorStyle::Arrow);
        assert_eq!(picture_cursor(true, None), CursorStyle::OpenHand);
        assert_eq!(
            picture_cursor(true, Some(Drag::Pan(viewport.origin))),
            CursorStyle::ClosedHand
        );
        assert_eq!(
            picture_cursor(true, Some(Drag::Divider)),
            CursorStyle::ResizeLeftRight
        );
    }

    #[test]
    fn image_diff_zoom_preserves_pointer_and_reset_clears_drag() {
        let c = Controls::default();
        c.current.set(0.5);
        c.pan.set((10., -20.));
        c.scale_at(2., point(px(100.), px(-60.)));
        assert_eq!(c.zoom.get(), Some(1.));
        assert_eq!(c.pan.get(), (-80., 20.));
        c.scale(1e5);
        assert_eq!(c.zoom.get(), Some(32.));
        c.drag.set(Some(Drag::Divider));
        c.reset(None);
        assert!(c.drag.get().is_none() && c.zoom.get().is_none());
        assert_eq!(c.pan.get(), (0., 0.));
    }
}
