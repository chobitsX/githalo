use super::*;
use crate::ui::branch_compare::with_vertical_scrollbar;
use gpui::KeyDownEvent;

#[derive(Clone, Copy, Default)]
pub(super) struct Panels {
    pub viewport: Pixels,
    pub body: Pixels,
    pub drawer: bool,
    wide: bool,
    width: Pixels,
    sash: Pixels,
    min: Pixels,
    max: Pixels,
}

impl Panels {
    pub fn docked(self) -> bool {
        self.body < self.viewport
    }
    fn layout(reader: &Reader, viewport: Pixels, scale: f32, font: u16, available: bool) -> Self {
        let min = px(208. * scale);
        let sash = px(8. * scale);
        let reserve = px(720f32.max(112. + 46. * font as f32) * scale);
        let wide = viewport
            >= reserve
                + min
                + sash
                + if reader.panels.wide {
                    px(0.)
                } else {
                    px(24. * scale)
                };
        let max = px(360. * scale)
            .min(if wide {
                viewport - reserve - sash
            } else {
                viewport - px(44.)
            })
            .max(min);
        let width = reader
            .drag
            .as_ref()
            .map_or(px(reader.width.unwrap_or(248.) * scale), |d| d.current)
            .round()
            .clamp(min, max);
        let drawer = available && !wide && reader.session.as_ref().is_some_and(|s| s.drawer);
        let body = if wide && available && !reader.hidden {
            viewport - width - sash
        } else {
            viewport
        };
        Self {
            viewport,
            body,
            drawer,
            wide,
            width,
            sash,
            min,
            max,
        }
    }
}

impl Reader {
    pub(in crate::ui) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
    pub(in crate::ui) fn finish_drag(&mut self, scale: f32) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        if let Some(value) = drag.changed_width() {
            self.width = Some(value as f32 / scale);
        }
        true
    }
    pub(in crate::ui) fn move_drag(&mut self, x: Pixels, cx: &mut Context<DesktopView>) -> bool {
        let Some(d) = &mut self.drag else {
            return false;
        };
        let next = d.requested(x).clamp(self.panels.min, self.panels.max);
        if next != d.current {
            d.current = next;
            cx.notify();
        }
        true
    }
}

// Keep only a bounded viewport of row views. GPUI reuses painting for stationary
// siblings when a patch, hover or syntax update invalidates the window. Each
// reader owns its own slots; a new comparison never reuses a former file action.
#[derive(Clone, Copy, PartialEq)]
struct RowKey {
    row: ChangeRow,
    index: usize,
    width: Pixels,
    pending: bool,
    light: bool,
    locale: githalo::i18n::Locale,
    scale: u16,
}

// GPUI reuses cached paint operations, but not accessibility nodes. Only
// presentation lives in a cached view. Keep the row, focus and action live.
struct ReaderRow {
    key: RowKey,
    label: SharedString,
    description: SharedString,
    depth: usize,
    file: Option<ChangedFile>,
}

impl ReaderRow {
    fn new(key: RowKey, details: &HistoryDetails) -> Option<Self> {
        let tree = &details.changes;
        let (label, description, depth, file) = match key.row {
            ChangeRow::Directory { id, depth, .. } => {
                let path = tree.directory(id, &details.frame.files)?;
                (
                    file_name(&path),
                    SharedString::from(path.display().to_string()),
                    depth,
                    None,
                )
            }
            ChangeRow::ParentHeader { group_index, .. } => {
                let group = details.frame.parents.get(group_index)?;
                let label = tr_format!(
                    LogChangesParent,
                    parent_index = group.parent_index,
                    short = short_oid(&group.parent_oid),
                    file_count = group.files.len()
                );
                (label.clone(), SharedString::from(label), 0, None)
            }
            row => {
                let index = row.file()?;
                let (file, _) = details.frame.file(index)?;
                let depth = if let ChangeRow::File { depth, .. } = row {
                    depth
                } else {
                    1
                };
                let label = if index.group.is_some() || !tree.has_folders() {
                    file.path.display().to_string()
                } else {
                    file_change::row_name(file)
                };
                (label, file_location(file), depth, Some(file.clone()))
            }
        };
        Some(Self {
            key,
            label: label.into(),
            description,
            depth,
            file,
        })
    }
}

