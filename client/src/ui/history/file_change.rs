//! File metadata in read-only commit diffs. Keep paths from Git's NUL-delimited
//! change list: patch headers can contain quoted and escaped names.
use super::*;
use githalo::{tr, tr_format};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Move,
    Rename,
    Copy,
    Mode,
    EmptyAdd,
    EmptyDelete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Transfer {
    kind: Kind,
    score: u8,
}

impl Transfer {
    pub(super) fn from_file(file: &ChangedFile) -> Option<Self> {
        let old = file.previous_path.as_ref()?;
        let kind = match file.status.as_bytes().first()? {
            b'C' => Kind::Copy,
            b'R' if old.parent() == file.path.parent() => Kind::Rename,
            b'R' => Kind::Move,
            _ => return None,
        };
        let score = file.status[1..].parse::<u8>().ok()?;
        (score <= 100).then_some(Self { kind, score })
    }

    pub(super) fn label(self) -> &'static str {
        match (self.kind, self.score == 100) {
            (Kind::Move, true) => tr!(LOG_FILE_MOVED),
            (Kind::Move, false) => tr!(LOG_FILE_MOVED_EDITED),
            (Kind::Rename, true) => tr!(COMMIT_RENAMED),
            (Kind::Rename, false) => tr!(LOG_FILE_RENAMED_EDITED),
            (Kind::Copy, true) => tr!(COMMIT_COPIED),
            (Kind::Copy, false) => tr!(LOG_FILE_COPIED_EDITED),
            _ => unreachable!(),
        }
    }

    pub(super) fn badge(self) -> &'static str {
        match (self.kind, self.score) {
            (Kind::Move, 0..100) => tr!(LOG_FILE_MOVED_EDITED_SHORT),
            (Kind::Rename, 0..100) => tr!(LOG_FILE_RENAMED_EDITED_SHORT),
            (Kind::Copy, 0..100) => tr!(LOG_FILE_COPIED_EDITED_SHORT),
            _ => self.label(),
        }
    }

    pub(super) fn similarity(self) -> String {
        tr_format!(LogFileSimilarity, score = self.score)
    }
}

