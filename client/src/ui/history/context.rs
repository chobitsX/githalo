//! Context controls are part of the existing virtual list. Only an explicit
//! expansion reads a blob. The original compact patch remains the source of
//! all operations and is never replaced in the workspace or its cache.
use super::*;
use crate::ui::change_menu::{CustomMainTabKind, DiffTabSource};
use githalo::history::context::{ContextLines, Direction, Gaps, STEP};
use gpui::UniformListScrollHandle;
use std::cell::OnceCell;
use std::time::Duration;

/// Keep one immutable starting point, never a chain of intermediate patches.
pub(super) struct Compact {
    patch: Rc<ParsedPatch>,
    light: bool,
    // Only undo our own auto-scroll when the reader has not moved on.
    anchor: Option<AnchorRows>,
}

#[derive(Clone, Copy)]
struct AnchorRows {
    split: bool,
    original: usize,
    expanded: usize,
}

impl AnchorRows {
    fn restore(self, split: bool, top: usize) -> Option<usize> {
        (self.split == split && self.expanded == top).then_some(self.original)
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui) enum Mode {
    Compact,
    Full,
    Expanded(Option<u64>),
}

impl From<bool> for Mode {
    fn from(full: bool) -> Self {
        if full { Self::Full } else { Self::Compact }
    }
}

impl Mode {
    pub(in crate::ui) fn history(
        full: bool,
        patch: Option<&ParsedPatch>,
        tab: Option<u64>,
    ) -> Self {
        if !full && patch.is_some_and(|p| p.compact.is_some()) {
            Self::Expanded(tab)
        } else {
            full.into()
        }
    }
}

pub(super) struct Layout {
    gaps: Arc<Gaps>,
    unified: HashMap<usize, usize>,
    source: OnceCell<Arc<ContextLines>>,
    at_end: Cell<bool>,
    slow: Cell<bool>,
}

impl Layout {
    pub(super) fn from_patch(raw: &str, patch: &PatchData) -> Option<Self> {
        let gaps = Gaps::parse(raw)?;
        let mut unified = HashMap::new();
        let mut order = 0;
        for (row, line) in patch.lines.iter().enumerate() {
            if line.tone == DiffLineTone::Hunk {
                if gaps.gap(order, None).is_some() {
                    unified.insert(row, order);
                }
                order += 1;
            }
        }
        if order != gaps.count() {
            return None;
        }
        Some(Self {
            gaps: Arc::new(gaps),
            unified,
            source: OnceCell::new(),
            at_end: Cell::new(false),
            slow: Cell::new(false),
        })
    }

    fn total(&self) -> Option<usize> {
        self.source.get().map(|s| s.line_count())
    }
}

#[derive(Clone)]
pub(in crate::ui) struct Target {
    view: gpui::WeakEntity<DesktopView>,
    tab: Option<u64>,
    scroll: UniformListScrollHandle,
    split: bool,
}

pub(super) fn footer(patch: &ParsedPatch, target: &Option<Target>) -> usize {
    usize::from(
        target.is_some()
            && patch
                .context
                .as_ref()
                .is_some_and(|c| !c.at_end.get() && c.gaps.tail(c.total()).is_some()),
    )
}

impl Target {
    pub(in crate::ui) fn new(
        cx: &Context<DesktopView>,
        tab: Option<u64>,
        scroll: &UniformListScrollHandle,
        split: bool,
    ) -> Self {
        Self {
            view: cx.entity().downgrade(),
            tab,
            scroll: scroll.clone(),
            split,
        }
    }