impl gpui::Render for ReaderRow {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let max_depth = ((f32::from(self.key.width) - 144.) / 15.).max(0.) as usize;
        let line = file_row(self.depth.min(max_depth))
            .overflow_hidden()
            .text_size(rems(0.8125));
        let name = elide(self.label.clone())
            .min_w_0()
            .flex_1()
            .text_ellipsis_middle();
        if let Some((kind, expanded)) = self.key.row.section() {
            let line = line.child(icon(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                theme().subtle,
            ));
            match kind {
                Section::Parent(_) => line.child(icon(Icon::Branch, theme().brand_text)),
                Section::Folder(_) => line.child(folder_type_icon(&self.label, expanded)),
            }
            .child(name)
        } else if let Some(file) = &self.file {
            line.child(optional_icon(None, theme().subtle))
                .child(file_type_icon(&file.path))
                .child(name)
                .when(self.key.pending, |b| {
                    b.child(div().size(px(5.)).rounded_full().bg(rgb(theme().brand)))
                })
                .child(change_badge(file))
        } else {
            line
        }
    }
}

type RowSlot = Option<(RowKey, gpui::Entity<ReaderRow>)>;

#[derive(Default)]
pub(super) struct RowCache(RefCell<Vec<RowSlot>>);

impl RowCache {
    fn get(
        &self,
        key: RowKey,
        details: &HistoryDetails,
        cx: &mut Context<DesktopView>,
    ) -> Option<gpui::Entity<ReaderRow>> {
        let mut entries = self.0.borrow_mut();
        let slot = key.index % 128;
        if entries.len() <= slot {
            entries.resize_with(slot + 1, || None);
        }
        if let Some((last, view)) = &entries[slot]
            && *last == key
        {
            return Some(view.clone());
        }
        let row = ReaderRow::new(key, details)?;
        let view = cx.new(|_| row);
        entries[slot] = Some((key, view.clone()));
        Some(view)
    }
}

