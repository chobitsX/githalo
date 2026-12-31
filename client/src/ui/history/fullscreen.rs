//! The fullscreen commit reader borrows the history selection and tree. Only its
//! viewport, keyboard cursor and last complete presentation are local to it.
use super::*;
use crate::ui::{FullscreenDiffSource, navigation::ColumnDrag};
use gpui::{FocusHandle, UniformListScrollHandle};
use std::collections::VecDeque;
use std::time::Duration;

mod files;
mod revisit;
pub(super) mod text;
use files::Panels;

#[derive(Default)]
pub(in crate::ui) struct Reader {
    session: Option<Box<Session>>,
    returning: Option<Box<Returning>>,
    hidden: bool,
    width: Option<f32>,
    drag: Option<ColumnDrag>,
    panels: Panels,
    dispatching: bool,
    queued: Option<githalo::workspace::HistoryPatchRead>,
}

struct Session {
    target: githalo::worktree::WorktreeTarget,
    browse: u64,
    initial: FileIndex,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    origin: UniformListScrollHandle,
    origin_block: usize,
    scroll: UniformListScrollHandle,
    bar: ListScrollbar,
    rows: files::RowCache,
    cursor: Option<usize>,
    auto_opened: Vec<Section>,
    anchors: VecDeque<(FileIndex, Anchor)>,
    shown: Option<Shown>,
    visits: revisit::Cache,
    layouts: text::LayoutCache,
    pending: Option<u64>,
    delay: Option<gpui::Task<()>>,
    slow: bool,
    drawer: bool,
}

struct Returning {
    selected: FileIndex,
    target: githalo::worktree::WorktreeTarget,
    browse: u64,
    view: Shown,
}

struct Shown {
    request: u64,
    raw: Option<Weak<githalo::diff_encoding::DiffText>>,
    locale: githalo::i18n::Locale,
    index: FileIndex,
    path: PathBuf,
    labels: (String, String),
    patch: Option<Rc<ParsedPatch>>,
    image: Option<githalo::image_diff::Request>,
    scroll: UniformListScrollHandle,
    full: bool,
    ignore: bool,
}

#[derive(Clone, Copy)]
struct Anchor {
    row: usize,
    line: Option<usize>,
    offset: Point<Pixels>,
    row_height: f32,
    horizontal: f32,
    tab_size: u8,
    block: usize,
    split: bool,
    full: bool,
    ignore: bool,
}

impl Shown {
    fn read_only_patch(&self, split: bool, cx: &mut Context<DesktopView>) -> Option<AnyElement> {
        let patch = self.patch.as_ref()?;
        Some(patch.with_file_summary(cx, |_| {
            render_patch_view_with_options(
                "held-commit-patch-lines",
                patch.clone(),
                split,
                &self.scroll,
                &self.labels.0,
                &self.labels.1,
                None,
                None,
                None,
            )
        }))
    }

    fn anchor(&self, split: bool, block: usize) -> Option<Anchor> {
        let patch = self.patch.as_ref()?;
        // Multiple selections can happen before the next layout. A new handle
        // at (0, 0) has not displayed a row yet and cannot replace a saved anchor.
        let state = self.scroll.0.borrow();
        state.last_item_size?;
        if state.deferred_scroll_to_item.is_some() {
            return None;
        }
        let row = first_visible_diff_row(&self.scroll);
        let line = if split {
            patch
                .visible_split_rows
                .get(row)
                .and_then(|i| patch.split_rows.get(*i))
                .and_then(split_number)
        } else {
            patch.lines.get(row).and_then(unified_number)
        };
        Some(Anchor {
            row,
            line,
            offset: state.base_handle.offset(),
            row_height: code_style::row_height_px(),
            horizontal: patch.h_scroll.offset(),
            tab_size: patch.tab_size,
            block,
            split,
            full: self.full,
            ignore: self.ignore,
        })
    }
}