pub(super) fn row_name(file: &ChangedFile) -> String {
    let name = file_name(&file.path);
    match &file.previous_path {
        Some(old) if old.file_name() != file.path.file_name() => {
            format!("{} → {name}", file_name(old))
        }
        _ => name,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Unchanged,
    Executable,
    Regular,
}

pub(super) struct Summary {
    kind: Kind,
    transfer: Option<Transfer>,
    mode: Mode,
    old: Option<PathLabel>,
    path: PathLabel,
    raw: SharedString,
    expanded: Cell<bool>,
}

// For deeply nested moves keep the differing directories visible, even if
// the basename and the beginning of both paths are identical.
struct PathLabel {
    display: SharedString,
    full: SharedString,
}

impl PathLabel {
    fn new(full: SharedString, prefix: usize) -> Self {
        let display = if prefix > 0 {
            format!("…/{}", &full[prefix..]).into()
        } else {
            full.clone()
        };
        Self { display, full }
    }

    fn pair(file: &ChangedFile) -> (Option<Self>, Self) {
        let path = SharedString::from(file.path.display().to_string());
        let old = file
            .previous_path
            .as_ref()
            .map(|p| SharedString::from(p.display().to_string()));
        let prefix = old
            .as_ref()
            .filter(|p| p.len().max(path.len()) > 34)
            .map_or(0, |p| {
                p.bytes()
                    .zip(path.bytes())
                    .take_while(|(a, b)| a == b)
                    .enumerate()
                    .filter_map(|(i, (a, _))| (a == b'/').then_some(i + 1))
                    .last()
                    .unwrap_or_default()
            });
        (old.map(|p| Self::new(p, prefix)), Self::new(path, prefix))
    }
}

fn empty_blob(id: &str) -> bool {
    // Git abbreviates object IDs. A header alone (e.g. with -w) is not proof
    // that the added/deleted file is empty.
    id.len() >= 7
        && ("e69de29bb2d1d6434b8b29ae775ad8c2e48c5391".starts_with(id)
            || "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813".starts_with(id))
}

impl Summary {
    /// Only accept a complete, recognized Git header. Unknown, binary and
    /// combined patches keep their ordinary diff, including all metadata.
    fn parse<'a>(diff: &'a str, file: &ChangedFile) -> Option<(Self, &'a str)> {
        const HEADER_LIMIT: usize = 16 * 1024;
        let head = &diff[..diff.floor_char_boundary(HEADER_LIMIT.min(diff.len()))];
        // Ordinary text edits have no extended metadata to summarize.
        if file.status == "M" && !head.split_once('\n')?.1.starts_with("old mode ") {
            return None;
        }
        let start = head.find("\n@@ ").map_or(diff.len(), |n| n + 1);
        if start > HEADER_LIMIT {
            return None;
        }
        let (raw, body) = diff.split_at(start);
        let mut lines = raw.lines().peekable();
        lines.next()?.strip_prefix("diff --git ")?;
        let mode = match lines.peek().copied()? {
            "old mode 100644" => {
                lines.next();
                (lines.next()? == "new mode 100755").then_some(Mode::Executable)?
            }
            "old mode 100755" => {
                lines.next();
                (lines.next()? == "new mode 100644").then_some(Mode::Regular)?
            }
            _ => Mode::Unchanged,
        };
        let transfer = Transfer::from_file(file);
        let kind = if let Some(change) = transfer {
            let score = lines
                .next()?
                .strip_prefix("similarity index ")?
                .strip_suffix('%')?
                .parse::<u8>()
                .ok()?;
            if score != change.score || (score == 100) != body.is_empty() {
                return None;
            }
            let (from, to) = if change.kind == Kind::Copy {
                ("copy from ", "copy to ")
            } else {
                ("rename from ", "rename to ")
            };
            lines.next()?.strip_prefix(from)?;
            lines.next()?.strip_prefix(to)?;
            change.kind
        } else if mode != Mode::Unchanged && file.status == "M" {
            Kind::Mode
        } else {
            if !body.is_empty() || mode != Mode::Unchanged {
                return None;
            }
            let op = lines.next()?;
            let (before, after) = lines.next()?.strip_prefix("index ")?.split_once("..")?;
            if before.len() != after.len() {
                return None;
            }
            match (file.status.as_str(), op) {
                ("A", "new file mode 100644" | "new file mode 100755")
                    if empty_blob(after) && before.bytes().all(|b| b == b'0') =>
                {
                    Kind::EmptyAdd
                }
                ("D", "deleted file mode 100644" | "deleted file mode 100755")
                    if empty_blob(before) && after.bytes().all(|b| b == b'0') =>
                {
                    Kind::EmptyDelete
                }
                _ => return None,
            }
        };
        if !body.is_empty() {
            lines.next()?.strip_prefix("index ")?;
            lines.next()?.strip_prefix("--- ")?;
            lines.next()?.strip_prefix("+++ ")?;
            hunk_range(head.get(start..)?.lines().next()?)?;
        }
        if lines.next().is_some() {
            return None;
        }
        let (old, path) = PathLabel::pair(file);
        Some((
            Self {
                kind,
                transfer,
                mode,
                old,
                path,
                raw: raw.into(),
                expanded: Cell::new(false),
            },
            body,
        ))
    }
}

impl PatchData {
    pub(in crate::ui) fn parse_commit(diff: &str, file: &ChangedFile, tab: u8) -> Self {
        Self::parse_commit_while(diff, file, tab, &|| true).expect("unconditional parse")
    }

    pub(super) fn parse_commit_while(
        diff: &str,
        file: &ChangedFile,
        tab: u8,
        current: &dyn Fn() -> bool,
    ) -> Option<Self> {
        let (summary, body) = Summary::parse(diff, file).map_or((None, diff), |(summary, body)| {
            (Some(Box::new(summary)), body)
        });
        let mut data = Self::parse_while(body, Some(&file.path), tab, current)?;
        data.summary = summary;
        data.context = super::context::Layout::from_patch(diff, &data).map(Box::new);
        Some(data)
    }
}