    pub(super) fn row(
        &self,
        patch: &Rc<ParsedPatch>,
        row: usize,
        full: Option<&ExpandOmittedFn>,
    ) -> Option<Div> {
        let layout = patch.context.as_ref()?;
        let gaps = &layout.gaps;
        let tail = row
            == if self.split {
                patch.visible_split_rows.len()
            } else {
                patch.lines.len()
            };
        let (id, count) = if tail {
            (gaps.count(), gaps.tail(layout.total())?)
        } else {
            // Split banners already carry their source hunk index. Skip
            // metadata lookups for ordinary code rows in either layout.
            let id = if self.split {
                let raw = *patch.visible_split_rows.get(row)?;
                let SplitDiffRow::Banner {
                    hunk_order: Some(id),
                    ..
                } = patch.split_rows[raw]
                else {
                    return None;
                };
                id
            } else {
                if patch.lines.get(row)?.tone != DiffLineTone::Hunk {
                    return None;
                }
                *layout.unified.get(&row)?
            };
            (id, gaps.gap(id, None)?)
        };
        let t = theme();
        let busy = patch.context_busy.get();
        let waiting = busy == Some(id) && layout.slow.get();
        let all = count <= STEP && !tail;
        let label = if waiting {
            tr!(COMMON_LOADING_ACTION).to_owned()
        } else if tail && layout.total().is_none() {
            tr!(LOG_CONTEXT_TAIL).to_owned()
        } else if all {
            if count == 1 {
                tr!(LOG_CONTEXT_ONE).to_owned()
            } else {
                tr_format!(LogContextRemaining, count)
            }
        } else {
            tr_format!(LogContextGap, count)
        };
        let n = count.min(STEP);
        let button = |dir: Direction| {
            let (arrow, hint, key) = match dir {
                Direction::Up => (
                    Icon::ChevronUp,
                    tr_format!(LogContextUp, count = n),
                    "diff-context-up",
                ),
                Direction::Down => (
                    Icon::ChevronDown,
                    tr_format!(LogContextDown, count = n),
                    "diff-context-down",
                ),
            };
            let hint = if all { label.clone() } else { hint };
            let weak = Rc::downgrade(patch);
            let target = self.clone();
            div()
                .id((key, row))
                .role(Role::Button)
                .aria_label(hint.clone())
                .px(px(5.))
                .h(px((code_style::row_height_px() - 2.).clamp(14., 22.)))
                .flex_shrink_0()
                .bg(rgb(t.brand_bg))
                .rounded(px(4.))
                .flex()
                .items_center()
                .gap(px(2.))
                .text_color(rgb(t.brand_text))
                .text_size(px(11.))
                .child(icon_sized(
                    if all { Icon::ExpandAll } else { arrow },
                    t.brand_text,
                    12.,
                ))
                .child(if all { label.clone() } else { n.to_string() })
                .when(busy.is_some(), |b| b.opacity(0.62))
                .map(|b| Control::new(b, busy.is_none(), Tone::choice(false)))
                .when(busy.is_none(), |b| {
                    b.cursor_pointer()
                        .tab_index(0)
                        .tooltip(tooltip(hint))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, app| {
                            app.stop_propagation();
                            if let Some(patch) = weak.upgrade() {
                                let _ = target.view.update(app, |view, cx| {
                                    view.expand_history_context(
                                        &patch,
                                        target.clone(),
                                        id,
                                        dir,
                                        row,
                                        cx,
                                    );
                                });
                            }
                        })
                })
        };
        let target_line = gaps.target_line(id);
        let more = full.cloned();
        Some(
            div()
                .h(px(code_style::row_height_px()))
                .w_full()
                .bg(rgb(t.diff_hunk_bg))
                .flex()
                .items_center()
                .when(self.split, |b| b.justify_center())
                .px(px(8.))
                .gap(px(4.))
                .overflow_hidden()
                .whitespace_nowrap()
                .when(id > 0 && (tail || count > STEP), |bar| {
                    bar.child(button(Direction::Down))
                })
                .when(!all, |bar| {
                    bar.child(
                        elide(label.clone())
                            .text_size(px(11.))
                            .text_color(rgb(t.muted)),
                    )
                })
                .when(!tail, |bar| bar.child(button(Direction::Up)))
                .when_some(more, |bar, open| {
                    bar.child(
                        div()
                            .id(("context-full", row))
                            .role(Role::Button)
                            .tab_index(0)
                            .aria_label(tr!(COMMON_FULL_FILE))
                            .tooltip(tooltip(
                                tr!(COMMON_CLICK_VIEW_FULL_FILE_COMPARISON_FULLSCREEN).to_owned(),
                            ))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(22.))
                            .h_full()
                            .flex_shrink_0()
                            .rounded(px(4.))
                            .map(Control::tool)
                            .child(icon_sized(Icon::Maximize, t.muted, 11.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, w, cx| {
                                cx.stop_propagation();
                                open(target_line, w, cx)
                            }),
                    )
                }),
        )
    }
}