impl Anchor {
    fn restore(
        self,
        patch: &ParsedPatch,
        split: bool,
        w: &Workspace,
        scroll: &UniformListScrollHandle,
    ) -> Option<usize> {
        let same = self.full == w.diff_full_context && self.ignore == w.diff_ignore_whitespace;
        if same
            && self.split == split
            && self.row_height == code_style::row_height_px()
            && self.tab_size == patch.tab_size
        {
            // Preserve partially visible lines. GPUI clamps to the new viewport
            // at layout time, including when the pane width has changed.
            let mut state = scroll.0.borrow_mut();
            state.deferred_scroll_to_item = None;
            state.base_handle.set_offset(self.offset);
            if split {
                patch.h_scroll.0.borrow_mut().offset_x = self.horizontal;
            }
        } else {
            let row = if same {
                patch.map_layout_row(self.row, self.split, split)?
            } else {
                patch.row_for_new_line(self.line?, split, true)?
            };
            scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
        }
        Some(if same { self.block } else { 0 })
    }
}

impl Session {
    fn matches(&self, w: &Workspace) -> bool {
        self.browse == w.browse_request() && w.active_target() == Some(&self.target)
    }

    fn remember(&mut self, split: bool, block: usize) {
        if let Some(shown) = &self.shown
            && let Some(anchor) = shown.anchor(split, block)
        {
            self.anchors.retain(|(f, _)| *f != shown.index);
            self.anchors.push_front((shown.index, anchor));
            self.anchors.truncate(32);
        }
    }
}

impl Reader {
    /// Revisit a completed file or return to the frame held during a read.
    /// The workspace must have resolved the exact immutable Git bytes first.
    pub(super) fn reusable(&mut self, w: &Workspace, index: FileIndex) -> Option<Rc<ParsedPatch>> {
        let session = self.session.as_deref_mut()?;
        if !session.matches(w) || w.diff_error.is_some() || w.diff.is_none() {
            return None;
        }
        if let Some(patch) = session.visits.take(w, index) {
            return Some(patch);
        }
        let pending = session.pending?;
        let old = session.shown.as_ref()?;
        let patch = old.patch.as_ref()?;
        if pending == w.patch_request()
            || old.index != index
            || old.full != w.diff_full_context
            || old.ignore != w.diff_ignore_whitespace
            || old.locale != githalo::i18n::current_locale()
            || patch.tab_size != code_style::tab_size()
            || patch.compact.is_some()
            || patch.context_busy.get().is_some()
            || !Arc::ptr_eq(&old.raw.as_ref()?.upgrade()?, w.diff.as_ref()?)
        {
            return None;
        }
        Some(patch.clone())
    }
}

impl DesktopView {
    fn capture_commit_view(&self, index: FileIndex) -> Option<Shown> {
        let path = self.workspace.selected_file.clone()?;
        let patch = self.history_details.patch_rc();
        let image = self.workspace.image_diff.clone();
        if patch.is_none() && image.is_none() {
            return None;
        }
        Some(Shown {
            request: self.workspace.patch_request(),
            raw: self.workspace.diff.as_ref().map(Arc::downgrade),
            locale: githalo::i18n::current_locale(),
            index,
            labels: self.commit_diff_column_labels(Some(&path)),
            path,
            patch,
            image,
            scroll: self.diff_scroll.clone(),
            full: self.workspace.diff_full_context,
            ignore: self.workspace.diff_ignore_whitespace,
        })
    }

    pub(in crate::ui) fn begin_commit_reader(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let Some(initial) = self.history_details.changes.selected(&self.workspace) else {
            return;
        };
        let mut shown = self
            .capture_commit_view(initial)
            .or_else(|| self.reader.returning.take().map(|r| r.view));
        if let Some(frame) = &mut shown
            && self
                .history_details
                .last_diff_layout
                .get()
                .is_some_and(|(place, split)| place.inline() && !split)
        {
            frame.scroll = self.history_details.inline_scroll.clone();
        }
        let mut session = Session {
            target,
            browse: self.workspace.browse_request(),
            initial,
            focus: cx.focus_handle(),
            previous_focus: w.focused(cx),
            origin: std::mem::take(&mut self.diff_scroll),
            origin_block: self.commit_diff_block_idx,
            scroll: UniformListScrollHandle::new(),
            bar: ListScrollbar::default(),
            rows: Default::default(),
            cursor: None,
            auto_opened: Vec::new(),
            anchors: VecDeque::new(),
            shown,
            visits: revisit::Cache::new(cx),
            layouts: text::LayoutCache::default(),
            pending: None,
            delay: None,
            slow: false,
            drawer: false,
        };
        if let Some(row) = self
            .history_details
            .changes
            .reveal_index(initial, |id| session.auto_opened.push(id))
        {
            session
                .scroll
                .scroll_to_item_strict(row, ScrollStrategy::Center);
        }
        session.remember(
            self.history_details.rendered_split.get(),
            self.commit_diff_block_idx,
        );
        self.reader.session = Some(Box::new(session));
        self.reader.panels = Panels::default();
        self.update_reader_panels(w.viewport_size().width, w, cx);
        self.diff_side_by_side = self.split_for_width(self.reader.panels.body);
    }