impl Summary {
    fn title(&self) -> &'static str {
        if let Some(change) = self.transfer
            && change.score < 100
        {
            return change.label();
        }
        match self.kind {
            Kind::Move => tr!(LOG_FILE_MOVE_TITLE),
            Kind::Rename => tr!(LOG_FILE_RENAME_TITLE),
            Kind::Copy => tr!(LOG_FILE_COPY_TITLE),
            Kind::EmptyAdd => tr!(LOG_FILE_EMPTY_ADDED),
            Kind::EmptyDelete => tr!(LOG_FILE_EMPTY_DELETED),
            Kind::Mode => match self.mode {
                Mode::Executable => tr!(LOG_FILE_EXECUTABLE),
                Mode::Regular => tr!(LOG_FILE_NOT_EXECUTABLE),
                Mode::Unchanged => tr!(LOG_FILE_MODE_CHANGED),
            },
        }
    }

    fn detail(label: &'static str, value: &PathLabel, current: bool, id: &'static str) -> Div {
        let t = theme();
        div()
            .flex()
            .items_center()
            .gap(rems(0.5))
            .min_w_0()
            .h(rems(1.56))
            .flex_shrink_0()
            .child(
                div()
                    .w(rems(2.5))
                    .flex_shrink_0()
                    .text_size(rems(0.7))
                    .text_color(rgb(t.muted))
                    .child(label),
            )
            .child(
                elide(value.display.clone())
                    .id(id)
                    .tooltip(shared_tooltip(value.full.clone()))
                    .flex_1()
                    .text_ellipsis_middle()
                    .font_family(mono_font())
                    .text_size(rems(0.75))
                    .text_color(rgb(if current { t.text } else { t.muted })),
            )
    }

    pub(super) fn pending(file: &ChangedFile) -> Option<Box<Self>> {
        let transfer = Transfer::from_file(file)?;
        let (old, path) = PathLabel::pair(file);
        Some(Box::new(Self {
            kind: transfer.kind,
            transfer: Some(transfer),
            mode: Mode::Unchanged,
            path,
            old,
            raw: SharedString::default(),
            expanded: Cell::new(false),
        }))
    }

    fn toggle(&self, patch: &Rc<ParsedPatch>, cx: &mut Context<DesktopView>) -> Control {
        let t = theme();
        let mixed = !patch.lines.is_empty();
        let expanded = self.expanded.get();
        let label = match (mixed, expanded) {
            (false, false) => tr!(LOG_FILE_SHOW_RAW),
            (false, true) => tr!(LOG_FILE_HIDE_RAW),
            (true, false) => tr!(LOG_FILE_SHOW_HEADER),
            (true, true) => tr!(LOG_FILE_HIDE_HEADER),
        };
        let weak = Rc::downgrade(patch);
        div()
            .id("commit-file-raw")
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(expanded)
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(3.))
            .rounded(px(4.))
            .h(rems(1.35))
            .flex_shrink_0()
            .text_size(rems(0.71))
            .text_color(rgb(t.muted))
            .map(Control::tool)
            .child(icon_sized(
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                t.muted,
                13.,
            ))
            .when(!mixed, |d| d.child(label))
            .when(mixed, |d| d.tooltip(tooltip(label.into())))
            .on_click(cx.listener(move |_, _, _, cx| {
                if let Some(patch) = weak.upgrade()
                    && let Some(summary) = &patch.summary
                {
                    summary.expanded.set(!summary.expanded.get());
                    cx.notify();
                }
            }))
    }

    pub(super) fn render(
        &self,
        patch: Option<&Rc<ParsedPatch>>,
        cx: &mut Context<DesktopView>,
    ) -> Stateful<Div> {
        let t = theme();
        let mixed = patch.map_or_else(
            || self.transfer.is_some_and(|t| t.score < 100),
            |p| !p.lines.is_empty(),
        );
        let expanded = self.expanded.get();
        let (glyph, color) = match self.kind {
            Kind::Move => (Icon::Folder, t.brand_text),
            Kind::Copy => (Icon::Copy, t.brand_text),
            Kind::Rename => (Icon::File, t.brand_text),
            Kind::Mode => (Icon::Settings, t.brand_text),
            Kind::EmptyAdd => (Icon::Add, t.success),
            Kind::EmptyDelete => (Icon::Minus, t.error),
        };
        let mut heading = div()
            .flex()
            .items_center()
            .min_w_0()
            .flex_shrink_0()
            .gap(rems(0.4))
            .child(icon(glyph, color))
            .child(
                elide(self.title())
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(rems(0.82)),
            )
            .when_some(self.transfer, |d, c| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(t.muted))
                        .text_size(rems(0.69))
                        .child(c.similarity()),
                )
            });
        let mut toggle = patch.map(|patch| self.toggle(patch, cx));
        if mixed {
            heading = heading.children(toggle.take());
        }
        let mut panel = div()
            .id("commit-file-summary")
            .overflow_y_scroll()
            .min_w_0()
            .min_h_0()
            .when(mixed, |d| {
                d.max_h(rems(7.5))
                    .border_b_1()
                    .border_color(rgb(t.border))
                    .bg(rgb(t.card))
            })
            .when(!mixed, |d| d.flex_1().bg(rgb(t.panel)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .max_w(rems(56.))
                    .px(rems(0.92))
                    .py(rems(if mixed { 0.42 } else { 0.95 }))
                    .gap(rems(if mixed { 0.12 } else { 0.48 }))
                    .child(heading)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .when_some(self.old.as_ref(), |d, old| {
                                d.child(Self::detail(
                                    tr!(LOG_FILE_ORIGINAL_PATH),
                                    old,
                                    false,
                                    "commit-change-from",
                                ))
                            })
                            .child(Self::detail(
                                if self.old.is_some() {
                                    tr!(LOG_FILE_NEW_PATH)
                                } else {
                                    tr!(LOG_FILE_PATH)
                                },
                                &self.path,
                                true,
                                "commit-change-to",
                            ))
                            .when(self.mode != Mode::Unchanged, |d| {
                                d.child(Self::detail(
                                    tr!(LOG_FILE_MODE),
                                    &PathLabel::new(
                                        if self.mode == Mode::Executable {
                                            "100644 → 100755"
                                        } else {
                                            "100755 → 100644"
                                        }
                                        .into(),
                                        0,
                                    ),
                                    true,
                                    "commit-change-mode",
                                ))
                            }),
                    )
                    .when(
                        patch.is_some()
                            && !mixed
                            && !matches!(self.kind, Kind::EmptyAdd | Kind::EmptyDelete),
                        |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(rems(0.35))
                                    .text_size(rems(0.73))
                                    .text_color(rgb(t.brand_text))
                                    .child("✓")
                                    .child(tr!(LOG_FILE_CONTENT_SAME)),
                            )
                        },
                    )
                    .when(patch.is_none(), |d| {
                        d.child(
                            div()
                                .text_size(rems(0.73))
                                .text_color(rgb(t.muted))
                                .child(tr!(LOG_LOADING_DIFF_ACTION)),
                        )
                    })
                    .children(toggle.map(|button| {
                        div()
                            .flex()
                            .items_center()
                            .border_t_1()
                            .border_color(rgb(t.border))
                            .pt(rems(0.35))
                            .child(button)
                    })),
            );
        if expanded {
            let raw = self.raw.clone();
            panel = panel.child(
                div()
                    .mx(rems(0.75))
                    .mb(rems(0.7))
                    .flex()
                    .items_start()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(t.border))
                    .bg(rgb(t.card))
                    .child(
                        div()
                            .id("commit-raw-body")
                            .min_w_0()
                            .flex_1()
                            .overflow_x_scroll()
                            .p(rems(0.48))
                            .font_family(mono_font())
                            .text_size(rems(0.71))
                            .text_color(rgb(t.muted))
                            .whitespace_nowrap()
                            .child(raw.clone()),
                    )
                    .child(
                        icon_button("copy-commit-header", Icon::Copy, tr!(COMMON_COPY)).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(raw.to_string()))
                            },
                        ),
                    ),
            );
        }
        panel
    }
}