impl DesktopView {
    fn context_source(
        &self,
        patch: &Rc<ParsedPatch>,
        tab: Option<u64>,
    ) -> Option<(PathBuf, String, ChangedFile)> {
        let active = self.active_worktree()?;
        if let Some(id) = tab {
            let entry = self.custom_tabs.displayed().filter(|tab| tab.id == id)?;
            let CustomMainTabKind::Diff {
                source,
                patch: Some(current),
                loading: false,
                full_context: false,
                ..
            } = &entry.kind
            else {
                return None;
            };
            let DiffTabSource::CommitFile {
                target,
                oids,
                file,
                contiguous: true,
                ..
            } = source.as_ref()
            else {
                return None;
            };
            if target != active || !Rc::ptr_eq(patch, current) {
                return None;
            }
            Some((target.root.clone(), oids.first()?.clone(), file.clone()))
        } else {
            let details = &self.history_details;
            let ws = &self.workspace;
            if details.holding
                || ws.diff_loading
                || ws.changes_loading
                || ws.diff_full_context
                || !Rc::ptr_eq(patch, details.patch.as_ref()?)
            {
                return None;
            }
            let oid = ws
                .selected_commits
                .first()
                .or(ws.selected_commit.as_ref())?;
            Some((
                active.root.clone(),
                oid.clone(),
                details.selected_change(ws)?.clone(),
            ))
        }
    }

    fn replace_context_patch(&mut self, tab: Option<u64>, next: Rc<ParsedPatch>) {
        if let Some(id) = tab {
            if let Some(entry) = self.custom_tabs.find_mut(id)
                && let CustomMainTabKind::Diff { patch, .. } = &mut entry.kind
            {
                *patch = Some(next);
            }
        } else {
            self.history_details.patch = Some(next);
        }
    }

    /// No Git request, parsing or syntax pass is needed to collapse the
    /// expansion. Use the closest changed block as a stable scroll anchor.
    pub(in crate::ui) fn collapse_context(&mut self, tab: Option<u64>, cx: &mut Context<Self>) {
        let (patch, scroll, split) = if let Some(id) = tab {
            let Some(entry) = self.custom_tabs.displayed().filter(|tab| tab.id == id) else {
                return;
            };
            let CustomMainTabKind::Diff {
                patch: Some(patch),
                scroll,
                ..
            } = &entry.kind
            else {
                return;
            };
            (patch.clone(), scroll, self.diff_side_by_side)
        } else {
            let details = &self.history_details;
            let Some(patch) = details.patch_rc() else {
                return;
            };
            let split = details.rendered_split.get();
            let inline = details
                .last_diff_layout
                .get()
                .is_some_and(|(place, _)| place.inline());
            let scroll = if !split && inline {
                &details.inline_scroll
            } else {
                &self.diff_scroll
            };
            (patch, scroll, split)
        };
        let Some(base) = &patch.compact else { return };
        if self.context_source(&patch, tab).is_none() {
            return;
        }
        let compact = base.patch.clone();
        let top = first_visible_diff_row(scroll);
        let (from, to) = if split {
            (&patch.visible_diff_blocks, &compact.visible_diff_blocks)
        } else {
            (&patch.unified_diff_blocks, &compact.unified_diff_blocks)
        };
        let next = base
            .anchor
            .and_then(|a| a.restore(split, top))
            .unwrap_or_else(|| collapsed_top(from, to, top));
        if next != top {
            scroll.scroll_to_item_strict(next, ScrollStrategy::Top);
        }
        compact.selection.clear();
        compact.h_scroll.0.borrow_mut().offset_x = patch.h_scroll.offset();
        if base.light != githalo::theme::is_light() {
            self.schedule_patch_highlight(&compact, compact.prepare_rehighlight(), cx);
        }
        self.tooltip_scope.invalidate();
        self.replace_context_patch(tab, compact);
        cx.notify();
    }

