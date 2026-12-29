//! Modal previews share the regular patch pipeline, but own their focus,
//! selection and scrolling. They never use the underlying document's actions.
use super::*;
use crate::ui::{DiffCopy, DiffSelectAll, app_menu};
use gpui::{FocusHandle, UniformListScrollHandle};

pub(in crate::ui) struct ReadOnlyDiff {
    pub(in crate::ui) patch: Rc<ParsedPatch>,
    pub(in crate::ui) scroll: UniformListScrollHandle,
    focus: FocusHandle,
    light: Cell<Option<bool>>,
}

// The dialog already identifies the path and the two revisions. Only omit
// a complete, ordinary file preamble. Extended modes, transfers, empty files,
// binary or unfamiliar patches retain their summary or original metadata.
fn code_body<'a>(text: &'a str, status: &str) -> Option<&'a str> {
    let header = &text[..text.floor_char_boundary(text.len().min(16 * 1024))];
    let offset = header.find("\n@@ ")? + 1;
    let mut lines = header[..offset].lines();
    lines.next()?.strip_prefix("diff --git ")?;
    match status {
        "A" if lines.next()? == "new file mode 100644" => {}
        "D" if lines.next()? == "deleted file mode 100644" => {}
        "M" => {}
        _ => return None,
    }
    lines.next()?.strip_prefix("index ")?;
    lines.next()?.strip_prefix("--- ")?;
    lines.next()?.strip_prefix("+++ ")?;
    if lines.next().is_some() {
        return None;
    }
    hunk_range(header[offset..].lines().next()?)?;
    Some(&text[offset..])
}

impl PatchData {
    pub(in crate::ui) fn parse_preview(text: &str, file: &ChangedFile, tab: u8) -> Self {
        match code_body(text, &file.status) {
            Some(body) => Self::parse(body, Some(&file.path), tab),
            None => Self::parse_commit(text, file, tab),
        }
    }
}

impl ReadOnlyDiff {
    pub(in crate::ui) fn new(data: PatchData, cx: &mut Context<DesktopView>) -> Self {
        let (patch, _) = data.finish();
        Self {
            patch: Rc::new(patch),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            light: Cell::new(None),
        }
    }

    pub(in crate::ui) fn render(
        &self,
        view: &DesktopView,
        id: &'static str,
        width: Pixels,
        labels: (&str, &str),
        cx: &mut Context<DesktopView>,
    ) -> AnyElement {
        let patch = &self.patch;
        if patch.lines.is_empty() && patch.summary.is_none() {
            return empty(tr!(COMMON_NO_TEXT_DIFF_FILE)).into_any_element();
        }
        // This also handles a previously hidden preview returning in another theme.
        let light = githalo::theme::is_light();
        if self.light.replace(Some(light)) != Some(light) {
            view.schedule_patch_highlight(patch, patch.prepare_rehighlight(), cx);
        }
        let split = view.split_for_width(width);
        patch.sync_layout(&self.scroll, split, true);
        let focus = self.focus.clone();
        let host = DiffSelectionHost {
            context: None,
            on_activate: Rc::new(move |_, w, cx| focus.focus(w, cx)),
            on_context_menu: Rc::new(|_, _, _, _, _, _| {}),
        };
        let copy = patch.clone();
        let menu_copy = patch.clone();
        let select = patch.clone();
        let menu_select = patch.clone();
        div()
            .id((id, 0usize))
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .on_action(cx.listener(move |v, _: &DiffCopy, _, cx| {
                v.copy_patch_selection(&copy, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(move |v, _: &app_menu::MenuCopy, _, cx| {
                v.copy_patch_selection(&menu_copy, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(move |_, _: &DiffSelectAll, _, cx| {
                DesktopView::select_patch_text(&select, split, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(move |_, _: &app_menu::MenuSelectAll, _, cx| {
                DesktopView::select_patch_text(&menu_select, split, cx);
                cx.stop_propagation();
            }))
            .child(patch.with_file_summary(cx, |_| {
                render_patch_view_with_options(
                    id,
                    patch.clone(),
                    split,
                    &self.scroll,
                    labels.0,
                    labels.1,
                    None,
                    None,
                    Some(host),
                )
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_file_uses_numbered_right_rows_and_empty_left_cells() {
        let diff = "diff --git a/src/terminal.rs b/src/terminal.rs\nnew file mode 100644\nindex 0000000..1234567\n--- /dev/null\n+++ b/src/terminal.rs\n@@ -0,0 +1,2 @@\n+fn main() {}\n+// 测试\n";
        let file = ChangedFile {
            path: "src/terminal.rs".into(),
            previous_path: None,
            status: "A".into(),
        };
        let patch = PatchData::parse_preview(diff, &file, 4);
        assert_eq!(patch.lines.len(), 3);
        assert!(code_body(&diff.replace("100644", "100755"), "A").is_none());
        assert!(code_body("diff --git a/x b/x\nBinary files differ\n", "M").is_none());
        let pairs: Vec<_> = patch
            .split_rows
            .iter()
            .filter_map(|r| {
                if let SplitDiffRow::Pair { left, right } = r {
                    Some((left.kind, left.line_no, right.kind, right.line_no))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            pairs,
            [
                (SplitCellKind::Empty, None, SplitCellKind::Added, Some(1)),
                (SplitCellKind::Empty, None, SplitCellKind::Added, Some(2))
            ]
        );
        assert!(patch.split_rows.iter().all(|r|!matches!(r,SplitDiffRow::Banner{text,..} if text.contains("/dev/null") || text.starts_with("diff --git "))));
    }

    #[test]
    fn multiple_review_files_keep_separate_headings_and_changed_blocks() {
        let diff = "diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-alpha\n+omega\ndiff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1 @@\n-gamma\n+delta\n";
        let patch = PatchData::parse(diff, None, 4);
        let headings = patch
            .split_rows
            .iter()
            .filter(
                |r| matches!(r,SplitDiffRow::Banner{text,..} if text.starts_with("diff --git ")),
            )
            .count();
        assert_eq!(headings, 2);
        assert_eq!(patch.visible_diff_blocks.len(), 2);
        let patch = patch.finish().0;
        let last = patch.lines.len() - 1;
        let split = patch.map_layout_row(last, false, true).unwrap();
        assert_eq!(split, patch.visible_split_rows.len() - 1);
        assert_eq!(patch.map_layout_row(split, true, false), Some(last));
    }
}