impl ParsedPatch {
    pub(in crate::ui) fn with_file_summary(
        self: &Rc<Self>,
        cx: &mut Context<DesktopView>,
        code: impl FnOnce(&mut Context<DesktopView>) -> AnyElement,
    ) -> AnyElement {
        let Some(summary) = &self.summary else {
            return code(cx);
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(summary.render(Some(self), cx))
            .when(!self.lines.is_empty(), |d| d.child(code(cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(status: &str, old: Option<&str>, path: &str) -> ChangedFile {
        ChangedFile {
            status: status.into(),
            previous_path: old.map(PathBuf::from),
            path: path.into(),
        }
    }

    const MOVE: &str = "diff --git a/src/linux.rs b/src/linux/linux.rs\nsimilarity index 100%\nrename from src/linux.rs\nrename to src/linux/linux.rs\n";

    #[test]
    fn move_has_one_basename_and_preserves_the_raw_patch() {
        let change = file("R100", Some("src/linux.rs"), "src/linux/linux.rs");
        assert_eq!(row_name(&change), "linux.rs");
        let (patch, job) = PatchData::parse_commit(MOVE, &change, 4).finish();
        assert!(job.is_none() && patch.lines.is_empty() && patch.diff_blocks.is_empty());
        let summary = patch.summary.unwrap();
        assert_eq!(summary.kind, Kind::Move);
        assert_eq!(summary.raw.as_ref(), MOVE);
        assert_eq!(summary.old.unwrap().full.as_ref(), "src/linux.rs");
        assert_eq!(summary.path.full.as_ref(), "src/linux/linux.rs");
        assert!(!summary.expanded.get());
    }

    #[test]
    fn pending_transfer_knows_only_the_selected_paths_and_score() {
        let moved = file("R100", Some("src/linux.rs"), "src/linux/linux.rs");
        let pending = Summary::pending(&moved).unwrap();
        assert_eq!(pending.path.full.as_ref(), "src/linux/linux.rs");
        assert!(pending.raw.is_empty() && !pending.expanded.get());
        assert!(Summary::pending(&file("M", None, "src/lib.rs")).is_none());
        assert!(Summary::pending(&file("R100", None, "src/lib.rs")).is_none());
    }

    #[test]
    fn rename_copy_and_move_use_the_original_paths_including_non_ascii() {
        let renamed = file("R100", Some("src/旧 名.rs"), "src/新 名.rs");
        assert_eq!(row_name(&renamed), "旧 名.rs → 新 名.rs");
        let (summary, _) = Summary::parse(MOVE, &renamed).unwrap();
        assert_eq!(summary.kind, Kind::Rename);
        assert_eq!(summary.old.unwrap().full.as_ref(), "src/旧 名.rs");
        let copy = file("C100", Some("src/linux.rs"), "src/linux/linux.rs");
        let (summary, _) = Summary::parse(&MOVE.replace("rename ", "copy "), &copy).unwrap();
        assert_eq!(summary.kind, Kind::Copy);
        assert!(Summary::parse(MOVE, &copy).is_none());
        let nested = file(
            "R100",
            Some("docs/translation/设计/old/reference-guide.md"),
            "docs/translation/设计/new/reference-guide.md",
        );
        let (old, new) = PathLabel::pair(&nested);
        assert_eq!(old.unwrap().display.as_ref(), "…/old/reference-guide.md");
        assert_eq!(new.display.as_ref(), "…/new/reference-guide.md");
    }

    #[test]
    fn mixed_changes_keep_hunk_numbers_blocks_and_source_text() {
        let file = file("R082", Some("src/linux.rs"), "src/linux/linux.rs");
        let raw = MOVE.replace("100%", "82%")
            + "index abc1234..def5678 100644\n--- a/src/linux.rs\n+++ b/src/linux/linux.rs\n";
        let code = "@@ -3 +3 @@\n-first\n+second\n@@ -42 +42 @@\n-third\n+fourth\n";
        let diff = format!("{raw}{code}");
        let (patch, _) = PatchData::parse_commit(&diff, &file, 4).finish();
        let summary = patch.summary.as_ref().unwrap();
        assert_eq!(summary.raw.as_ref(), raw);
        assert_eq!(summary.transfer.unwrap().score, 82);
        assert_eq!(patch.diff_blocks.len(), 2);
        assert_eq!(patch.unified_block_rows.len(), 2);
        let row = patch.row_for_new_line(42, false, false).unwrap();
        // Unified navigation lands on the first side of a replacement.
        assert_eq!(patch.lines[row].old, Some(42));
        assert_eq!(patch.lines[row + 1].new, Some(42));
        assert_eq!(
            patch
                .code_line_at(DiffSelectionSide::Unified, row + 1)
                .as_deref(),
            Some("fourth")
        );
        assert!(
            !patch
                .lines
                .iter()
                .any(|l| l.text.starts_with("rename from"))
        );
    }

    #[test]
    fn mode_changes_can_accompany_a_move_or_a_code_change() {
        let entry = file("M", None, "build.sh");
        let mode = "diff --git a/build.sh b/build.sh\nold mode 100644\nnew mode 100755\n";
        let (summary, body) = Summary::parse(mode, &entry).unwrap();
        assert_eq!(summary.mode, Mode::Executable);
        assert!(body.is_empty());
        let mixed = format!(
            "{mode}index 1111111..2222222\n--- a/build.sh\n+++ b/build.sh\n@@ -1 +1 @@\n-test\n+build\n"
        );
        assert!(!Summary::parse(&mixed, &entry).unwrap().1.is_empty());
        let moved = MOVE.replace(
            "similarity index",
            "old mode 100755\nnew mode 100644\nsimilarity index",
        );
        let (summary, _) = Summary::parse(
            &moved,
            &file("R100", Some("src/linux.rs"), "src/linux/linux.rs"),
        )
        .unwrap();
        assert_eq!(summary.mode, Mode::Regular);
        assert_eq!(summary.kind, Kind::Move);
    }

    #[test]
    fn empty_files_require_an_empty_object_not_just_missing_hunks() {
        let add = file("A", None, "a");
        let delete = file("D", None, "a");
        let text = "diff --git a/a b/a\nnew file mode 100644\nindex 0000000..e69de29\n";
        assert_eq!(Summary::parse(text, &add).unwrap().0.kind, Kind::EmptyAdd);
        let gone = "diff --git a/a b/a\ndeleted file mode 100755\nindex 473a0f4c..00000000\n";
        assert_eq!(
            Summary::parse(gone, &delete).unwrap().0.kind,
            Kind::EmptyDelete
        );
        assert!(Summary::parse(&text.replace("e69de29", "2f84812"), &add).is_none());
        assert!(Summary::parse(&format!("{text}Binary files differ\n"), &add).is_none());
        assert!(Summary::parse(&format!("{text}{gone}"), &add).is_none());
    }

    #[test]
    fn incomplete_unknown_or_oversize_headers_keep_the_normal_view() {
        let change = file("R100", Some("src/linux.rs"), "src/linux/linux.rs");
        for bad in [
            String::new(),
            MOVE.replace("100%", "73%"),
            MOVE.replace("rename to", "missing"),
            format!("{MOVE}Binary files a/a and b/a differ\n"),
            format!("{MOVE}{}", "x".repeat(50_000)),
            format!("{MOVE}{MOVE}"),
        ] {
            let data = PatchData::parse_commit(&bad, &change, 4);
            assert!(data.summary.is_none());
            assert_eq!(data.lines.len(), bad.lines().count());
        }
        assert!(
            PatchData::parse(MOVE, Some(&change.path), 4)
                .summary
                .is_none()
        );
    }
}