    pub(in crate::ui) fn end_commit_reader(&mut self) -> Option<FocusHandle> {
        self.reader.drag = None;
        let s = self.reader.session.take()?;
        if !s.matches(&self.workspace) {
            return None;
        }
        let tree = &mut self.history_details.changes;
        let selected = tree.selected(&self.workspace)?;
        if selected == s.initial {
            for section in s.auto_opened.into_iter().rev() {
                tree.toggle(section)
            }
            self.diff_scroll = s.origin;
            self.commit_diff_block_idx = s.origin_block;
        } else if let Some(row) = tree.location(selected) {
            self.change_scroll
                .scroll_to_item(row, ScrollStrategy::Nearest);
            self.history_details.preview.follow(row);
        }
        // Leaving during a read must not relabel the held file as the requested
        // one. Bind the old presentation to the return destination separately.
        if (s.pending.is_some()
            || self
                .fullscreen_restore_full_context
                .is_some_and(|full| full != self.workspace.diff_full_context))
            && let Some(view) = s
                .shown
                .filter(|v| v.index.group == selected.group && v.patch.is_some())
        {
            self.reader.returning = Some(Box::new(Returning {
                selected,
                target: s.target,
                browse: s.browse,
                view,
            }));
        }
        s.previous_focus
    }

    pub(super) fn returning_patch(
        &self,
        split: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ret = self.reader.returning.as_ref()?;
        let old = &ret.view;
        Some(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .when(old.index != ret.selected, |d| {
                    d.child(
                        div()
                            .h(rems(1.625))
                            .flex_shrink_0()
                            .px(px(7.))
                            .gap(px(6.))
                            .flex()
                            .items_center()
                            .bg(rgb(theme().sidebar_bg))
                            .text_size(rems(0.72))
                            .text_color(rgb(theme().muted))
                            .child(div().flex_shrink_0().child(tr!(LOG_READER_SHOWING)))
                            .child(
                                elide(old.path.display().to_string())
                                    .min_w_0()
                                    .flex_1()
                                    .text_ellipsis_middle(),
                            ),
                    )
                })
                .child(old.read_only_patch(split, cx)?)
                .child(div().absolute().inset_0().occlude())
                .into_any_element(),
        )
    }