    fn expand_history_context(
        &mut self,
        patch: &Rc<ParsedPatch>,
        target: Target,
        id: usize,
        direction: Direction,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = patch.context.as_ref() else {
            return;
        };
        if patch.encoding_busy() || patch.context_busy.get().is_some() {
            return;
        }
        let Some((root, oid, file)) = self.context_source(patch, target.tab) else {
            return;
        };
        let old = Rc::downgrade(patch);
        let start_row = first_visible_diff_row(&target.scroll);
        let tab_size = patch.tab_size;
        let gaps = layout.gaps.clone();
        let cached = layout.source.get().cloned();
        let choice = patch.encoding.choice.get();
        // Replacing a banner can move it away from a stationary pointer.
        // Retire its delayed tooltip before changing the list.
        self.tooltip_scope.invalidate();
        patch.context_busy.set(Some(id));
        cx.notify();
        // Start the read now, in parallel with drawing the pressed control.
        // Only the completion and weak-view check need the window executor.
        let prepare = cx.background_spawn(async move {
            let source = match cached {
                Some(source) => source,
                None => {
                    let mut source = ContextLines::read(&root, &oid, &file.path)?;
                    if let Some((c, _)) = choice {
                        source.encoding = Some(c);
                    }
                    Arc::new(source)
                }
            };
            let expanded = gaps.expand(&source, id, direction)?;
            let parsed = expanded
                .as_ref()
                .map(|text| PatchData::parse_commit(text, &file, tab_size));
            Ok::<_, String>((parsed, source))
        });
        // A warm expansion normally fits in one frame. Keep the count in
        // place and only switch to a progress label for a slower response.
        let pending = old.clone();
        let delay = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            if let Some(patch) = pending.upgrade()
                && patch.context_busy.get() == Some(id)
                && let Some(layout) = &patch.context
            {
                layout.slow.set(true);
                let _ = weak.update(cx, |_, cx| cx.notify());
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = prepare.await;
            drop(delay);
            let _ = weak.update(cx, |view, cx| {
                let Some(old) = old.upgrade() else { return };
                if let Some(layout) = &old.context {
                    layout.slow.set(false);
                }
                old.context_busy.set(None);
                cx.notify();
                if view.context_source(&old, target.tab).is_none() {
                    return;
                }
                let (data, source) = match result {
                    Ok(pair) => pair,
                    Err(e) => {
                        view.notice = Some(e);
                        return;
                    }
                };
                if let Some(layout) = &old.context {
                    layout.source.get_or_init(|| source.clone());
                }
                let Some(data) = data else {
                    if let Some(layout) = &old.context {
                        layout.at_end.set(true);
                    }
                    view.notice = Some(tr!(LOG_CONTEXT_END).into());
                    return;
                };
                let (mut new, job) = data.finish();
                if let Some(layout) = &new.context {
                    layout.source.get_or_init(|| source);
                }
                let original = old.compact.as_ref();
                let saved = match original {
                    None => Some(start_row),
                    Some(c) => c.anchor.and_then(|a| a.restore(target.split, start_row)),
                };
                let mut anchor = None;
                new.encoding.choice.set(choice);
                new.h_scroll.0.borrow_mut().offset_x = old.h_scroll.offset();
                let count = |p: &ParsedPatch| {
                    if target.split {
                        p.visible_split_rows.len()
                    } else {
                        p.lines.len()
                    }
                };
                let added = count(&new).saturating_sub(count(&old));
                if first_visible_diff_row(&target.scroll) == start_row {
                    let viewport = target
                        .scroll
                        .0
                        .borrow()
                        .last_item_size
                        .map_or(0., |s| f32::from(s.item.height));
                    let visible = (viewport / code_style::row_height_px()) as usize;
                    let top = expanded_top(start_row, row, added, visible, direction);
                    anchor = saved.map(|original| AnchorRows {
                        split: target.split,
                        original,
                        expanded: top,
                    });
                    if top != start_row {
                        target
                            .scroll
                            .scroll_to_item_strict(top, ScrollStrategy::Top);
                    }
                }
                new.compact = Some(Compact {
                    patch: original.map_or_else(|| old.clone(), |c| c.patch.clone()),
                    light: original.map_or_else(githalo::theme::is_light, |c| c.light),
                    anchor,
                });
                let new = Rc::new(new);
                view.schedule_patch_highlight(&new, job, cx);
                view.replace_context_patch(target.tab, new);
            });
        })
        .detach();
    }
}

