//! A small, session-local working set for switching between completed files.
//! Only a hit in the workspace's immutable patch cache can activate these rows.
use super::*;

const MAX_PREVIOUS: usize = 3;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_LINES: usize = 20_000;

impl PatchRows {
    // All variable-sized inputs are weighed during parse/highlight. Look only
    // at buffer capacities here, never walk the lines or syntax spans on a click.
    fn retained_bytes(&self) -> Option<usize> {
        if self.lines.len() > MAX_LINES || self.line_index.multi.is_some() {
            return None;
        }
        let mut bytes = size_of::<Self>()
            + allocation(&self.lines)
            + allocation(&self.split_rows)
            + allocation(&self.split_meta)
            + allocation(&self.unified_block_starts)
            + allocation(&self.unified_block_rows)
            + allocation(&self.hunk_rows)
            + allocation(&self.unified_diff_blocks)
            + allocation(&self.visible_split_rows)
            + allocation(&self.diff_blocks)
            + allocation(&self.visible_diff_blocks)
            + allocation(&self.line_index.split.0)
            + allocation(&self.line_index.unified.0);
        // Budget the expanded text (including tabs) in unified, both split
        // panes and both highlighter streams, plus per-line string overhead.
        bytes += self.payload_bytes * 5 + self.lines.len() * 160;
        if let Some(template) = &self.syntax_template {
            let [batch] = template.batches.as_slice() else {
                return None;
            };
            bytes += allocation(&template.unified_line_info)
                + allocation(&template.batches)
                + batch.path.capacity()
                + allocation(&batch.left_entries)
                + allocation(&batch.right_entries)
                + allocation(&batch.left_targets)
                + allocation(&batch.right_targets);
        }
        Some(bytes)
    }
}

struct Visit {
    choice: Option<(
        githalo::project_files::TextEncoding,
        githalo::diff_encoding::EncodingInfo,
    )>,
    index: FileIndex,
    raw: Weak<githalo::diff_encoding::DiffText>,
    locale: githalo::i18n::Locale,
    ignore: bool,
    rows: Arc<PatchRows>,
    syntax: Option<Arc<PatchSyntax>>,
    before: Option<Arc<BeforeColors>>,
    bytes: usize,
}

impl Visit {
    fn capture(shown: &Shown) -> Option<Self> {
        let patch = shown.patch.as_ref()?;
        if !shown.full
            || patch.summary.is_some()
            || patch.compact.is_some()
            || patch.context_busy.get().is_some()
            || patch.lines.is_empty()
        {
            return None;
        }
        let raw = shown.raw.as_ref()?;
        let syntax = patch
            .borrow_syntax()
            .clone()
            .filter(|s| s.light == githalo::theme::is_light());
        let before = if syntax.is_none() {
            patch.before_colors.borrow().get().cloned()
        } else {
            None
        };
        // Budget the source as well as the decoded rows.
        let bytes = raw.upgrade()?.retained_bytes()
            + patch.rows.retained_bytes()?
            + syntax.as_ref().map_or(0, |layer| layer.bytes)
            + before.as_ref().map_or(0, |layer| layer.bytes);
        (bytes <= MAX_BYTES).then(|| Self {
            choice: patch.encoding.choice.get(),
            index: shown.index,
            raw: raw.clone(),
            locale: shown.locale,
            ignore: shown.ignore,
            rows: patch.rows.clone(),
            syntax,
            before,
            bytes,
        })
    }

    fn restore(self, light: bool) -> (Rc<ParsedPatch>, Option<Arc<PatchSyntax>>) {
        let (matching, stale) = match self.syntax {
            Some(layer) if layer.light != light => (None, Some(layer)),
            other => (other, None),
        };
        let patch = ParsedPatch::from_rows(self.rows, matching);
        patch.encoding.choice.set(self.choice);
        if let Some(before) = self.before
            && before.light == light
        {
            let _ = patch.before_colors.borrow().set(before);
        }
        (Rc::new(patch), stale)
    }

    fn matches(&self, w: &Workspace, index: FileIndex) -> bool {
        self.index == index
            && w.diff_full_context
            && self.ignore == w.diff_ignore_whitespace
            && self.locale == githalo::i18n::current_locale()
            && self.rows.tab_size == code_style::tab_size()
            && self
                .raw
                .upgrade()
                .zip(w.diff.as_ref())
                .is_some_and(|(raw, live)| Arc::ptr_eq(&raw, live))
    }
}

pub(super) struct Cache {
    entries: VecDeque<Visit>,
    executor: gpui::BackgroundExecutor,
}

impl Cache {
    pub fn new(cx: &App) -> Self {
        Self {
            entries: VecDeque::new(),
            executor: cx.background_executor().clone(),
        }
    }

    pub fn park(&mut self, shown: &Shown) {
        let Some(visit) = Visit::capture(shown) else {
            return;
        };
        let evicted = Self::insert(&mut self.entries, visit);
        if !evicted.is_empty() {
            self.executor.spawn(async move { drop(evicted) }).detach();
        }
    }