    pub(in crate::ui) fn sync_commit_reader(&mut self, cx: &mut Context<Self>) {
        if let Some(ret) = &self.reader.returning
            && (ret.browse != self.workspace.browse_request()
                || self.workspace.active_target() != Some(&ret.target)
                || self.fullscreen_diff.is_some()
                || (!self.workspace.diff_loading && !self.history_details.patch_loader.pending())
                || self.history_details.changes.selected(&self.workspace) != Some(ret.selected))
        {
            self.reader.returning = None;
        }
        let Some(s) = self.reader.session.as_ref() else {
            return;
        };
        if self.fullscreen_diff != Some(FullscreenDiffSource::Commit)
            || !s.matches(&self.workspace)
            || self.workspace.selected_file.is_none()
        {
            self.reader.session = None;
            self.reader.drag = None;
            self.fullscreen_pending_line = None;
            if self.fullscreen_diff == Some(FullscreenDiffSource::Commit) {
                self.fullscreen_diff = None;
                if let Some(original) = self.fullscreen_restore_full_context.take() {
                    self.workspace.diff_full_context = original;
                }
            }
            return;
        }
        let tag = self.workspace.patch_request();
        let Some(index) = self.history_details.changes.selected(&self.workspace) else {
            return;
        };
        let pending = self.workspace.diff_loading
            || self.history_details.patch_loader.pending()
            || self
                .workspace
                .image_diff
                .as_ref()
                .is_some_and(|r| !self.images.diff_ready(r, cx));
        if pending {
            let s = self.reader.session.as_mut().unwrap();
            if s.pending == Some(tag) {
                return;
            }
            if s.shown
                .as_ref()
                .is_some_and(|v| v.index.group != index.group)
            {
                s.shown = None;
            }
            s.pending = Some(tag);
            s.slow = false;
            s.delay = Some(cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(160))
                    .await;
                let _ = view.update(cx, |v, cx| {
                    if let Some(s) = &mut v.reader.session
                        && s.pending == Some(tag)
                    {
                        s.slow = true;
                        cx.notify();
                    }
                });
            }));
            return;
        }
        if s.pending.is_none()
            && s.shown.as_ref().is_some_and(|v| {
                v.request == tag
                    && v.patch.as_ref().map(Rc::as_ptr)
                        == self.history_details.patch.as_ref().map(Rc::as_ptr)
                    && Rc::ptr_eq(&v.scroll.0, &self.diff_scroll.0)
            })
        {
            return;
        }
        let latest = self.capture_commit_view(index);
        let s = self.reader.session.as_mut().unwrap();
        let auto_position = s
            .shown
            .as_ref()
            .is_none_or(|v| v.index != index || !Rc::ptr_eq(&v.scroll.0, &self.diff_scroll.0));
        let options_changed = s.shown.as_ref().is_some_and(|v| {
            v.index == index
                && (v.full != self.workspace.diff_full_context
                    || v.ignore != self.workspace.diff_ignore_whitespace)
        });
        if options_changed {
            s.remember(
                self.history_details.rendered_split.get(),
                self.commit_diff_block_idx,
            );
        }
        s.delay = None;
        s.pending = None;
        s.slow = false;
        if let Some(shown) = &latest
            && let Some(patch) = &shown.patch
            && (auto_position || options_changed)
            && self.fullscreen_pending_line.is_none()
        {
            let split = self.diff_side_by_side;
            let saved = s
                .anchors
                .iter()
                .find(|(f, _)| *f == index)
                .and_then(|(_, a)| a.restore(patch, split, &self.workspace, &self.diff_scroll));
            let first = if split {
                patch.visible_diff_blocks.first().map(|b| b.start_row)
            } else {
                patch.unified_block_rows.first().copied()
            };
            if let Some(block) = saved {
                self.commit_diff_block_idx = block;
            } else if let Some(row) = first {
                self.diff_scroll
                    .scroll_to_item_strict(row.saturating_sub(3), ScrollStrategy::Top);
            }
        }
        if let Some(previous) = &s.shown
            && previous.index != index
        {
            s.visits.park(previous);
        }
        s.shown = latest;
    }

    pub(super) fn pick_history_file(
        &mut self,
        index: FileIndex,
        retry: bool,
        cx: &mut Context<Self>,
    ) {
        let d = &self.history_details;
        let w = &self.workspace;
        if self.data_switching()
            || d.holding
            || w.changes_loading
            || !Arc::ptr_eq(&d.frame.files, &w.changes)
            || !Arc::ptr_eq(&d.frame.parents, &w.parent_changes)
            || self.reader.session.as_ref().is_some_and(|s| !s.matches(w))
        {
            return;
        }
        let old = d.changes.selected(w);
        if (old == Some(index) && (!retry || w.diff_error.is_none()))
            || (retry && old != Some(index))
        {
            return;
        }
        let Some((file, parent)) = d.frame.file(index) else {
            return;
        };
        let path = file.path.clone();
        let oid = parent.map(|g| g.parent_oid.clone());
        if let Some(s) = &mut self.reader.session {
            s.remember(d.rendered_split.get(), self.commit_diff_block_idx);
            if let Some(patch) = d.patch_ref() {
                patch.highlight_owner.take();
            }
            s.auto_opened.clear();
            self.fullscreen_pending_line = None;
        }
        self.snapshot.cancel_reveal();
        self.history_details.cancel_file_location();
        self.cancel_tab_file();
        let parent = index.group.zip(oid.as_deref());
        if let Some(read) = self
            .workspace
            .prepare_history_file(parent, index.source, &path)
        {
            if self.reader.session.is_none() {
                self.workspace.read_history_patch(read);
            } else if self.reader.dispatching {
                self.reader.queued = Some(read);
            } else {
                // Start the first cold selection now. Within one GPUI event
                // cycle only the final subsequent miss may enter the Git pool.
                self.workspace.read_history_patch(read);
                self.reader.dispatching = true;
                let weak = cx.weak_entity();
                cx.defer(move |cx| {
                    let _ = weak.update(cx, |v, _| {
                        v.reader.dispatching = false;
                        if let Some(read) = v.reader.queued.take() {
                            v.workspace.read_history_patch(read);
                        }
                    });
                });
            }
        }
        self.rendered_diff.set(None);
        self.sync_history_view(cx);
        cx.notify();
    }

    pub(super) fn reader_picture(&self) -> bool {
        self.held_commit_view().map_or_else(
            || self.workspace.image_diff.is_some(),
            |old| old.image.is_some(),
        )
    }

    pub(super) fn reader_pending(&self) -> bool {
        self.reader.returning.is_some()
            || self
                .reader
                .session
                .as_ref()
                .is_some_and(|s| s.pending.is_some())
    }

    pub(super) fn reader_patch(&self) -> Option<&ParsedPatch> {
        self.held_commit_view()
            .and_then(|s| s.patch.as_deref())
            .or_else(|| self.history_details.patch_ref())
    }

    fn held_commit_view(&self) -> Option<&Shown> {
        let session = self.reader.session.as_ref()?;
        session.pending?;
        session.shown.as_ref()
    }

    pub(super) fn commit_reader_body(&self, path: &Path, cx: &mut Context<Self>) -> Div {
        let panels = self.reader.panels;
        let width = panels.body;
        let split = self.split_for_width(width);
        if let (Some(session), Some(patch)) = (&self.reader.session, self.reader_patch()) {
            session.layouts.bind(patch);
        }
        // The scrollbar is built before the column header is measured. Seed
        // its geometry from the same body width so the first thumb is correct.
        if split && let Some(patch) = self.reader_patch() {
            patch
                .h_scroll
                .set_view_width(width, SplitActionColumns::NONE.center_width());
        }
        let pending = self.reader_pending();
        let held = self.held_commit_view();
        let content = if let Some(old) = held {
            if let Some(request) = &old.image {
                self.image_preview(request, width < px(580.), cx)
            } else {
                old.read_only_patch(split, cx)
                    .unwrap_or_else(|| pending_rows(5).into_any_element())
            }
        } else if pending {
            pending_rows(5).into_any_element()
        } else {
            self.render_commit_patch_body(split, DiffPlace::Fullscreen, width, path, cx)
        };
        let body = div()
            .flex()
            .flex_col()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .child(content)
            .when(pending, |b| b.child(div().absolute().inset_0().occlude()))
            .when(self.reader.session.as_ref().is_some_and(|s| s.slow), |b| {
                let label = tr_format!(LogReadingSelectedFile, path = path.display());
                b.child(
                    div()
                        .absolute()
                        .top(px(32.))
                        .right(px(16.))
                        .max_w(relative(0.9))
                        .bg(rgb(theme().card))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .rounded(px(5.))
                        .px(px(9.))
                        .py(px(5.))
                        .text_size(px(12.))
                        .child(elide(label).text_ellipsis_middle()),
                )
            });
        let area = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .when(panels.docked(), |d| {
                d.child(self.reader_files(cx)).child(self.reader_sash(cx))
            })
            .child(body)
            .when(panels.drawer, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x06142626))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _, w, cx| {
                                v.dismiss_reader_drawer(w, cx);
                                cx.stop_propagation()
                            }),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .occlude()
                        .shadow_md()
                        .child(self.reader_files(cx)),
                )
            });
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme().panel))
            .child(self.commit_diff_toolbar(
                held.map_or(path, |v| &v.path),
                panels.viewport,
                DiffPlace::Fullscreen,
                cx,
            ))
            .child(area)
    }
}

impl DetailFrame {
    pub(super) fn file(
        &self,
        index: FileIndex,
    ) -> Option<(&ChangedFile, Option<&ParentChangesGroup>)> {
        if let Some(g) = index.group {
            let group = self.parents.get(g)?;
            Some((group.files.get(index.source)?, Some(group)))
        } else {
            Some((self.files.get(index.source)?, None))
        }
    }
}