fn collapsed_top(from: &[DiffBlockMark], to: &[DiffBlockMark], top: usize) -> usize {
    let idx = from
        .partition_point(|b| b.end_row < top)
        .min(from.len().saturating_sub(1));
    let Some((current, original)) = from.get(idx).zip(to.get(idx)) else {
        return 0;
    };
    if current.start_row == original.start_row {
        return top.min(original.end_row);
    }
    if top <= current.start_row {
        original
            .start_row
            .saturating_sub((current.start_row - top).min(3))
    } else {
        (original.start_row + top - current.start_row).min(original.end_row)
    }
}

// Scroll just enough to keep the expanded edge and its neighboring code
// together. Prefer preserving the current viewport when the new rows fit.
fn expanded_top(
    top: usize,
    row: usize,
    added: usize,
    visible: usize,
    direction: Direction,
) -> usize {
    let visible = visible.max(1);
    let margin = (visible / 4).clamp(1, 4);
    let end = row + added + 1;
    let required = match direction {
        Direction::Up => (end + margin).saturating_sub(visible),
        Direction::Down => end.saturating_sub(visible).min(row.saturating_sub(margin)),
    };
    top.max(required)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapse_preserves_the_nearby_block_and_position_within_changes() {
        let anchor = AnchorRows {
            split: true,
            original: 3,
            expanded: 32,
        };
        assert_eq!(anchor.restore(true, 32), Some(3));
        assert_eq!(anchor.restore(true, 33), None);
        assert_eq!(anchor.restore(false, 32), None);
        let block = |start_row, end_row| DiffBlockMark {
            start_row,
            end_row,
            kind: DiffBlockKind::Modified,
        };
        let a = [block(3, 7), block(51, 56)];
        let b = [block(3, 7), block(11, 16)];
        assert_eq!(collapsed_top(&a, &b, 4), 4);
        assert_eq!(collapsed_top(&a, &b, 49), 9);
        assert_eq!(collapsed_top(&a, &b, 54), 14);
        assert_eq!(collapsed_top(&a, &b, 30), 8);
        assert_eq!(collapsed_top(&[], &[], 2), 0);
    }

    #[test]
    fn scroll_only_moves_when_context_would_be_offscreen() {
        assert_eq!(expanded_top(1, 4, 20, 30, Direction::Up), 1);
        assert_eq!(expanded_top(1, 4, 20, 30, Direction::Down), 1);
        assert_eq!(expanded_top(2, 8, 20, 27, Direction::Up), 6);
        assert_eq!(expanded_top(2, 8, 20, 27, Direction::Down), 2);
        assert_eq!(expanded_top(20, 23, 20, 6, Direction::Up), 39);
        assert_eq!(expanded_top(20, 23, 20, 6, Direction::Down), 22);
    }

    #[test]
    fn both_layouts_map_hunk_rows_to_the_same_gap() {
        let file = ChangedFile {
            status: "M".into(),
            path: "a.rs".into(),
            previous_path: None,
        };
        let data =
            PatchData::parse_commit("@@ -1 +1 @@\n-a\n+b\n@@ -59 +59 @@\n-d\n+e\n", &file, 4);
        let layout = data.context.as_ref().unwrap();
        assert_eq!(layout.gaps.gap(1, None), Some(57));
        assert_eq!(layout.unified.len(), 1);
        assert_eq!(layout.unified.get(&3), Some(&1));
        assert!(matches!(
            data.split_rows[data.visible_split_rows[1]],
            SplitDiffRow::Banner {
                hunk_order: Some(1),
                ..
            }
        ));
    }
}