    // The active presentation is taken out of the cache. Retain up to
    // three other visits in most-recent order, charging by resident cost.
    fn insert(entries: &mut VecDeque<Visit>, visit: Visit) -> Vec<Visit> {
        let mut left = MAX_BYTES - visit.bytes;
        let mut evicted = Vec::new();
        let mut i = 0;
        while let Some(old) = entries.get(i) {
            if i + 1 >= MAX_PREVIOUS
                || old.index == visit.index
                || old.raw.strong_count() == 0
                || old.bytes > left
            {
                evicted.push(entries.remove(i).unwrap());
            } else {
                left -= old.bytes;
                i += 1;
            }
        }
        entries.push_front(visit);
        evicted
    }

    pub fn take(&mut self, w: &Workspace, index: FileIndex) -> Option<Rc<ParsedPatch>> {
        let pos = self
            .entries
            .iter()
            .position(|item| item.matches(w, index))?;
        let visit = self.entries.remove(pos)?;
        let light = githalo::theme::is_light();
        let (view, old) = visit.restore(light);
        if let Some(old) = old {
            self.executor.spawn(async move { drop(old) }).detach();
        }
        Some(view)
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if !self.entries.is_empty() {
            let entries = std::mem::take(&mut self.entries);
            self.executor.spawn(async move { drop(entries) }).detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize) -> (Arc<githalo::diff_encoding::DiffText>, Shown) {
        let raw: Arc<githalo::diff_encoding::DiffText> =
            Arc::new("@@ -1,2 +1,2 @@\n-fn before() {}\n+fn after() {}\n // context\n".into());
        let file = PathBuf::from("diff.rs");
        let (patch, _) = PatchData::parse(&raw, Some(&file), code_style::tab_size()).finish();
        let shown = Shown {
            request: 1,
            raw: Some(Arc::downgrade(&raw)),
            locale: githalo::i18n::current_locale(),
            index: FileIndex {
                group: None,
                source: n,
            },
            path: file,
            labels: Default::default(),
            patch: Some(Rc::new(patch)),
            image: None,
            scroll: UniformListScrollHandle::new(),
            full: true,
            ignore: false,
        };
        (raw, shown)
    }

    #[test]
    fn revisit_has_correct_horizontal_metrics_before_header_paint() {
        let _guard = code_style::test_lock();
        let scroll = SplitHScroll::new(300);
        let center = SplitActionColumns::NONE.center_width();
        let width = px(1064.);
        let pane = (f32::from(width) - DIFF_VSCROLL_WIDTH - center) * 0.5;
        scroll.set_view_width(width, center);
        assert!(scroll.scroll_by(70.));
        let first = scroll.metrics();
        assert_eq!(first.0, 70.);
        assert!((first.2 - first.1 - pane).abs() < 0.1);
        scroll.set_pane_width(pane);
        assert_eq!(scroll.metrics(), first);
        scroll.set_view_width(px(20_000.), center);
        assert_eq!(scroll.offset(), 0.);
        assert_eq!(scroll.max_scroll(), 0.);
    }

    #[test]
    fn revisit_restores_fractional_offsets_and_ignores_unpainted_selections() {
        let _guard = code_style::test_lock();
        let (_raw, shown) = sample(0);
        let temp = tempfile::tempdir().unwrap();
        let (mut w, _) = Workspace::new(temp.path().join("workspace.sqlite3"));
        w.diff_full_context = true;
        assert!(shown.anchor(true, 1).is_none());
        let offset = point(px(0.), px(-code_style::row_height_px() * 1.5));
        let original = &shown.scroll;
        original.0.borrow_mut().last_item_size = Some(Default::default());
        original.0.borrow().base_handle.set_offset(offset);
        let anchor = shown.anchor(true, 1).unwrap();
        let patch = shown.patch.as_ref().unwrap();
        let target = UniformListScrollHandle::new();
        assert_eq!(anchor.restore(patch, true, &w, &target), Some(1));
        assert_eq!(target.0.borrow().base_handle.offset(), offset);
        original.scroll_to_item_strict(0, ScrollStrategy::Top);
        assert!(shown.anchor(true, 0).is_none());
        anchor.restore(patch, false, &w, &target).unwrap();
        assert!(target.0.borrow().deferred_scroll_to_item.is_some());
    }

    #[test]
    fn revisit_requires_exact_bytes_parent_and_display_options() {
        let _guard = code_style::test_lock();
        let (raw, mut shown) = sample(1);
        let temp = tempfile::tempdir().unwrap();
        let (mut w, _) = Workspace::new(temp.path().join("workspace.sqlite3"));
        w.diff_full_context = true;
        w.diff = Some(raw.clone());
        let visit = Visit::capture(&shown).unwrap();
        assert!(visit.matches(&w, shown.index));
        assert!(!visit.matches(
            &w,
            FileIndex {
                group: Some(0),
                ..shown.index
            }
        ));
        assert!(!visit.matches(
            &w,
            FileIndex {
                source: 0,
                ..shown.index
            }
        ));
        w.diff = Some(Arc::new(raw.as_ref().clone()));
        assert!(!visit.matches(&w, shown.index));
        w.diff = Some(raw.clone());
        w.diff_full_context = false;
        assert!(!visit.matches(&w, shown.index));
        w.diff_full_context = true;
        w.diff_ignore_whitespace = true;
        assert!(!visit.matches(&w, shown.index));
        w.diff_ignore_whitespace = false;
        shown.locale = *githalo::i18n::Locale::ALL
            .iter()
            .find(|l| **l != shown.locale)
            .unwrap();
        assert!(!Visit::capture(&shown).unwrap().matches(&w, shown.index));
        shown.locale = githalo::i18n::current_locale();
        let tab = if code_style::tab_size() == 2 { 4 } else { 2 };
        shown.patch = Some(Rc::new(
            PatchData::parse(&raw, Some(&shown.path), tab).finish().0,
        ));
        assert!(!Visit::capture(&shown).unwrap().matches(&w, shown.index));
        shown.full = false;
        assert!(Visit::capture(&shown).is_none());
        shown.full = true;
        drop(w);
        drop(raw);
        assert!(Visit::capture(&shown).is_none());
    }

    #[test]
    fn revisit_retains_rows_and_finished_color_without_reviving_interaction_state() {
        let (_raw, shown) = sample(3);
        let old = shown.patch.as_ref().unwrap();
        let colors = old.prepare_rehighlight().unwrap().run();
        *old.syntax.borrow_mut() = Some(colors.clone());
        assert!(old.select_all_for_side(DiffSelectionSide::Unified));
        old.last_split.set(Some(true));
        old.h_scroll.set_pane_width(40.);
        old.h_scroll.scroll_by(10.);
        let (restored, stale) = Visit::capture(&shown).unwrap().restore(colors.light);
        assert!(stale.is_none());
        assert!(Arc::ptr_eq(&old.rows, &restored.rows));
        assert!(Arc::ptr_eq(
            restored.borrow_syntax().as_ref().unwrap(),
            &colors
        ));
        assert!(old.selection.has_selection() && !restored.selection.has_selection());
        assert_eq!(restored.h_scroll.offset(), 0.);
        assert!(restored.last_split.get().is_none());
        assert!(restored.context_busy.get().is_none());
        let (opposite, stale) = Visit::capture(&shown).unwrap().restore(!colors.light);
        assert!(opposite.borrow_syntax().is_none() && stale.is_some());
        assert!(opposite.prepare_rehighlight().is_some());
    }

    #[test]
    fn revisit_resumes_after_a_completed_old_stream_without_reusing_parser_state() {
        let (_raw, shown) = sample(0);
        let patch = shown.patch.as_ref().unwrap();
        let job = patch.prepare_rehighlight().unwrap();
        let light = job.light;
        let result = job.run_while(&|| patch.before_colors.borrow().get().is_none());
        assert!(result.is_none());
        let left = patch.before_colors.borrow().get().unwrap().clone();
        let visit = Visit::capture(&shown).unwrap();
        assert!(visit.bytes >= left.bytes && visit.syntax.is_none());
        let (again, _) = visit.restore(light);
        let colors = again.prepare_rehighlight().unwrap().run();
        assert!(Arc::ptr_eq(&colors.split_left, &left));
        let fresh = ParsedPatch::for_path_async(
            "@@ -1,2 +1,2 @@\n-fn before() {}\n+fn after() {}\n // context\n",
            Some(Path::new("diff.rs")),
        )
        .1
        .unwrap()
        .run();
        assert_eq!(colors.split_right, fresh.split_right);
        assert_eq!(colors.unified, fresh.unified);
    }

    #[test]
    fn revisit_evicts_by_budget_and_count_and_skips_dense_patches() {
        let mut entries = VecDeque::new();
        let mut owners = Vec::new();
        for i in 0..6 {
            let (raw, shown) = sample(i);
            owners.push(raw);
            Cache::insert(&mut entries, Visit::capture(&shown).unwrap());
        }
        assert_eq!(entries.len(), MAX_PREVIOUS);
        assert_eq!(entries.back().unwrap().index.source, 3);
        let (_raw, shown) = sample(7);
        let mut visit = Visit::capture(&shown).unwrap();
        visit.bytes = MAX_BYTES;
        assert_eq!(Cache::insert(&mut entries, visit).len(), MAX_PREVIOUS);
        assert_eq!(entries.len(), 1);
        let (raw, mut shown) = sample(8);
        let patch = Rc::get_mut(shown.patch.as_mut().unwrap()).unwrap();
        let rows = Arc::get_mut(&mut patch.rows).unwrap();
        rows.payload_bytes = MAX_BYTES;
        assert!(Visit::capture(&shown).is_none());
        let many = format!(
            "@@ -1,{0} +1,{0} @@\n{1}",
            MAX_LINES,
            " x\n".repeat(MAX_LINES)
        );
        shown.patch = Some(Rc::new(
            PatchData::parse(&many, Some(&shown.path), 4).finish().0,
        ));
        assert!(Visit::capture(&shown).is_none());
        drop(raw);
    }
}