impl DesktopView {
    pub(in crate::ui) fn update_reader_panels(
        &mut self,
        viewport: Pixels,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pixels {
        let d = &self.history_details;
        let available = d.changes.total > 1 && self.reader.session.is_some();
        let panels = Panels::layout(
            &self.reader,
            viewport,
            self.ui_scale as f32 / 100.,
            self.code_font_size,
            available,
        );
        if !panels.docked() {
            self.reader.drag = None;
        }
        if let Some(s) = &mut self.reader.session {
            s.drawer = panels.drawer;
            if !panels.docked() && !panels.drawer && s.focus.is_focused(w) {
                self.focus.focus(w, cx)
            }
        }
        self.reader.panels = panels;
        panels.body
    }

    pub(in crate::ui) fn dismiss_reader_drawer(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(s) = &mut self.reader.session
            && s.drawer
        {
            s.drawer = false;
            s.cursor = None;
            self.focus.focus(w, cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    fn locate_reader_file(&mut self) {
        let Some(s) = &mut self.reader.session else {
            return;
        };
        let tree = &mut self.history_details.changes;
        if let Some(index) = tree.selected(&self.workspace)
            && let Some(row) = tree.reveal_index(index, |id| s.auto_opened.push(id))
        {
            s.cursor = None;
            s.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    pub(in crate::ui::history) fn reader_toggle(&self, cx: &mut Context<Self>) -> Control {
        let p = self.reader.panels;
        let open = p.drawer || p.docked();
        let tip = if open {
            tr!(DIFF_PREVIEW_COLLAPSE_CHANGED_FILES)
        } else {
            tr!(DIFF_PREVIEW_EXPAND_CHANGED_FILES)
        };
        let label = p.viewport >= px(800. * self.ui_scale as f32 / 100.);
        div()
            .id("commit-reader-toggle")
            .role(Role::Button)
            .aria_label(tip)
            .aria_expanded(open)
            .tab_index(0)
            .tooltip(tooltip(tip.to_owned()))
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(4.))
            .h(px(24.))
            .px(px(5.))
            .rounded(px(5.))
            .text_size(px(11.5))
            .text_color(rgb(if open {
                theme().brand_text
            } else {
                theme().muted
            }))
            .when(open, |b| b.bg(rgb(theme().brand_bg)))
            .child(control_icon(Icon::PanelLeft))
            .when(label, |b| b.child(tr!(NAV_FILES)))
            .map(Control::tool)
            .on_click(cx.listener(|v, _, w, cx| {
                let Some(s) = &mut v.reader.session else {
                    return;
                };
                if v.reader.panels.wide {
                    v.reader.hidden = !v.reader.hidden;
                } else {
                    s.drawer = !s.drawer;
                }
                if s.drawer || (v.reader.panels.wide && !v.reader.hidden) {
                    s.focus.focus(w, cx);
                    v.locate_reader_file();
                } else {
                    v.focus.focus(w, cx);
                }
                cx.notify();
            }))
    }

    pub(super) fn reader_sash(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        vertical_splitter(
            "commit-reader-sash",
            self.reader.panels.sash,
            tr!(COMMIT_RESIZE_FILES),
            self.reader.dragging(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|v, e: &MouseDownEvent, _, cx| {
                if e.click_count == 2 {
                    v.reader.width = None;
                    v.reader.drag = None;
                } else {
                    v.reader.drag = Some(ColumnDrag::new(e.position.x, v.reader.panels.width));
                }
                cx.stop_propagation();
                cx.notify();
            }),
        )
    }

    pub(in crate::ui::history) fn reader_select(
        &mut self,
        index: FileIndex,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &mut self.reader.session else {
            return;
        };
        if !s.matches(&self.workspace) {
            return;
        }
        s.cursor = None;
        let tree = &mut self.history_details.changes;
        if let Some(row) = tree.reveal_index(index, |_| {}) {
            s.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            self.pick_history_file(index, false, cx);
            cx.notify();
        }
    }

    fn reader_row_action(
        &mut self,
        row: ChangeRow,
        i: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &mut self.reader.session else {
            return;
        };
        if !s.matches(&self.workspace) || self.history_details.changes.row(i) != Some(row) {
            return;
        }
        s.focus.focus(w, cx);
        if let Some((id, _)) = row.section() {
            s.auto_opened.retain(|j| *j != id);
            self.history_details.changes.toggle(id);
            s.cursor = Some(i);
            cx.notify();
        } else if let Some(index) = row.file() {
            self.reader_select(index, cx);
            self.dismiss_reader_drawer(w, cx);
        }
    }

    fn reader_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() || self.overlay.is_some() {
            return;
        }
        let Some(s) = &mut self.reader.session else {
            return;
        };
        let tree = &self.history_details.changes;
        let current = s
            .cursor
            .or_else(|| tree.location(tree.selected(&self.workspace)?))
            .unwrap_or(0);
        let Some(row) = tree.row(current) else { return };
        let key = e.keystroke.key.as_str();
        let next = match key {
            "up" => current.saturating_sub(1),
            "down" => current + 1,
            "home" => 0,
            "end" => tree.len().saturating_sub(1),
            "enter" | "space" | "left" | "right" => {
                if matches!(key, "enter" | "space")
                    || row
                        .section()
                        .is_some_and(|(_, open)| open == (key == "left"))
                {
                    cx.stop_propagation();
                    self.reader_row_action(row, current, w, cx);
                    return;
                }
                if key == "left" {
                    let Some(parent) = tree.enclosing(current) else {
                        return;
                    };
                    parent
                } else if row.section().is_some() {
                    current + 1
                } else {
                    return;
                }
            }
            _ => return,
        };
        cx.stop_propagation();
        let Some(next_row) = tree.row(next) else {
            return;
        };
        if !s.drawer
            && let Some(file) = next_row.file()
        {
            self.reader_select(file, cx);
        } else {
            s.cursor = Some(next);
            s.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub(super) fn reader_files(&self, cx: &mut Context<Self>) -> Div {
        let Some(s) = &self.reader.session else {
            return div();
        };
        let tree = &self.history_details.changes;
        let p = self.reader.panels;
        let expand = !tree.can_collapse();
        let header = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .pl(px(10.))
            .pr(px(4.))
            .h(rems(1.625))
            .flex_shrink_0()
            .text_size(rems(0.73))
            .text_color(rgb(theme().muted))
            .border_b_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().sidebar_bg))
            .child(
                elide(tr!(COMMON_CHANGED_FILES))
                    .font_weight(FontWeight::SEMIBOLD)
                    .min_w_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .pl(px(4.))
                    .child(tree.total.to_string()),
            )
            .child(
                icon_button("commit-reveal-file", Icon::Target, tr!(COMPARE_LOCATE_FILE))
                    .size(rems(1.375))
                    .on_click(cx.listener(|v, _, w, cx| {
                        if let Some(s) = &v.reader.session {
                            s.focus.focus(w, cx);
                        }
                        v.locate_reader_file();
                        cx.notify();
                    })),
            )
            .when(tree.has_folders(), |b| {
                b.child(
                    icon_button(
                        "commit-collapse-folders",
                        if expand {
                            Icon::ExpandAll
                        } else {
                            Icon::CollapseAll
                        },
                        if expand {
                            tr!(BRANCH_MENU_EXPAND_ALL_DIRECTORIES)
                        } else {
                            tr!(BRANCH_MENU_COLLAPSE_ALL_DIRECTORIES)
                        },
                    )
                    .size(rems(1.375))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if let Some(s) = &mut v.reader.session {
                            s.focus.focus(w, cx);
                            s.cursor = None;
                            s.auto_opened.clear();
                            v.history_details.changes.set_expanded(expand);
                            cx.notify();
                        }
                    })),
                )
            })
            .when(p.drawer, |b| {
                b.child(
                    icon_button(
                        "commit-close-drawer",
                        Icon::Close,
                        tr!(DIFF_PREVIEW_COLLAPSE_CHANGED_FILES),
                    )
                    .size(rems(1.375))
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.dismiss_reader_drawer(w, cx);
                    })),
                )
            });
        let list = uniform_list(
            "fullscreen-commit-file-rows",
            tree.len(),
            cx.processor(move |v, range: Range<usize>, w, cx| {
                let Some(s) = v.reader.session.as_ref() else {
                    return Vec::new();
                };
                let tree = &v.history_details.changes;
                let selected = tree.selected(&v.workspace);
                let location = selected.and_then(|file| tree.location(file));
                let cursor = s.cursor.filter(|_| s.focus.is_focused(w));
                range
                    .filter_map(|i| {
                        let row = tree.row(i)?;
                        let active = location == Some(i);
                        let key = RowKey {
                            row,
                            index: i,
                            width: p.width,
                            pending: active && s.pending.is_some(),
                            light: githalo::theme::is_light(),
                            locale: githalo::i18n::current_locale(),
                            scale: v.ui_scale,
                        };
                        let view = s.rows.get(key, &v.history_details, cx)?;
                        let item = view.read(cx);
                        let owner = s.focus.clone();
                        let row_view = div()
                            .id(("reader-row", i))
                            .role(Role::TreeItem)
                            .aria_label(item.label.clone())
                            .aria_description(item.description.clone())
                            .aria_level(item.depth + 1)
                            .tooltip(shared_tooltip(item.description.clone()))
                            .when_some(row.section(), |b, (_, open)| b.aria_expanded(open))
                            .when(row.file().is_some(), |b| b.aria_selected(active))
                            .relative()
                            .w_full()
                            .h(rems(1.625))
                            .rounded(px(4.))
                            .overflow_hidden()
                            .when(active, |r| r.bg(rgb(theme().active)).child(selection_bar()))
                            .when(cursor == Some(i), |r| {
                                r.border_1().border_color(rgb(theme().brand))
                            })
                            .child(view.cached(gpui::StyleRefinement::default().size_full()))
                            .map(|r| Control::row(r, active, true))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                if v.reader.session.as_ref().is_some_and(|s| s.focus == owner) {
                                    v.reader_row_action(row, i, w, cx);
                                }
                            }));
                        Some(row_view.into_any_element())
                    })
                    .collect()
            }),
        )
        .track_scroll(&s.scroll)
        .min_w_0()
        .min_h_0()
        .flex_1()
        .h_full()
        .pl(px(4.))
        .py(px(4.));
        div()
            .w(p.width)
            .h_full()
            .flex_shrink_0()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme().panel))
            .child(header)
            .child(
                with_vertical_scrollbar(list, &s.scroll, &s.bar, "commit-reader-scrollbar")
                    .id("commit-reader-tree")
                    .role(Role::Tree)
                    .aria_label(tr!(LOG_CHANGED_FILES_SELECTED_COMMIT))
                    .track_focus(&s.focus)
                    .tab_index(0)
                    .on_key_down(cx.listener(Self::reader_key)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_minimum_width_recovers_preferences_without_jitter() {
        let mut r = Reader {
            width: Some(342.),
            ..Default::default()
        };
        let place = |r: &Reader, width: f32| Panels::layout(r, px(width), 1., 13, true);
        assert!(!place(&r, 959.).docked());
        r.panels = place(&r, 960.);
        assert!(r.panels.docked());
        assert_eq!(place(&r, 936.).body, px(720.));
        assert!(!place(&r, 935.).docked());
        r.panels = place(&r, 935.);
        assert!(!place(&r, 948.).docked());
        assert_eq!(place(&r, 1320.).width, px(342.));
        assert_eq!(place(&r, 1320.).body, px(970.));
        assert!(!Panels::layout(&r, px(1320.), 1.3, 22, true).docked());
        assert!(!Panels::layout(&r, px(1907.), 1., 13, false).docked());
        r.hidden = true;
        assert_eq!(place(&r, 1907.).body, px(1907.));
    }

    #[test]
    fn reader_clamps_oversize_drags_and_keeps_width_for_clicks() {
        let mut r = Reader::default();
        r.panels = Panels::layout(&r, px(1320.), 1., 13, true);
        assert_eq!(r.panels.width, px(248.));
        r.drag = Some(ColumnDrag::new(px(250.), px(248.)));
        assert!(r.finish_drag(1.));
        assert_eq!(r.width, None);
        let mut drag = ColumnDrag::new(px(250.), px(248.));
        drag.current = px(525.);
        r.drag = Some(drag);
        assert_eq!(Panels::layout(&r, px(1320.), 1., 13, true).width, px(360.));
        assert_eq!(Panels::layout(&r, px(1024.), 1., 13, true).body, px(720.));
    }
}
