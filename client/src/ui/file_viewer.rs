use githalo::i18n::msg;
use githalo::image_diff::{Side, Version};
use githalo::tr;
use githalo::tr_format;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Stdio};

use githalo::i18n::MarkdownViewMode;
use githalo::markdown::{self, ResolvedLink};
use githalo::project_files::{
    FileVersion, GutterDiffHunk, GutterDiffKind, ProjectFileSave, TextEncoding, renamed_path,
};
use githalo::syntax;
use githalo::workspace::{
    Action, ChangedFile, FileGitStatus, OpenProjectFile, Panel, ProjectFileContent,
    ProjectFileMutation,
};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, App, ClipboardItem, Context, CursorStyle, Div, Entity, Focusable, FontWeight,
    MouseButton, Pixels, Role, SharedString, Window, div, prelude::*, px, rgb,
};

use super::code_editor::{CodeEditor, EditorEvent, PreparedDocument};
use super::components::*;
use super::file_icons::file_type_icon;
use super::markdown_preview::{MarkdownPreview, MarkdownPreviewEvent};
use super::operations::review_detail;
use super::overlay::{
    Dialog, MenuKind, Overlay, PendingDirtyAction, dialog_heading, menu_item, menu_rule,
};
use super::{Confirm, DesktopView, TextField, text_field};

fn is_html(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

// Encode a local path as a file URL. Characters such as #, ? and % belong to
// the filename, not to a fragment, a query or an existing escape sequence.
fn browser_file_url(path: &Path) -> std::io::Result<url::Url> {
    #[cfg(windows)]
    let path = &githalo::platform::shell_path(path);
    url::Url::from_file_path(path).map_err(|_| std::io::ErrorKind::InvalidInput.into())
}

struct MarkdownLayout {
    mode: MarkdownViewMode,
    editor_width: Pixels,
    split_fits: bool,
    toc_fits: bool,
}

fn markdown_layout(
    requested: MarkdownViewMode,
    available: Pixels,
    preferred: Option<Pixels>,
    scale: f32,
) -> MarkdownLayout {
    let pane_min = px(245. * scale);
    let width = (available - px(5.)).max(px(0.));
    let split_fits = width >= pane_min * 2.;
    let mode = if !split_fits && requested == MarkdownViewMode::Split {
        MarkdownViewMode::Source
    } else {
        requested
    };
    let editor_width = if split_fits {
        preferred
            .unwrap_or(width * 0.5)
            .clamp(pane_min, width - pane_min)
    } else {
        available
    };
    let preview_width = if mode == MarkdownViewMode::Split {
        width - editor_width
    } else {
        available
    };
    MarkdownLayout {
        mode,
        editor_width,
        split_fits,
        toc_fits: mode != MarkdownViewMode::Source && preview_width >= px(580. * scale),
    }
}

pub(super) struct FileViewerUi {
    pub(super) tree_filter: Entity<TextField>,
    pub(super) find_input: Entity<TextField>,
    pub(super) replace_input: Entity<TextField>,
    pub(super) goto_input: Entity<TextField>,
    pub(super) find_bar_open: bool,
    pub(super) replace_bar_open: bool,
    pub(super) find_case_sensitive: bool,
    pub(super) goto_bar_open: bool,
    pub(super) selected_tree_path: Option<PathBuf>,
    pub(super) pending_focus_path: Option<PathBuf>,
    pub(super) pending_inline_blame: BTreeSet<PathBuf>,
    pub(super) force_reload_paths: HashSet<PathBuf>,
    pub(super) markdown_editor_width: Option<Pixels>,
    pub(super) markdown_split_drag: Option<(Pixels, Pixels)>,
    workbook: std::cell::RefCell<Option<Entity<super::spreadsheet::Workbook>>>,
    workbook_locations: std::cell::RefCell<super::spreadsheet::PinnedLocations>,
    editors: BTreeMap<PathBuf, Entity<CodeEditor>>,
    // A single, inert previous preview while the next text read is pending.
    previous_preview: Option<(PathBuf, Entity<CodeEditor>)>,
    markdown_previews: BTreeMap<PathBuf, Entity<MarkdownPreview>>,
    pending_markdown_anchors: BTreeMap<PathBuf, String>,
    pending_markdown_link: Option<(PathBuf, gpui::Task<()>)>,
    worktree: Option<WorktreeTarget>,
}

impl FileViewerUi {
    pub(super) fn new(window: &mut Window, cx: &mut Context<DesktopView>) -> Self {
        let tree_filter = cx.new(|cx| {
            TextField::new(msg::EDITOR_FILTER_FILES_ACTION, String::new(), false, cx)
                .with_char_limit(githalo::project_files::search::QUERY_LIMIT)
        });
        cx.subscribe(&tree_filter, |view, _, _: &text_field::LimitReached, cx| {
            view.notice = Some(tr_format!(
                FileSearchQueryLimit,
                limit = githalo::project_files::search::QUERY_LIMIT
            ));
            cx.notify();
        })
        .detach();
        cx.subscribe(&tree_filter, |view, _, _: &text_field::Changed, cx| {
            view.sync_file_search(cx);
            cx.notify();
        })
        .detach();

        let find_input =
            cx.new(|cx| TextField::new(msg::EDITOR_FIND_FILE_ACTION, String::new(), false, cx));
        cx.subscribe_in(
            &find_input,
            window,
            |view, _, _: &text_field::Changed, window, cx| {
                view.sync_active_editor_find(window, cx);
                cx.notify();
            },
        )
        .detach();

        let replace_input =
            cx.new(|cx| TextField::new(msg::EDITOR_REPLACE_ACTION, String::new(), false, cx));
        cx.subscribe(&replace_input, |_, _, _: &text_field::Changed, cx| {
            cx.notify();
        })
        .detach();

        let goto_input =
            cx.new(|cx| TextField::new(msg::EDITOR_LINE_NUMBER_ACTION, String::new(), false, cx));
        cx.subscribe(&goto_input, |_, _, _: &text_field::Changed, cx| {
            cx.notify();
        })
        .detach();

        Self {
            tree_filter,
            find_input,
            replace_input,
            goto_input,
            find_bar_open: false,
            replace_bar_open: false,
            find_case_sensitive: false,
            goto_bar_open: false,
            selected_tree_path: None,
            pending_focus_path: None,
            pending_inline_blame: BTreeSet::new(),
            force_reload_paths: HashSet::new(),
            markdown_editor_width: None,
            markdown_split_drag: None,
            workbook: Default::default(),
            workbook_locations: Default::default(),
            editors: BTreeMap::new(),
            previous_preview: None,
            markdown_previews: BTreeMap::new(),
            pending_markdown_anchors: BTreeMap::new(),
            pending_markdown_link: None,
            worktree: None,
        }
    }

    pub(super) fn rehighlight_all(&self, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.rehighlight(cx));
        }
        for preview in self.markdown_previews.values() {
            preview.update(cx, |p, cx| p.rehighlight(cx));
        }
    }

    pub(super) fn remeasure_previews(&self, cx: &mut Context<DesktopView>) {
        for preview in self.markdown_previews.values() {
            preview.update(cx, |p, cx| p.remeasure(cx));
        }
    }

    pub(super) fn invalidate_editor_layouts(&self, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.invalidate_layout_for_style_change(cx));
        }
    }

    pub(super) fn set_editors_soft_wrap(&self, on: bool, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_soft_wrap(on, cx));
        }
    }

    pub(super) fn set_editors_line_numbers(&self, on: bool, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_show_line_numbers(on, cx));
        }
    }

    pub(super) fn set_editors_git_markers(&self, on: bool, cx: &mut Context<DesktopView>) {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_show_git_markers(on, cx));
        }
    }

    pub(super) fn set_editors_inline_blame(
        &self,
        on: bool,
        cx: &mut Context<DesktopView>,
    ) -> Vec<PathBuf> {
        for editor in self.editors.values() {
            editor.update(cx, |ed, cx| ed.set_show_inline_blame(on, cx));
        }
        self.editors.keys().cloned().collect()
    }

    pub(super) fn set_markdown_toc_visible(&self, visible: bool, cx: &mut Context<DesktopView>) {
        for preview in self.markdown_previews.values() {
            preview.update(cx, |p, cx| p.set_toc_visible(visible, cx));
        }
    }

    pub(super) fn is_dirty(&self, path: &Path, cx: &App) -> bool {
        self.editors
            .get(path)
            .is_some_and(|editor| editor.read(cx).is_dirty())
    }

    pub(super) fn has_dirty_editors(&self, cx: &App) -> bool {
        self.editors.values().any(|ed| ed.read(cx).is_dirty())
    }

    pub(super) fn dirty_editor_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.editors
            .iter()
            .filter(|(_, ed)| ed.read(cx).is_dirty())
            .map(|(path, _)| path.clone())
            .collect()
    }

    pub(super) fn collect_dirty_saves(&self, cx: &App) -> Vec<ProjectFileSave> {
        self.editors
            .values()
            .filter_map(|ed| ed.read(cx).pending_save())
            .collect()
    }

    pub(super) fn collect_dirty_save_for_path(
        &self,
        path: &Path,
        cx: &App,
    ) -> Option<ProjectFileSave> {
        self.editors.get(path)?.read(cx).pending_save()
    }

    fn redirect_open(&mut self, from: &Path, to: &Path) {
        for path in [&mut self.pending_focus_path, &mut self.selected_tree_path] {
            if path.as_deref() == Some(from) {
                *path = Some(to.to_owned());
            }
        }
        if self.pending_inline_blame.remove(from) {
            self.pending_inline_blame.insert(to.to_owned());
        }
        if let Some(anchor) = self.pending_markdown_anchors.remove(from) {
            self.pending_markdown_anchors.insert(to.to_owned(), anchor);
        }
    }

    pub(super) fn apply_file_mutation(
        &mut self,
        change: &ProjectFileMutation,
        cx: &mut Context<DesktopView>,
    ) {
        match change {
            ProjectFileMutation::CreatedFile(path) => {
                // A new file must not inherit the previous document's undo stack,
                // saved version or preview, even if the tab was still open.
                if !self.is_dirty(path, cx) {
                    self.editors.remove(path);
                    self.markdown_previews.remove(path);
                }
                let workbook = self.workbook.get_mut();
                if workbook.as_ref().is_some_and(|e| e.read(cx).path == *path) {
                    workbook.take();
                }
                self.previous_preview = None;
                self.force_reload_paths.remove(path);
                self.pending_inline_blame.remove(path);
                self.pending_markdown_anchors.remove(path);
                self.selected_tree_path = Some(path.clone());
                self.pending_focus_path = (!is_media_preview(path)).then(|| path.clone());
            }
            ProjectFileMutation::Renamed { from, to } => {
                for path in [&mut self.selected_tree_path, &mut self.pending_focus_path]
                    .into_iter()
                    .flatten()
                {
                    if let Some(new) = renamed_path(path, from, to) {
                        *path = new;
                    }
                }
                self.previous_preview = None;
                self.pending_markdown_anchors
                    .retain(|p, _| !p.starts_with(from));
                self.force_reload_paths.retain(|p| !p.starts_with(from));
                self.pending_inline_blame = std::mem::take(&mut self.pending_inline_blame)
                    .into_iter()
                    .map(|p| renamed_path(&p, from, to).unwrap_or(p))
                    .collect();
                let moves: Vec<_> = self
                    .editors
                    .keys()
                    .filter_map(|p| renamed_path(p, from, to).map(|new| (p.clone(), new)))
                    .collect();
                for (old, new) in moves {
                    self.markdown_previews.remove(&old);
                    if let Some(editor) = self.editors.remove(&old)
                        && (!is_media_preview(&new) || editor.read(cx).is_dirty())
                    {
                        editor.update(cx, |ed, cx| ed.rename(new.clone(), cx));
                        self.editors.insert(new, editor);
                    }
                }
            }
            _ => return,
        }
        self.pending_markdown_link = None;
    }
}

fn is_media_preview(path: &Path) -> bool {
    githalo::image_diff::supported(path) || githalo::spreadsheet::supported(path)
}

#[derive(Clone)]
pub(super) enum ProjectEntryMenuTarget {
    File(PathBuf),
    SearchFile {
        path: PathBuf,
        results: std::sync::Weak<githalo::project_files::search::SearchResults>,
    },
    Dir(PathBuf),
    Root,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum ProjectEntryFormKind {
    NewFile,
    NewDir,
    Rename,
}

pub(super) struct ProjectEntryForm {
    pub(super) kind: ProjectEntryFormKind,
    pub(super) base_dir: PathBuf,
    pub(super) original_path: Option<PathBuf>,
    pub(super) input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DeleteProjectEntryDialog {
    pub(super) path: PathBuf,
    pub(super) is_dir: bool,
}

pub(super) struct GutterHunkPreviewDialog {
    path: PathBuf,
    hunk: std::sync::Arc<GutterDiffHunk>,
    preview: Option<Box<super::history::ReadOnlyDiff>>,
}

const MAX_PREVIEW_LINES: usize = 200;

// Make a bounded, display-only patch. Rollback and copy always use the
// original hunk, including any lines omitted from this preview.
fn gutter_preview_patch(hunk: &GutterDiffHunk, path: &Path) -> super::history::PatchData {
    let old = hunk.old_lines.len().min(MAX_PREVIEW_LINES);
    let new = hunk.new_lines.len().min(MAX_PREVIEW_LINES);
    let mut text = format!(
        "@@ -{},{} +{},{} @@\n",
        hunk.old_start,
        old,
        hunk.new_start + usize::from(new != 0),
        new
    );
    for (prefix, lines) in [('-', &hunk.old_lines[..old]), ('+', &hunk.new_lines[..new])] {
        for line in lines {
            text.push(prefix);
            text.push_str(line);
            text.push('\n');
        }
    }
    super::history::PatchData::parse(&text, Some(path), githalo::code_style::tab_size())
}

#[cfg(windows)]
pub(super) fn reveal_in_file_manager(abs_path: &Path, cx: &App) -> Result<(), String> {
    let path = githalo::platform::shell_path(abs_path);
    if path.parent().is_some() {
        cx.reveal_path(&path);
    } else {
        cx.open_with_system(&path);
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn open_with_default_app(abs_path: &Path, cx: &App) -> Result<(), String> {
    cx.open_with_system(&githalo::platform::shell_path(abs_path));
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn reveal_in_file_manager(abs_path: &Path, _cx: &App) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg("-R").arg(abs_path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(abs_path.parent().unwrap_or(abs_path));
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| tr_format!(EditorFailedLaunchFileManager, e))
}

#[cfg(not(windows))]
pub(super) fn open_with_default_app(abs_path: &Path, _cx: &App) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("open");
        c.arg(abs_path);
        c
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(abs_path);
        c
    };

    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| tr_format!(EditorFailedOpenDefaultApp, e))
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// A pending read may show a labelled, non-interactive previous document.
pub(super) fn previous_file_preview(source: &Path, previous: &Entity<CodeEditor>) -> AnyElement {
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .opacity(0.55)
                .child(previous.clone()),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(12.))
                .child(pill(
                    tr_format!(
                        FilesPreviousPreview,
                        name = source.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    theme().card,
                    theme().border,
                    theme().muted,
                )),
        )
        .into_any_element()
}

impl DesktopView {
    // Opening the saved file is always explicit. Browser discovery and launch
    // can involve OS services, so keep both off the rendering thread.
    fn open_html_in_browser(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let launch = cx.background_executor().spawn(async move {
            let url = browser_file_url(&path)?;
            webbrowser::open(url.as_str())
        });
        cx.spawn(async move |view, cx| {
            if let Err(error) = launch.await {
                let _ = view.update(cx, |view, cx| {
                    view.notice = Some(tr_format!(EditorBrowserFailed, error));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn sync_file_viewer(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let worktree = self.active_worktree().cloned();
        if self.file_viewer_ui.worktree != worktree {
            self.file_search_ui = Default::default();
            self.file_viewer_ui.worktree = worktree;
            self.file_viewer_ui.selected_tree_path = None;
            self.file_viewer_ui.pending_focus_path = None;
            self.file_viewer_ui.pending_inline_blame.clear();
            self.file_viewer_ui.force_reload_paths.clear();
            self.file_viewer_ui.markdown_split_drag = None;
            self.file_viewer_ui.workbook.get_mut().take();
            self.file_viewer_ui.workbook_locations = Default::default();
            self.file_viewer_ui.editors.clear();
            self.file_viewer_ui.previous_preview = None;
            self.file_viewer_ui.markdown_previews.clear();
            self.file_viewer_ui.pending_markdown_anchors.clear();
            self.file_viewer_ui.pending_markdown_link = None;
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.replace_bar_open = false;
            self.file_viewer_ui.goto_bar_open = false;
            if let Some(window) = window {
                self.file_viewer_ui
                    .tree_filter
                    .update(cx, |f, cx| f.clear(window, cx));
                self.file_viewer_ui
                    .find_input
                    .update(cx, |f, cx| f.clear(window, cx));
                self.file_viewer_ui
                    .replace_input
                    .update(cx, |f, cx| f.clear(window, cx));
                self.file_viewer_ui
                    .goto_input
                    .update(cx, |f, cx| f.clear(window, cx));
            }
        }

        if let Some((from, to)) = self.workspace.project_file_redirect.take() {
            self.file_viewer_ui.redirect_open(&from, &to);
        }
        if self
            .file_viewer_ui
            .pending_markdown_link
            .as_ref()
            .is_some_and(|(from, _)| !self.markdown_link_visible(from, None))
        {
            self.file_viewer_ui.pending_markdown_link = None;
        }
        self.sync_file_search(cx);
        if !self
            .active_open_project_file()
            .is_some_and(|f| f.loading && f.content.is_none())
        {
            self.file_viewer_ui.previous_preview = None;
        }
        let open_paths: HashSet<&PathBuf> = self
            .workspace
            .open_project_files
            .iter()
            .map(|f| &f.path)
            .collect();
        let locations = self.file_viewer_ui.workbook_locations.get_mut();
        locations.retain_open(&open_paths);
        let workbook = self.file_viewer_ui.workbook.get_mut();
        if let Some(entity) = workbook {
            let book = entity.read(cx);
            let open = self.workspace.open_project_files.iter().find(|open| {
                open.path == book.path
                    && matches!(open.content, Some(ProjectFileContent::Spreadsheet))
            });
            if open.is_none() {
                workbook.take();
            } else if self
                .workspace
                .active_project_file
                .as_ref()
                .is_some_and(|current| current != &book.path)
            {
                if open.is_some_and(|file| !file.preview && file.revision == book.revision) {
                    entity.update(cx, |v, _| v.suspend(locations));
                }
                workbook.take();
            }
        }
        self.file_viewer_ui
            .pending_inline_blame
            .retain(|p| open_paths.contains(p));
        self.file_viewer_ui
            .force_reload_paths
            .retain(|p| open_paths.contains(p));
        self.file_viewer_ui
            .pending_markdown_anchors
            .retain(|p, _| open_paths.contains(p));
        self.file_viewer_ui
            .editors
            .retain(|p, _| open_paths.contains(p));
        self.file_viewer_ui
            .markdown_previews
            .retain(|p, _| open_paths.contains(p));

        for open in &mut self.workspace.open_project_files {
            if let Some(editor) = self.file_viewer_ui.editors.get(&open.path).cloned() {
                let force = !open.loading
                    && self.file_viewer_ui.force_reload_paths.remove(&open.path)
                    && open.error.is_none()
                    && !open.from_save;
                let gutter = open.gutter_diff.clone();
                let blame = open.inline_blame.clone();
                let blame_loading = open.inline_blame_loading;

                editor.update(cx, |ed, cx| {
                    ed.set_gutter_diff(gutter, cx);
                    ed.set_inline_blame(blame, blame_loading, cx);
                    if let Some(ProjectFileContent::Text {
                        truncated,
                        encoding,
                        ..
                    }) = &open.content
                    {
                        // Promotion is independent of disk revision and must not
                        // replace the editor, selection, undo stack or scroll.
                        if force || !ed.is_dirty() || open.from_save {
                            ed.set_read_only(
                                open.preview || *truncated || !encoding.is_editable(),
                                cx,
                            );
                        }
                        if !force && open.revision <= ed.base_revision() {
                            return;
                        }
                        ed.sync_saved_revision(open, force, cx);
                    }
                });
            }
        }
    }

    /// Ensure every loaded text project file has an interactive `CodeEditor` entity subscribed with
    /// full `Window` access (called at the start of `DesktopView::render`).
    pub(super) fn ensure_project_file_editors(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        struct PendingEditor {
            path: PathBuf,
            document: PreparedDocument,
            revision: u64,
            version: Option<FileVersion>,
            read_only: bool,
            preview: bool,
            gutter: std::sync::Arc<githalo::project_files::GutterDiffMap>,
            blame: Option<std::sync::Arc<Vec<githalo::workspace::BlameLine>>>,
            blame_loading: bool,
        }
        let pending: Vec<PendingEditor> = self
            .workspace
            .open_project_files
            .iter_mut()
            .filter_map(|open| {
                if self.file_viewer_ui.editors.contains_key(&open.path) {
                    return None;
                }
                let Some(ProjectFileContent::Text {
                    content,
                    truncated,
                    encoding,
                    ..
                }) = &open.content
                else {
                    return None;
                };
                Some(PendingEditor {
                    path: open.path.clone(),
                    document: open
                        .prepared
                        .take()
                        .map(|d| *d)
                        .unwrap_or_else(|| PreparedDocument::new(&open.path, content)),
                    revision: open.revision,
                    version: open.version,
                    read_only: *truncated || open.preview || !encoding.is_editable(),
                    preview: open.preview,
                    gutter: open.gutter_diff.clone(),
                    blame: open.inline_blame.clone(),
                    blame_loading: open.inline_blame_loading,
                })
            })
            .collect();

        for PendingEditor {
            path,
            document,
            revision,
            version,
            read_only,
            preview,
            gutter,
            blame,
            blame_loading,
        } in pending
        {
            let editor = cx.new(|cx| {
                let mut ed = CodeEditor::from_prepared(
                    path.clone(),
                    document,
                    revision,
                    version,
                    read_only,
                    cx,
                );
                ed.set_gutter_diff(gutter, cx);
                ed.set_inline_blame(blame, blame_loading, cx);
                if preview {
                    ed.set_show_inline_blame(false, cx);
                }
                ed
            });
            cx.subscribe_in(
                &editor,
                window,
                |view, sender, event: &EditorEvent, window, cx| match event {
                    EditorEvent::Changed => {
                        // Discard only the edits the user saw when confirming
                        // reload. New typing while the read is pending wins.
                        view.file_viewer_ui
                            .force_reload_paths
                            .remove(sender.read(cx).path());
                        view.retain_active_tab();
                        cx.notify();
                    }
                    EditorEvent::CursorMoved => {
                        cx.notify();
                    }
                    EditorEvent::GutterContextMenu { line_idx, position } => {
                        view.open_menu(
                            MenuKind::EditorGutter {
                                path: sender.read(cx).path().to_owned(),
                                line_idx: *line_idx,
                            },
                            *position,
                            window,
                            cx,
                        );
                    }
                    EditorEvent::GutterHunkClick { line_idx } => {
                        view.open_gutter_hunk_dialog(
                            sender.read(cx).path().to_owned(),
                            *line_idx,
                            window,
                            cx,
                        );
                    }
                    EditorEvent::BlameLineClick {
                        commit_oid,
                        line_idx,
                        position,
                    } => {
                        let Some(target) = view.active_worktree().cloned() else {
                            return;
                        };
                        view.open_menu(
                            MenuKind::EditorBlameCommit {
                                target,
                                oid: commit_oid.clone(),
                                path: sender.read(cx).path().to_owned(),
                                line_idx: *line_idx,
                            },
                            *position,
                            window,
                            cx,
                        );
                    }
                    EditorEvent::OpenFind {
                        replace,
                        initial_query,
                    } => {
                        view.open_editor_find_bar(*replace, initial_query.clone(), window, cx);
                    }
                    EditorEvent::OpenGotoLine => {
                        view.open_editor_goto_bar(window, cx);
                    }
                },
            )
            .detach();
            self.file_viewer_ui
                .editors
                .insert(path.clone(), editor.clone());
            if self.file_viewer_ui.pending_inline_blame.remove(&path)
                || (!preview && githalo::code_style::editor_show_inline_blame())
            {
                editor.update(cx, |ed, cx| ed.set_show_inline_blame(true, cx));
                let needs_load = self
                    .workspace
                    .open_project_files
                    .iter()
                    .find(|f| f.path == path)
                    .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
                if needs_load {
                    self.dispatch(Action::LoadProjectFileBlame(path.clone()), cx);
                }
            }
        }
        let mut focus_preview = false;
        if let Some(path) = self.file_viewer_ui.pending_focus_path.clone()
            && self.workspace.active_project_file.as_ref() == Some(&path)
            && let Some(editor) = self.file_viewer_ui.editors.get(&path)
        {
            self.file_viewer_ui.pending_focus_path = None;
            if !markdown::is_markdown_path(&path)
                || self.markdown_view_mode != MarkdownViewMode::Preview
            {
                editor.focus_handle(cx).focus(window, cx);
            } else {
                focus_preview = true;
            }
        }

        if let Some(active_path) = self.workspace.active_project_file.clone()
            && markdown::is_markdown_path(&active_path)
            && self.markdown_view_mode != MarkdownViewMode::Source
            && self.file_viewer_ui.editors.contains_key(&active_path)
        {
            self.ensure_markdown_preview_for_path(&active_path, window, cx);
            if focus_preview {
                self.focus_markdown_preview(window, cx);
            }
        }
    }

    pub(super) fn focus_markdown_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.workspace.active_project_file.as_ref()
            && let Some(preview) = self.file_viewer_ui.markdown_previews.get(path)
        {
            preview.update(cx, |p, cx| p.focus_preview(window, cx));
        } else {
            self.focus.focus(window, cx);
        }
    }

    pub(super) fn resize_markdown_split(
        &mut self,
        requested: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (_, available) =
            self.task_layout(self.main_content_width(window.viewport_size().width));
        let layout = markdown_layout(
            MarkdownViewMode::Split,
            available,
            Some(requested),
            self.ui_scale as f32 / 100.,
        );
        if layout.split_fits
            && self.file_viewer_ui.markdown_editor_width != Some(layout.editor_width)
        {
            self.file_viewer_ui.markdown_editor_width = Some(layout.editor_width);
            cx.notify();
        }
    }

    pub(super) fn ensure_markdown_preview_for_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !markdown::is_markdown_path(path) {
            return;
        }
        let Some(ed) = self.file_viewer_ui.editors.get(path).cloned() else {
            return;
        };

        let (_, width) = self.task_layout(self.main_content_width(window.viewport_size().width));
        let layout = markdown_layout(
            self.markdown_view_mode,
            width,
            self.file_viewer_ui.markdown_editor_width,
            self.ui_scale as f32 / 100.,
        );
        if layout.mode == MarkdownViewMode::Source {
            return;
        }
        let pending_anchor = self.file_viewer_ui.pending_markdown_anchors.remove(path);
        let toc_visible = self.markdown_show_toc && layout.toc_fits;
        if let Some(existing) = self.file_viewer_ui.markdown_previews.get(path).cloned() {
            let version = ed.read(cx).text_version();
            existing.update(cx, |p, cx| {
                p.set_toc_visible(toc_visible, cx);
                p.sync_version(version, cx);
                if let Some(anchor) = pending_anchor {
                    p.set_pending_anchor(Some(anchor), cx);
                }
            });
            return;
        }

        let worktree_root = self.active_worktree().map(|t| t.root.clone());
        let preview = cx.new(|cx| {
            let mut p = MarkdownPreview::new(
                path.to_path_buf(),
                worktree_root,
                ed.clone(),
                toc_visible,
                cx,
            );
            if let Some(anchor) = pending_anchor {
                p.set_pending_anchor(Some(anchor), cx);
            }
            p
        });

        let link_path = path.to_path_buf();
        cx.subscribe_in(
            &preview,
            window,
            move |view, _, event: &MarkdownPreviewEvent, window, cx| match event {
                MarkdownPreviewEvent::OpenLink { raw_url } => {
                    view.handle_markdown_link(&link_path, raw_url, window, cx);
                }
                MarkdownPreviewEvent::MissingAnchor(anchor) => {
                    if view.workspace.active_project_file.as_ref() == Some(&link_path) {
                        view.notice = Some(tr_format!(EditorHeadingAnchorNotFound, anchor));
                        cx.notify();
                    }
                }
                MarkdownPreviewEvent::HoverLink { hint } => {
                    view.set_hovered_hint(hint.clone(), cx);
                }
                MarkdownPreviewEvent::ToggleToc => {
                    view.toggle_markdown_toc(cx);
                }
            },
        )
        .detach();

        self.file_viewer_ui
            .markdown_previews
            .insert(path.to_path_buf(), preview);
    }

    fn markdown_link_visible(&self, path: &Path, window: Option<&Window>) -> bool {
        if self.overlay.is_some() || self.workspace.selected.is_none() {
            return false;
        }
        let mut mode = self.markdown_view_mode;
        if mode == MarkdownViewMode::Split
            && let Some(window) = window
        {
            // A narrow split temporarily renders only the source editor.
            let (_, width) =
                self.task_layout(self.main_content_width(window.viewport_size().width));
            mode = markdown_layout(mode, width, None, self.ui_scale as f32 / 100.).mode;
        }
        markdown_link_source(
            self.main_pane(),
            self.workspace.active_project_file.as_deref(),
            path,
            mode,
        )
    }

    fn handle_markdown_link(
        &mut self,
        current_path: &Path,
        raw_url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.markdown_link_visible(current_path, Some(window)) {
            return;
        }
        self.file_viewer_ui.pending_markdown_link = None;
        let trimmed = raw_url.trim();
        if let Some(anchor) = trimmed.strip_prefix('#') {
            self.follow_markdown_link(
                current_path,
                ResolvedLink::HeadingAnchor(anchor.into()),
                window,
                cx,
            );
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let Some(editor) = self.active_editor() else {
            return;
        };
        let version = editor.read(cx).text_version();
        let panel = self.workspace.panel;
        let path = current_path.to_path_buf();
        let raw = trimmed.to_owned();
        // Relative links require canonicalization and metadata checks. Only a
        // still-active source document may navigate when those finish.
        let task = cx.spawn_in(window, async move |weak, cx| {
            let root = target.root.clone();
            let from = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { markdown::resolve_link_target(&root, &from, &raw) })
                .await;
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.active_worktree() == Some(&target)
                        && view.workspace.panel == panel
                        && view.markdown_link_visible(&path, Some(window))
                        && view.active_editor().as_ref() == Some(&editor)
                        && editor.read(cx).text_version() == version
                    {
                        view.follow_markdown_link(&path, result, window, cx);
                    }
                });
            });
        });
        self.file_viewer_ui.pending_markdown_link = Some((current_path.to_owned(), task));
    }

    fn follow_markdown_link(
        &mut self,
        current_path: &Path,
        result: ResolvedLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            ResolvedLink::ExternalUrl(raw) => {
                if raw
                    .get(..7)
                    .is_some_and(|s| s.eq_ignore_ascii_case("mailto:"))
                {
                    cx.open_url(&raw);
                    return;
                }
                let launch = cx.background_executor().spawn(async move {
                    let url = url::Url::parse(&raw).map_err(|e| e.to_string())?;
                    webbrowser::open(url.as_str()).map_err(|e| e.to_string())
                });
                cx.spawn(async move |weak, cx| {
                    if let Err(error) = launch.await {
                        let _ = weak.update(cx, |view, cx| {
                            view.notice = Some(tr_format!(MarkdownPreviewBrowserFailed, error));
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            ResolvedLink::HeadingAnchor(anchor) => {
                if let Some(preview) = self.file_viewer_ui.markdown_previews.get(current_path) {
                    let found = preview.update(cx, |p, cx| p.scroll_to_anchor(&anchor, cx));
                    if !found {
                        self.notice = Some(tr_format!(EditorHeadingAnchorNotFound, anchor));
                        cx.notify();
                    }
                }
            }
            ResolvedLink::RepoFile { relative, anchor } => {
                if let Some(anchor) = anchor
                    && markdown::is_markdown_path(&relative)
                {
                    if let Some(preview) = self
                        .file_viewer_ui
                        .markdown_previews
                        .get(&relative)
                        .cloned()
                    {
                        preview.update(cx, |p, cx| p.set_pending_anchor(Some(anchor), cx));
                    } else {
                        self.file_viewer_ui
                            .pending_markdown_anchors
                            .insert(relative.clone(), anchor);
                    }
                }
                let focus = markdown::is_markdown_path(&relative)
                    && self.markdown_view_mode == MarkdownViewMode::Preview;
                self.open_project_file_tab(relative, focus, window, cx);
            }
            ResolvedLink::RepoDir(relative) => {
                self.dispatch(Action::ShowPanel(Panel::ProjectFiles), cx);
                self.file_viewer_ui.selected_tree_path = Some(relative.clone());
                self.dispatch(Action::ExpandProjectDir(relative), cx);
                self.refresh_app_menus(cx);
            }
            ResolvedLink::Unsupported(reason) => {
                self.notice = Some(reason);
                cx.notify();
            }
        }
    }

    pub(super) fn active_open_project_file(&self) -> Option<&OpenProjectFile> {
        let active = self.workspace.active_project_file.as_ref()?;
        self.workspace
            .open_project_files
            .iter()
            .find(|f| &f.path == active)
    }

    pub(super) fn active_code_editor(&self) -> Option<Entity<CodeEditor>> {
        self.active_editor()
    }

    fn active_editor(&self) -> Option<Entity<CodeEditor>> {
        let active = self.workspace.active_project_file.as_ref()?;
        self.file_viewer_ui.editors.get(active).cloned()
    }

    pub(super) fn preview_project_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.panel != Panel::ProjectFiles {
            return;
        }
        // Even if an editor changes before its notification is delivered, a
        // dirty file must never be eligible for replacement.
        if let Some(old) = self
            .workspace
            .open_project_files
            .iter_mut()
            .find(|f| f.preview)
            && self.file_viewer_ui.is_dirty(&old.path, cx)
        {
            old.preview = false;
        }
        if let Some(previous) = self.active_open_project_file()
            && previous.preview
            && previous.path != path
            && let Some(editor) = self.file_viewer_ui.editors.get(&previous.path)
        {
            self.file_viewer_ui.previous_preview = Some((previous.path.clone(), editor.clone()));
        }
        if !self
            .file_viewer_ui
            .tree_filter
            .focus_handle(cx)
            .is_focused(window)
        {
            self.focus.focus(window, cx);
        }
        self.file_viewer_ui.pending_focus_path = (self.markdown_view_mode
            == MarkdownViewMode::Preview
            && markdown::is_markdown_path(&path)
            && self.focus.is_focused(window))
        .then(|| path.clone());
        self.file_viewer_ui.selected_tree_path = Some(path.clone());
        self.file_viewer_ui.goto_bar_open = false;
        self.file_viewer_ui.find_bar_open = false;
        self.file_viewer_ui.replace_bar_open = false;
        self.dispatch(Action::PreviewProjectFile(path), cx);
    }

    pub(super) fn open_project_file_tab(
        &mut self,
        path: PathBuf,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.panel == Panel::Repositories {
            self.show_repo_view(Panel::ProjectFiles, cx);
        }
        self.commit_diff_expanded = false;
        self.custom_tabs.active_id = None;
        if self.working_patch_open() {
            self.show_working_patch(false, cx);
        }
        if self.stash_patch_open() {
            self.show_stash_patch(false, cx);
        }
        if self.shelf_patch_open() {
            self.show_shelf_patch(false, cx);
        }
        self.file_viewer_ui.selected_tree_path = Some(path.clone());
        if githalo::image_diff::supported(&path) || githalo::spreadsheet::supported(&path) {
            self.file_viewer_ui.pending_focus_path = None;
            self.focus.focus(window, cx);
        } else if focus_editor {
            self.file_viewer_ui.pending_focus_path = Some(path.clone());
        }
        let promote = self
            .workspace
            .open_project_files
            .iter()
            .any(|f| f.path == path && f.preview);
        self.dispatch(Action::OpenProjectFile(path.clone()), cx);
        if promote
            && githalo::code_style::editor_show_inline_blame()
            && self.file_viewer_ui.editors.contains_key(&path)
        {
            self.enable_inline_blame_for_path(&path, cx);
        }
        if focus_editor && let Some(editor) = self.file_viewer_ui.editors.get(&path).cloned() {
            self.file_viewer_ui.pending_focus_path = None;
            if self.markdown_view_mode == MarkdownViewMode::Preview
                && markdown::is_markdown_path(&path)
            {
                self.focus_markdown_preview(window, cx);
            } else {
                editor.focus_handle(cx).focus(window, cx);
            }
        }
    }

    pub(super) fn save_active_project_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(save) = self
            .active_editor()
            .and_then(|ed| ed.read(cx).pending_save())
        {
            self.save_editor_changes(vec![save], None, window, cx);
        }
    }

    pub(super) fn dismiss_editor_bars(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.file_viewer_ui.goto_bar_open {
            self.file_viewer_ui.goto_bar_open = false;
            if let Some(ed) = self.active_editor() {
                ed.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
            return true;
        }
        if self.file_viewer_ui.find_bar_open {
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.replace_bar_open = false;
            if let Some(ed) = self.active_editor() {
                ed.update(cx, |ed, cx| {
                    ed.set_find_query(String::new(), false, window, cx);
                });
                ed.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn open_editor_find_bar(
        &mut self,
        replace: bool,
        initial_query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_viewer_ui.find_bar_open = true;
        if replace {
            self.file_viewer_ui.replace_bar_open = true;
        }
        self.file_viewer_ui.goto_bar_open = false;
        if let Some(q) = initial_query
            && !q.is_empty()
        {
            self.file_viewer_ui
                .find_input
                .update(cx, |f, cx| f.set_text(q, cx));
        }
        self.sync_active_editor_find(window, cx);
        self.file_viewer_ui
            .find_input
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    pub(super) fn open_editor_goto_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_viewer_ui.goto_bar_open = true;
        let cur_line = self
            .active_editor()
            .map_or(1, |ed| ed.read(cx).cursor_line_col().0);
        self.file_viewer_ui
            .goto_input
            .update(cx, |f, cx| f.set_text(cur_line.to_string(), cx));
        self.file_viewer_ui
            .goto_input
            .focus_handle(cx)
            .focus(window, cx);
        cx.notify();
    }

    fn sync_active_editor_find(&mut self, window: &Window, cx: &mut Context<Self>) {
        let query = self.file_viewer_ui.find_input.read(cx).text().to_owned();
        let case_sensitive = self.file_viewer_ui.find_case_sensitive;
        if let Some(editor) = self.active_editor() {
            editor.update(cx, |ed, cx| {
                ed.set_find_query(query, case_sensitive, window, cx);
            });
        }
    }

    fn submit_editor_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .file_viewer_ui
            .goto_input
            .read(cx)
            .text()
            .trim()
            .to_owned();
        if let Ok(line) = raw.parse::<usize>()
            && line >= 1
            && let Some(editor) = self.active_editor()
        {
            editor.update(cx, |ed, cx| ed.goto_line(line, window, cx));
            self.file_viewer_ui.goto_bar_open = false;
            editor.focus_handle(cx).focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn request_close_project_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_viewer_ui.is_dirty(&path, cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::CloseFile(path)),
                window,
                cx,
            );
            return;
        }
        self.force_close_project_file(path, cx);
    }

    pub(super) fn force_close_project_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.file_viewer_ui.pending_inline_blame.remove(&path);
        self.file_viewer_ui.force_reload_paths.remove(&path);
        self.file_viewer_ui.pending_markdown_anchors.remove(&path);
        self.file_viewer_ui.markdown_previews.remove(&path);
        let active = self.workspace.active_project_file.as_ref() == Some(&path);
        self.dispatch(Action::CloseProjectFile(path), cx);
        if active {
            self.file_viewer_ui
                .selected_tree_path
                .clone_from(&self.workspace.active_project_file);
            self.file_viewer_ui.pending_focus_path = None;
            self.file_viewer_ui.find_bar_open = false;
            self.file_viewer_ui.goto_bar_open = false;
        }
    }

    pub(super) fn request_reload_project_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_viewer_ui.is_dirty(&path, cx) {
            self.open_confirmation(
                Dialog::UnsavedChanges(PendingDirtyAction::ReloadFile(path)),
                window,
                cx,
            );
            return;
        }
        self.force_reload_project_file(path, cx);
    }

    pub(super) fn force_reload_project_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.file_viewer_ui.editors.contains_key(&path) {
            self.file_viewer_ui.force_reload_paths.insert(path.clone());
        }
        self.dispatch(Action::ReloadProjectFile(path), cx);
    }

    pub(super) fn request_project_file_encoding(
        &mut self,
        path: PathBuf,
        encoding: TextEncoding,
        cx: &mut Context<Self>,
    ) {
        if self.file_viewer_ui.is_dirty(&path, cx) {
            self.notice = Some(tr!(EDITOR_SAVE_DRAFT_FIRST).to_owned());
            cx.notify();
            return;
        }
        if self.file_viewer_ui.editors.contains_key(&path) {
            self.file_viewer_ui.force_reload_paths.insert(path.clone());
        }
        self.dispatch(Action::SetProjectFileEncoding { path, encoding }, cx);
    }

    pub(super) fn enable_inline_blame_for_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() else {
            self.file_viewer_ui
                .pending_inline_blame
                .insert(path.to_path_buf());
            return;
        };
        if !editor.read(cx).show_inline_blame() {
            editor.update(cx, |ed, cx| ed.set_show_inline_blame(true, cx));
        }
        let needs_load = self
            .workspace
            .open_project_files
            .iter()
            .find(|f| f.path == path)
            .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
        if needs_load {
            self.dispatch(Action::LoadProjectFileBlame(path.to_path_buf()), cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_inline_blame_for_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() else {
            return;
        };
        let next = !editor.read(cx).show_inline_blame();
        editor.update(cx, |ed, cx| ed.set_show_inline_blame(next, cx));
        self.record_editor_default_inline_blame(next);
        if next {
            let needs_load = self
                .workspace
                .open_project_files
                .iter()
                .find(|f| f.path == path)
                .is_some_and(|f| f.inline_blame.is_none() && !f.inline_blame_loading);
            if needs_load {
                self.dispatch(Action::LoadProjectFileBlame(path.to_path_buf()), cx);
            }
        }
        cx.notify();
    }

    fn open_gutter_hunk_dialog(
        &mut self,
        path: PathBuf,
        line_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.file_viewer_ui.editors.get(&path) else {
            return;
        };
        let Some(hunk) = editor
            .read(cx)
            .gutter_diff()
            .hunk_for_line(line_idx)
            .cloned()
        else {
            return;
        };
        self.preview_hunk(path, hunk, window, cx);
    }

    fn preview_hunk(
        &mut self,
        path: PathBuf,
        hunk: GutterDiffHunk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hunk = std::sync::Arc::new(hunk);
        let owner = std::sync::Arc::downgrade(&hunk);
        self.open_confirmation(
            Dialog::GutterHunkPreview(GutterHunkPreviewDialog {
                path: path.clone(),
                hunk,
                preview: None,
            }),
            window,
            cx,
        );
        cx.spawn(async move |view, cx| {
            let build = owner.clone();
            let data = cx
                .background_executor()
                .spawn(async move {
                    build
                        .upgrade()
                        .map(|hunk| gutter_preview_patch(&hunk, &path))
                })
                .await;
            let Some(data) = data else {
                return;
            };
            let _ = view.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::GutterHunkPreview(dialog))) = &mut v.overlay
                    && owner.ptr_eq(&std::sync::Arc::downgrade(&dialog.hunk))
                {
                    dialog.preview = Some(Box::new(super::history::ReadOnlyDiff::new(data, cx)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn rollback_gutter_hunk(
        &mut self,
        path: &Path,
        hunk: &GutterDiffHunk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() {
            let applied = editor.update(cx, |ed, cx| ed.apply_rollback_hunk(hunk, window, cx));
            if applied {
                self.notice = Some(tr!(EDITOR_ROLLED_BACK_HUNK_EDITOR_PRESS_SAVE).to_owned());
                editor.focus_handle(cx).focus(window, cx);
                cx.notify();
            }
        }
    }

    pub(super) fn project_file_viewer(
        &self,
        open: &OpenProjectFile,
        available: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let path = open.path.clone();
        let lang_label = syntax::language_label(&path);
        let editor = self.file_viewer_ui.editors.get(&path).cloned();
        let is_markdown = markdown::is_markdown_path(&path);
        let workbook = matches!(open.content, Some(ProjectFileContent::Spreadsheet));
        let scaled_width = available / (self.ui_scale as f32 / 100.);
        let html = is_html(&path);
        let layout = markdown_layout(
            self.markdown_view_mode,
            available,
            self.file_viewer_ui.markdown_editor_width,
            self.ui_scale as f32 / 100.,
        );
        let md_mode = layout.mode;
        let show_editor = !is_markdown || md_mode != MarkdownViewMode::Preview;
        let show_preview = is_markdown && md_mode != MarkdownViewMode::Source;
        let preview = show_preview
            .then(|| self.file_viewer_ui.markdown_previews.get(&path).cloned())
            .flatten();
        let is_dirty = editor.as_ref().is_some_and(|e| e.read(cx).is_dirty());
        let is_read_only = editor.as_ref().is_some_and(|e| e.read(cx).is_read_only());
        let (git_status, ignored) = self.workspace.project_file_decoration(&path);
        let target = self.active_worktree().cloned();
        let abs_path = target.as_ref().map(|t| t.root.join(&path));

        let breadcrumbs = path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" / ");

        let p_history = path.clone();
        let abs_open = abs_path.clone();

        let save_label = if cfg!(target_os = "macos") {
            tr!(EDITOR_SAVE)
        } else {
            tr!(EDITOR_SAVE_CTRL)
        };

        let context = if path.parent().is_some_and(|p| p.as_os_str().is_empty()) {
            self.workspace
                .selected
                .and_then(|id| self.workspace.repo(id))
                .map_or_else(
                    || breadcrumbs.clone(),
                    |repo| format!("{} / {breadcrumbs}", repo.name),
                )
        } else {
            breadcrumbs
        };
        let page_heading = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(8.))
            .px(px(13.))
            .h(gpui::rems(2.55))
            .flex_shrink_0()
            .bg(rgb(theme().card))
            .border_b_1()
            .border_color(rgb(theme().border))
            .child(file_type_icon(&path))
            .child(
                elide(context.clone())
                    .id("editor-path")
                    .when(!ignored, |path| path.flex_1())
                    .text_ellipsis_middle()
                    .font_weight(FontWeight::MEDIUM)
                    .tooltip(tooltip(context)),
            )
            // Keep the flexible space after the path and its ignore status.
            .when(ignored, |bar| {
                let color = theme().ignored_fg;
                bar.child(
                    div()
                        .id("editor-ignored")
                        .role(Role::Label)
                        .aria_label(tr!(EDITOR_GIT_IGNORED_FILE))
                        .flex()
                        .flex_grow(1.)
                        .flex_shrink_0()
                        .items_center()
                        .gap(gpui::rems(0.25))
                        .text_color(rgb(color))
                        .text_size(gpui::rems(0.71))
                        .child(icon_sized(
                            Icon::EyeOff,
                            color,
                            13. * self.ui_scale as f32 / 100.,
                        ))
                        .child(tr!(EDITOR_GIT_IGNORED)),
                )
            })
            .when_some(git_status, |bar, status| {
                let (bg, border, fg) = match status {
                    FileGitStatus::Modified => {
                        (theme().accent_bg, theme().accent_border, theme().link)
                    }
                    FileGitStatus::Added | FileGitStatus::Untracked => {
                        (theme().success_bg, theme().success_border, theme().success)
                    }
                    FileGitStatus::Conflicted => {
                        (theme().danger_bg, theme().danger_border, theme().error)
                    }
                };
                bar.child(pill(status.badge(), bg, border, fg))
            })
            .when(workbook && scaled_width > px(460.), |bar| {
                bar.child(pill(
                    tr!(CROSS_READ_ONLY),
                    theme().card,
                    theme().border,
                    theme().subtle,
                ))
            })
            .when(open.preview, |bar| {
                let pin = path.clone();
                let label = if matches!(
                    open.content,
                    Some(ProjectFileContent::Text {
                        truncated: false,
                        ..
                    })
                ) {
                    tr!(FILES_PIN_EDIT)
                } else {
                    tr!(FILES_PIN)
                };
                bar.child(
                    text_button("pin-file-preview", label, false)
                        .h(px(23.))
                        .text_size(px(11.5))
                        .tooltip(tooltip(tr!(FILES_PIN_HINT).to_owned()))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.open_project_file_tab(pin.clone(), true, window, cx);
                        })),
                )
            })
            .when(
                is_read_only
                    && matches!(
                        open.content,
                        Some(ProjectFileContent::Text {
                            truncated: true,
                            ..
                        })
                    ),
                |bar| {
                    bar.child(pill(
                        tr!(EDITOR_READ_ONLY_LARGE),
                        theme().card,
                        theme().border,
                        theme().subtle,
                    ))
                },
            )
            .when(is_dirty, |bar| {
                bar.child(pill(
                    tr!(EDITOR_MODIFIED),
                    theme().warn_bg,
                    theme().warn_border,
                    theme().warning,
                ))
                .child(
                    command_button("save-project-file", save_label, true, true)
                        .h(px(23.))
                        .text_size(px(11.5))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.save_active_project_file(window, cx);
                        })),
                )
            });
        let (image_tools, image_body) = if matches!(open.content, Some(ProjectFileContent::Image))
            && let Some(target) = &target
        {
            let (tools, body) = self.file_image_preview(
                target,
                Side {
                    version: Version::Worktree,
                    path: path.clone(),
                },
                open.revision,
                cx,
            );
            (Some(tools), Some(body))
        } else {
            (None, None)
        };
        let (page_heading, header) = if workbook {
            (None, page_heading)
        } else {
            (
                Some(page_heading),
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_shrink_0()
                    .h(gpui::rems(2.25))
                    .px(gpui::rems(1.))
                    .border_b_1()
                    .border_color(rgb(theme().border)),
            )
        };
        let header = header
            .when(is_markdown && editor.is_some(), |bar| {
                let modes = [
                    (MarkdownViewMode::Source, tr!(EDITOR_SOURCE)),
                    (MarkdownViewMode::Split, tr!(EDITOR_SPLIT)),
                    (MarkdownViewMode::Preview, tr!(EDITOR_PREVIEW)),
                ];
                let toc_count = preview.as_ref().map_or(0, |p| p.read(cx).toc_count());
                let toc_label = if toc_count > 0 {
                    tr_format!(EditorOutline, toc_count)
                } else {
                    tr!(EDITOR_OUTLINE_EDITOR).to_owned()
                };
                bar.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(theme().border))
                        .bg(rgb(theme().chrome))
                        .p(px(1.5))
                        .children(
                            modes
                                .into_iter()
                                .filter(|(mode, _)| {
                                    *mode != MarkdownViewMode::Split || layout.split_fits
                                })
                                .enumerate()
                                .map(|(idx, (mode, label))| {
                                    let active = md_mode == mode;
                                    div()
                                        .id(("md-view-mode", idx))
                                        .role(Role::Button)
                                        .aria_selected(active)
                                        .aria_label(label)
                                        .tab_index(0)
                                        .h(px(21.))
                                        .px(px(8.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .bg(rgb(if active {
                                            theme().active
                                        } else {
                                            theme().chrome
                                        }))
                                        .text_color(rgb(if active {
                                            theme().brand_text
                                        } else {
                                            theme().subtle
                                        }))
                                        .when(active, |s| s.font_weight(FontWeight::MEDIUM))
                                        .hover(|s| {
                                            if active {
                                                s
                                            } else {
                                                s.text_color(rgb(theme().text))
                                            }
                                        })
                                        .child(label)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.set_markdown_view_mode(mode, window, cx);
                                        }))
                                }),
                        ),
                )
                .when(show_preview && layout.toc_fits, |b| {
                    let toc_on = self.markdown_show_toc;
                    b.child(
                        icon_text_button("md-toggle-toc", Icon::ListTree, toc_label, false, true)
                            .h(px(23.))
                            .text_size(px(11.5))
                            .when(toc_on, |btn| {
                                btn.bg(rgb(theme().active))
                                    .border_color(rgb(theme().active_border))
                                    .text_color(rgb(theme().brand_text))
                            })
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.toggle_markdown_toc(cx);
                            })),
                    )
                })
            })
            .when(!workbook, |bar| {
                bar.child(image_tools.unwrap_or_else(|| div().flex_1()))
            })
            .when(
                !matches!(open.content, Some(ProjectFileContent::Directory)),
                |bar| {
                    bar.when_some(abs_open.clone(), |bar, full| {
                        if html {
                            let label = if is_dirty {
                                tr!(EDITOR_BROWSER_SAVED)
                            } else {
                                tr!(EDITOR_BROWSER_OPEN)
                            };
                            let button = if scaled_width >= px(if is_dirty { 410. } else { 340. }) {
                                icon_text_button(
                                    "file-open-browser",
                                    Icon::Globe,
                                    label,
                                    false,
                                    true,
                                )
                                .h(px(23.))
                                .text_size(px(11.5))
                            } else {
                                icon_button("file-open-browser", Icon::Globe, label).size(px(24.))
                            };
                            return bar.child(button.on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.open_html_in_browser(full.clone(), cx);
                                },
                            )));
                        }
                        let label = if is_dirty {
                            tr!(EDITOR_OPEN_DISK)
                        } else {
                            tr!(EDITOR_OPEN_DEFAULT_APP)
                        };
                        let button = if scaled_width > px(if is_markdown { 460. } else { 440. })
                            && image_body.is_none()
                        {
                            text_button("file-open-default", label, false)
                                .h(px(23.))
                                .text_size(px(11.5))
                        } else {
                            icon_button("file-open-default", Icon::Eye, label).size(px(24.))
                        };
                        bar.child(button.on_click(cx.listener(move |view, _, _, cx| {
                            if let Err(err) = open_with_default_app(&full, cx) {
                                view.notice = Some(err);
                                cx.notify();
                            }
                        })))
                    })
                },
            )
            .when(editor.is_some() && show_editor, |bar| {
                bar.child(
                    icon_button(
                        "editor-toggle-find",
                        Icon::Search,
                        tr!(EDITOR_FIND_REPLACE_F),
                    )
                    .size(px(24.))
                    .when(self.file_viewer_ui.find_bar_open, |b| {
                        b.bg(rgb(theme().active))
                    })
                    .on_click(cx.listener(|view, _, window, cx| {
                        if view.file_viewer_ui.find_bar_open {
                            view.dismiss_editor_bars(window, cx);
                        } else {
                            let initial = view
                                .active_editor()
                                .and_then(|e| e.read(cx).selected_text_single_line());
                            view.open_editor_find_bar(false, initial, window, cx);
                        }
                    })),
                )
            })
            .child(
                text_button("file-viewer-history", tr!(EDITOR_HISTORY), false)
                    .h(px(23.))
                    .text_size(px(11.5))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.open_file_inspect_dialog_mode(
                            "HEAD".to_owned(),
                            p_history.clone(),
                            false,
                            window,
                            cx,
                        );
                    })),
            )
            .child(
                icon_button("editor-tools", Icon::More, tr!(COMMON_MORE_FILE_ACTIONS)).on_click(
                    cx.listener(|v, e: &gpui::ClickEvent, w, cx| {
                        v.open_menu(MenuKind::EditorTools, e.position(), w, cx)
                    }),
                ),
            );

        let (find_bar, goto_bar) =
            self.editor_search_bars(editor.clone(), show_editor, is_read_only, cx);

        let body: AnyElement = if open.loading && open.content.is_none() {
            if let Some((source, previous)) = &self.file_viewer_ui.previous_preview {
                previous_file_preview(source, previous)
            } else {
                empty(tr!(EDITOR_LOADING_FILE_CONTENTS_ACTION)).into_any_element()
            }
        } else if let Some(err) = &open.error
            && !is_dirty
        {
            empty(err.clone()).into_any_element()
        } else if matches!(open.content, Some(ProjectFileContent::Spreadsheet))
            && let Some(target) = &target
        {
            let scale = self.ui_scale as f32 / 100.;
            let mut current = self.file_viewer_ui.workbook.borrow_mut();
            if let Some(entity) = current.as_ref().filter(|e| e.read(cx).path == path) {
                if entity.read(cx).revision != open.revision || entity.read(cx).scale != scale {
                    entity.update(cx, |v, cx| {
                        v.scale = scale;
                        if v.revision != open.revision {
                            v.refresh(open.revision, cx);
                        }
                    });
                }
                entity.clone().into_any_element()
            } else {
                let location = self
                    .file_viewer_ui
                    .workbook_locations
                    .borrow_mut()
                    .take(&path, open.revision);
                let entity = cx.new(|cx| {
                    super::spreadsheet::Workbook::new(
                        target.root.clone(),
                        path.clone(),
                        open.revision,
                        scale,
                        location,
                        cx,
                    )
                });
                *current = Some(entity.clone());
                entity.into_any_element()
            }
        } else if let Some(image) = image_body {
            image
        } else if let Some(editor) = editor.clone() {
            if is_markdown && md_mode == MarkdownViewMode::Preview {
                if let Some(preview_entity) = preview {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(preview_entity)
                        .into_any_element()
                } else {
                    empty(tr!(COMMON_LOADING_ACTION)).into_any_element()
                }
            } else if is_markdown && md_mode == MarkdownViewMode::Split {
                let left_pane = div()
                    .min_h_0()
                    .w(layout.editor_width)
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(editor);

                let splitter = div()
                    .id("markdown-split-divider")
                    .w(px(5.))
                    .flex_shrink_0()
                    .h_full()
                    .border_l_1()
                    .border_r_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(|s| s.bg(rgb(theme().brand)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &gpui::MouseDownEvent, _, cx| {
                            if event.click_count >= 2 {
                                view.file_viewer_ui.markdown_editor_width = None;
                                view.file_viewer_ui.markdown_split_drag = None;
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                            view.file_viewer_ui.markdown_split_drag =
                                Some((event.position.x, layout.editor_width));
                            cx.stop_propagation();
                        }),
                    );

                let right_pane: AnyElement = if let Some(preview_entity) = preview {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .child(preview_entity)
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .child(empty(tr!(COMMON_LOADING_ACTION)))
                        .into_any_element()
                };

                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .child(left_pane)
                    .child(splitter)
                    .child(right_pane)
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(editor)
                    .into_any_element()
            }
        } else {
            match &open.content {
                Some(ProjectFileContent::Directory) => workspace_empty(
                    Icon::Folder,
                    tr!(EDITOR_DIRECTORY_SELECTED),
                    path.display().to_string(),
                )
                .when_some(abs_path.clone(), |d, full| {
                    d.child(
                        text_button(
                            "reveal-project-directory",
                            if cfg!(target_os = "macos") {
                                tr!(COMMON_REVEAL_FINDER)
                            } else {
                                tr!(EDITOR_REVEAL_FILE_MANAGER)
                            },
                            false,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if let Err(e) = reveal_in_file_manager(&full, cx) {
                                v.notice = Some(e);
                                cx.notify();
                            }
                        })),
                    )
                })
                .into_any_element(),
                Some(ProjectFileContent::Binary { total_bytes }) => {
                    let abs_open_btn = abs_open.clone();
                    let abs_reveal_btn = abs_path.clone();
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .p(px(24.))
                        .child(file_type_icon(&path))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme().text))
                                .child(
                                    path.file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(tr!(EDITOR_BINARY_FILE))
                                        .to_owned(),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme().subtle))
                                .child(tr_format!(
                                    EditorBinaryFileTextEditingUnavailable,
                                    value = format_bytes(*total_bytes)
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .when_some(abs_open_btn, |row, full| {
                                    row.child(
                                        text_button(
                                            "open-binary-default",
                                            tr!(EDITOR_OPEN_DEFAULT_APP),
                                            true,
                                        )
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Err(err) = open_with_default_app(&full, cx) {
                                                    view.notice = Some(err);
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                })
                                .when_some(abs_reveal_btn, |row, full| {
                                    row.child(
                                        text_button(
                                            "reveal-binary-finder",
                                            tr!(COMMON_REVEAL_FILE_MANAGER),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                if let Err(err) = reveal_in_file_manager(&full, cx)
                                                {
                                                    view.notice = Some(err);
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .into_any_element()
                }
                _ => empty(tr!(EDITOR_INITIALIZING_EDITOR_ACTION)).into_any_element(),
            }
        };

        // Bottom editor status bar
        let status_bar: Option<Div> = show_editor.then_some(editor).flatten().map(|ed_entity| {
            let ed = ed_entity.read(cx);
            let (ln, col) = ed.cursor_line_col();
            let sel_len = ed.selection_char_len();
            let eol_label = if ed.uses_crlf() { "CRLF" } else { "LF" };
            let indent_label = format!("{} spaces", ed.indent_spaces());
            let wrap_on = ed.soft_wrap();
            let bm_count = ed.bookmark_count();
            let total_bytes = match &open.content {
                Some(ProjectFileContent::Text { total_bytes, .. }) => Some(*total_bytes),
                _ => None,
            };
            let rel_display = path.display().to_string();

            div()
                .h(px(24.))
                .px(px(10.))
                .gap(px(10.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .bg(rgb(theme().editor_chrome_bg))
                .border_t_1()
                .border_color(rgb(theme().border))
                .text_size(px(11.))
                .text_color(rgb(theme().subtle))
                .child(elide(rel_display).flex_1().min_w_0())
                .when(bm_count > 0, |bar| {
                    bar.child(
                        div()
                            .id("editor-status-bookmarks")
                            .px(px(5.))
                            .rounded(px(3.))
                            .text_color(rgb(theme().editor_bookmark_color))
                            .hover(|s| s.bg(rgb(theme().hover)))
                            .child(format!("★ {bm_count}"))
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(ed) = view.active_editor() {
                                    ed.update(cx, |e, cx| e.jump_next_bookmark(window, cx));
                                }
                            })),
                    )
                })
                .when(sel_len > 0, |bar| {
                    bar.child(
                        div()
                            .flex_shrink_0()
                            .text_color(rgb(theme().muted))
                            .child(tr_format!(EditorSelected, sel_len)),
                    )
                })
                .child(
                    div()
                        .id("editor-status-ln-col")
                        .flex_shrink_0()
                        .px(px(5.))
                        .rounded(px(3.))
                        .text_color(rgb(theme().muted))
                        .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                        .child(format!("Ln {ln}, Col {col}"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_editor_goto_bar(window, cx);
                        })),
                )
                .child(div().flex_shrink_0().child(eol_label))
                .child(
                    div()
                        .id("editor-status-encoding")
                        .flex_shrink_0()
                        .px(px(5.))
                        .rounded(px(3.))
                        .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                        .child(match &open.content {
                            Some(ProjectFileContent::Text { encoding, .. }) => encoding.label(),
                            _ => "",
                        })
                        .on_click(cx.listener(|view, e: &gpui::ClickEvent, w, cx| {
                            view.open_menu(MenuKind::EditorTools, e.position(), w, cx)
                        })),
                )
                .child(div().flex_shrink_0().child(indent_label))
                .child(
                    div()
                        .id("editor-status-wrap")
                        .flex_shrink_0()
                        .px(px(5.))
                        .rounded(px(3.))
                        .text_color(rgb(if wrap_on {
                            theme().link
                        } else {
                            theme().subtle
                        }))
                        .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
                        .child(if wrap_on {
                            tr!(EDITOR_WRAP)
                        } else {
                            tr!(EDITOR_WRAP_OFF)
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(ed) = view.active_editor() {
                                let next = !ed.read(cx).soft_wrap();
                                ed.update(cx, |e, cx| {
                                    e.set_soft_wrap(next, cx);
                                });
                                view.record_editor_default_soft_wrap(next);
                                cx.notify();
                            }
                        })),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(rgb(theme().muted))
                        .child(lang_label),
                )
                .when_some(total_bytes, |bar, bytes| {
                    bar.child(div().flex_shrink_0().child(format_bytes(bytes)))
                })
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .children(page_heading)
            .child(header)
            .children(find_bar)
            .children(goto_bar)
            .child(body)
            .children(status_bar)
    }

    pub(super) fn editor_search_bars(
        &self,
        editor: Option<Entity<CodeEditor>>,
        show_editor: bool,
        is_read_only: bool,
        cx: &mut Context<Self>,
    ) -> (Option<Div>, Option<Div>) {
        // Collapsible Find / Replace bar
        let find_bar: Option<Div> =
            (self.file_viewer_ui.find_bar_open && editor.is_some() && show_editor).then(|| {
                let (cur, total) = editor
                    .as_ref()
                    .map_or((0, 0), |e| e.read(cx).find_match_status());
                let query_empty = self.file_viewer_ui.find_input.read(cx).text().is_empty();
                let count_label = if query_empty {
                    String::new()
                } else if editor.as_ref().is_some_and(|e| e.read(cx).find_pending()) {
                    tr!(COMMON_LOADING_ACTION).to_owned()
                } else if editor.as_ref().is_some_and(|e| e.read(cx).find_overflow()) {
                    tr!(FIND_TOO_MANY_MATCHES).to_owned()
                } else if total == 0 {
                    tr!(FIND_ZERO_MATCHES).to_owned()
                } else {
                    format!("{cur}/{total}")
                };
                let case_on = self.file_viewer_ui.find_case_sensitive;
                let replace_open = self.file_viewer_ui.replace_bar_open;
                let can_replace = !is_read_only && total > 0;

                div()
                    .key_context("GroupNameDialog")
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        if view.file_viewer_ui.find_input.read(cx).is_composing()
                            || view.file_viewer_ui.replace_input.read(cx).is_composing()
                        {
                            return;
                        }
                        if view.file_viewer_ui.replace_bar_open
                            && view
                                .file_viewer_ui
                                .replace_input
                                .focus_handle(cx)
                                .is_focused(window)
                        {
                            let rep = view.file_viewer_ui.replace_input.read(cx).text().to_owned();
                            if let Some(ed) = view.active_editor() {
                                ed.update(cx, |e, cx| {
                                    e.replace_current_match(&rep, window, cx);
                                });
                            }
                        } else if let Some(ed) = view.active_editor() {
                            ed.update(cx, |e, cx| e.step_find_match(1, window, cx));
                        }
                    }))
                    .px(px(10.))
                    .py(px(6.))
                    .gap(px(6.))
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .bg(rgb(theme().editor_chrome_bg))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                text_button(
                                    "toggle-replace-row",
                                    if replace_open { "▾" } else { "▸" },
                                    false,
                                )
                                .h(px(23.))
                                .px(px(5.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.file_viewer_ui.replace_bar_open =
                                            !view.file_viewer_ui.replace_bar_open;
                                        if view.file_viewer_ui.replace_bar_open {
                                            view.file_viewer_ui
                                                .replace_input
                                                .focus_handle(cx)
                                                .focus(window, cx);
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                div()
                                    .w(px(230.))
                                    .h(px(24.))
                                    .px(px(6.))
                                    .gap(px(4.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(4.))
                                    .bg(rgb(theme().panel))
                                    .border_1()
                                    .border_color(rgb(theme().border))
                                    .child(icon(Icon::Search, theme().subtle))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(self.file_viewer_ui.find_input.clone()),
                                    ),
                            )
                            .child(
                                text_button("find-case-toggle", "Cc", case_on)
                                    .h(px(23.))
                                    .px(px(6.))
                                    .text_size(px(11.))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.file_viewer_ui.find_case_sensitive =
                                            !view.file_viewer_ui.find_case_sensitive;
                                        view.sync_active_editor_find(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .when(!count_label.is_empty(), |row| {
                                row.child(
                                    div()
                                        .min_w(px(42.))
                                        .text_size(px(11.))
                                        .text_color(rgb(if total == 0 {
                                            theme().warning
                                        } else {
                                            theme().muted
                                        }))
                                        .child(count_label),
                                )
                            })
                            .child(
                                command_button("find-prev", "↑", false, total > 0)
                                    .h(px(23.))
                                    .px(px(7.))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        if let Some(ed) = view.active_editor() {
                                            ed.update(cx, |e, cx| {
                                                e.step_find_match(-1, window, cx)
                                            });
                                        }
                                    })),
                            )
                            .child(
                                command_button("find-next", "↓", false, total > 0)
                                    .h(px(23.))
                                    .px(px(7.))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        if let Some(ed) = view.active_editor() {
                                            ed.update(cx, |e, cx| e.step_find_match(1, window, cx));
                                        }
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                icon_button(
                                    "close-editor-find",
                                    Icon::Close,
                                    tr!(EDITOR_CLOSE_FIND_BAR_ESC),
                                )
                                .size(px(22.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.dismiss_editor_bars(window, cx);
                                    },
                                )),
                            ),
                    )
                    .when(replace_open, |col| {
                        col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .pl(px(28.))
                                .child(
                                    div()
                                        .w(px(230.))
                                        .h(px(24.))
                                        .px(px(6.))
                                        .flex()
                                        .items_center()
                                        .rounded(px(4.))
                                        .bg(rgb(theme().panel))
                                        .border_1()
                                        .border_color(rgb(theme().border))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(self.file_viewer_ui.replace_input.clone()),
                                        ),
                                )
                                .child(
                                    command_button(
                                        "editor-replace-one",
                                        tr!(EDITOR_REPLACE),
                                        false,
                                        can_replace,
                                    )
                                    .h(px(23.))
                                    .text_size(px(11.5))
                                    .when(can_replace, |b| {
                                        b.on_click(cx.listener(|view, _, window, cx| {
                                            let rep = view
                                                .file_viewer_ui
                                                .replace_input
                                                .read(cx)
                                                .text()
                                                .to_owned();
                                            if let Some(ed) = view.active_editor() {
                                                ed.update(cx, |e, cx| {
                                                    e.replace_current_match(&rep, window, cx);
                                                });
                                            }
                                        }))
                                    }),
                                )
                                .child(
                                    command_button(
                                        "editor-replace-all",
                                        tr!(EDITOR_REPLACE_ALL),
                                        false,
                                        can_replace,
                                    )
                                    .h(px(23.))
                                    .text_size(px(11.5))
                                    .when(can_replace, |b| {
                                        b.on_click(cx.listener(|view, _, window, cx| {
                                            let rep = view
                                                .file_viewer_ui
                                                .replace_input
                                                .read(cx)
                                                .text()
                                                .to_owned();
                                            if let Some(ed) = view.active_editor() {
                                                let count = ed.update(cx, |e, cx| {
                                                    e.replace_all_matches(&rep, window, cx)
                                                });
                                                if count > 0 {
                                                    view.notice = Some(tr_format!(
                                                        EditorReplacedOccurrencesZUndo,
                                                        count,
                                                        shortcut = primary_key!()
                                                    ));
                                                    cx.notify();
                                                }
                                            }
                                        }))
                                    }),
                                ),
                        )
                    })
            });

        // Collapsible Go to Line bar
        let goto_bar: Option<Div> =
            (self.file_viewer_ui.goto_bar_open && editor.is_some() && show_editor).then(|| {
                let max_lines = editor.as_ref().map_or(1, |e| e.read(cx).line_count());
                div()
                    .key_context("GroupNameDialog")
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(8.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .bg(rgb(theme().editor_chrome_bg))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                        view.submit_editor_goto_line(window, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme().muted))
                            .child(tr_format!(EditorGoLine1, max_lines)),
                    )
                    .child(
                        div()
                            .w(px(140.))
                            .h(px(24.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .bg(rgb(theme().panel))
                            .border_1()
                            .border_color(rgb(theme().link))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.file_viewer_ui.goto_input.clone()),
                            ),
                    )
                    .child(
                        text_button("editor-goto-go", tr!(EDITOR_GO), true)
                            .h(px(23.))
                            .text_size(px(11.5))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.submit_editor_goto_line(window, cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        icon_button(
                            "close-editor-goto",
                            Icon::Close,
                            tr!(EDITOR_CLOSE_GO_LINE_ESC),
                        )
                        .size(px(22.))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.dismiss_editor_bars(window, cx);
                        })),
                    )
            });

        (find_bar, goto_bar)
    }

    pub(super) fn editor_tools(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        use super::overlay::menu_item;
        let (Some(path), Some(repo)) = (
            self.workspace.active_project_file.clone(),
            self.active_worktree(),
        ) else {
            return vec![];
        };
        let mut items = Vec::new();
        if let Some(ed) = self.active_editor() {
            let p = path.clone();
            let label = if ed.read(cx).show_inline_blame() {
                tr!(EDITOR_HIDE_INLINE_BLAME)
            } else {
                tr!(EDITOR_SHOW_INLINE_BLAME)
            };
            items.push(menu_item(
                "editor-blame",
                label,
                None,
                cx,
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    v.toggle_inline_blame_for_path(&p, cx);
                },
            ));
        }
        let abs = repo.root.join(&path);
        items.push(menu_item(
            "editor-reveal",
            if cfg!(target_os = "macos") {
                tr!(COMMON_REVEAL_FINDER)
            } else {
                tr!(EDITOR_REVEAL_FILE_MANAGER)
            },
            None,
            cx,
            move |v, _, w, cx| {
                v.close_overlay(w, cx);
                if let Err(e) = reveal_in_file_manager(&abs, cx) {
                    v.notice = Some(e);
                    cx.notify();
                }
            },
        ));
        items.push(menu_item(
            "editor-reload",
            tr!(EDITOR_RELOAD_DISK_ACTION),
            None,
            cx,
            {
                let reload_path = path.clone();
                move |v, _, w, cx| {
                    v.close_overlay(w, cx);
                    v.request_reload_project_file(reload_path.clone(), w, cx);
                }
            },
        ));
        if let Some(ProjectFileContent::Text {
            encoding: current, ..
        }) = self
            .workspace
            .open_project_files
            .iter()
            .find(|open| open.path == path)
            .and_then(|open| open.content.as_ref())
        {
            items.push(menu_rule());
            for (id, encoding, label) in [
                (
                    "editor-encoding-utf8",
                    TextEncoding::Utf8,
                    tr!(EDITOR_ENCODING_UTF8),
                ),
                (
                    "editor-encoding-utf8-bom",
                    TextEncoding::Utf8Bom,
                    tr!(EDITOR_ENCODING_UTF8_BOM),
                ),
                (
                    "editor-encoding-gbk",
                    TextEncoding::Gbk,
                    tr!(EDITOR_ENCODING_GBK),
                ),
                (
                    "editor-encoding-gb18030",
                    TextEncoding::Gb18030,
                    tr!(EDITOR_ENCODING_GB18030),
                ),
                (
                    "editor-encoding-utf16-le",
                    TextEncoding::Utf16Le,
                    tr!(EDITOR_ENCODING_UTF16_LE),
                ),
                (
                    "editor-encoding-utf16-be",
                    TextEncoding::Utf16Be,
                    tr!(EDITOR_ENCODING_UTF16_BE),
                ),
            ] {
                let p = path.clone();
                let marker = if *current == encoding { " ✓" } else { "" };
                items.push(menu_item(
                    id,
                    format!("{}{}", label, marker),
                    None,
                    cx,
                    move |v, _, w, cx| {
                        v.close_overlay(w, cx);
                        v.request_project_file_encoding(p.clone(), encoding, cx);
                    },
                ));
            }
        }
        items
    }
    /// Context menu when right-clicking the line-number / git-marker gutter in the code editor.
    pub(super) fn editor_gutter_menu_items(
        &self,
        path: &Path,
        line_idx: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(editor) = self.file_viewer_ui.editors.get(path).cloned() else {
            return Vec::new();
        };
        let ed = editor.read(cx);
        let blame_on = ed.show_inline_blame();
        let has_bookmark = ed.has_bookmark(line_idx);
        let bookmark_count = ed.bookmark_count();
        let soft_wrap = ed.soft_wrap();
        let show_lines = ed.show_line_numbers();
        let show_markers = ed.show_git_markers();
        let hunk = ed.gutter_diff().hunk_for_line(line_idx).cloned();
        let is_read_only = ed.is_read_only();

        let line_1based = line_idx + 1;
        let line_ref = format!("{}:{line_1based}", path.display());
        let p_blame = path.to_path_buf();
        let p_bm = path.to_path_buf();
        let p_bm_next = path.to_path_buf();
        let p_wrap = path.to_path_buf();
        let p_lines = path.to_path_buf();
        let p_markers = path.to_path_buf();

        let mut items = vec![
            menu_item(
                "gutter-blame",
                if blame_on {
                    tr!(EDITOR_ANNOTATE_GIT_BLAME)
                } else {
                    tr!(EDITOR_ANNOTATE_GIT_BLAME_EDITOR)
                },
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.toggle_inline_blame_for_path(&p_blame, cx);
                },
            ),
            menu_item(
                "gutter-bookmark",
                if has_bookmark {
                    tr!(EDITOR_REMOVE_BOOKMARK_F3)
                } else {
                    tr!(EDITOR_ADD_BOOKMARK_F3)
                },
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Some(ed) = view.file_viewer_ui.editors.get(&p_bm).cloned() {
                        ed.update(cx, |e, cx| {
                            e.toggle_bookmark(line_idx, cx);
                        });
                        cx.notify();
                    }
                },
            ),
        ];

        if bookmark_count > 0 {
            items.push(menu_item(
                "gutter-next-bookmark",
                tr!(EDITOR_NEXT_BOOKMARK),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Some(ed) = view.file_viewer_ui.editors.get(&p_bm_next).cloned() {
                        ed.update(cx, |e, cx| e.jump_next_bookmark(window, cx));
                    }
                },
            ));
        }

        items.push(menu_item(
            "gutter-copy-ref",
            tr!(EDITOR_COPY_LINE_REFERENCE),
            Some(line_ref.clone()),
            cx,
            move |view, _, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(line_ref.clone()));
                view.notice = Some(tr_format!(EditorCopied, line_ref));
                view.close_overlay(window, cx);
            },
        ));

        items.push(menu_rule());
        items.push(menu_item(
            "gutter-soft-wrap",
            if soft_wrap {
                tr!(EDITOR_SOFT_WRAP)
            } else {
                tr!(EDITOR_SOFT_WRAP_EDITOR)
            },
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !soft_wrap;
                if let Some(ed) = view.file_viewer_ui.editors.get(&p_wrap).cloned() {
                    ed.update(cx, |e, cx| e.set_soft_wrap(next, cx));
                    view.record_editor_default_soft_wrap(next);
                    cx.notify();
                }
            },
        ));
        items.push(menu_item(
            "gutter-show-lines",
            if show_lines {
                tr!(EDITOR_SHOW_LINE_NUMBERS)
            } else {
                tr!(EDITOR_SHOW_LINE_NUMBERS_EDITOR)
            },
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !show_lines;
                if let Some(ed) = view.file_viewer_ui.editors.get(&p_lines).cloned() {
                    ed.update(cx, |e, cx| e.set_show_line_numbers(next, cx));
                    view.record_editor_default_line_numbers(next);
                    cx.notify();
                }
            },
        ));
        items.push(menu_item(
            "gutter-show-markers",
            if show_markers {
                tr!(EDITOR_SHOW_GIT_GUTTER_MARKERS)
            } else {
                tr!(EDITOR_SHOW_GIT_GUTTER_MARKERS_EDITOR)
            },
            None,
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !show_markers;
                if let Some(ed) = view.file_viewer_ui.editors.get(&p_markers).cloned() {
                    ed.update(cx, |e, cx| e.set_show_git_markers(next, cx));
                    view.record_editor_default_git_markers(next);
                    cx.notify();
                }
            },
        ));

        if let Some(hunk) = hunk {
            let p_diff = path.to_path_buf();
            let p_rb = path.to_path_buf();
            let hunk_rb = hunk.clone();
            items.push(menu_rule());
            items.push(menu_item(
                "gutter-show-diff",
                tr!(EDITOR_SHOW_LINE_DIFF),
                None,
                cx,
                move |view, _, window, cx| {
                    view.preview_hunk(p_diff.clone(), hunk.clone(), window, cx);
                },
            ));
            if !is_read_only {
                items.push(menu_item(
                    "gutter-rollback-hunk",
                    tr!(EDITOR_ROLLBACK_CHANGE),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        view.rollback_gutter_hunk(&p_rb, &hunk_rb, window, cx);
                    },
                ));
            }
        }

        items
    }

    /// Context menu when clicking a commit row in the inline Git Blame gutter.
    pub(super) fn editor_blame_commit_menu_items(
        &self,
        target: &WorktreeTarget,
        oid: &str,
        path: &Path,
        line_idx: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let short_hash: String = oid.chars().take(8).collect();
        let oid_locate = oid.to_owned();
        let target = target.clone();
        let oid_copy = oid.to_owned();
        let p_hist = path.to_path_buf();
        let line_ref = format!("{}:{}", path.display(), line_idx + 1);
        vec![
            menu_item(
                "blame-locate-log",
                tr!(SETTINGS_LOCATE),
                Some(short_hash),
                cx,
                move |view, _, window, cx| {
                    view.locate_file_commit(&target, &oid_locate, None, window, cx);
                },
            ),
            menu_item(
                "blame-copy-oid",
                tr!(EDITOR_COPY_COMMIT_HASH),
                None,
                cx,
                move |view, _, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(oid_copy.clone()));
                    view.notice = Some(format!(
                        "{} {}",
                        tr!(EDITOR_COPIED_COMMIT_HASH),
                        &oid_copy[..oid_copy.len().min(8)]
                    ));
                    view.close_overlay(window, cx);
                },
            ),
            menu_item(
                "blame-file-history",
                tr!(EDITOR_SHOW_FILE_HISTORY),
                Some(line_ref),
                cx,
                move |view, _, window, cx| {
                    view.open_file_inspect_dialog_mode(
                        "HEAD".to_owned(),
                        p_hist.clone(),
                        false,
                        window,
                        cx,
                    );
                },
            ),
        ]
    }

    pub(super) fn gutter_hunk_preview_dialog(
        &self,
        dialog: &GutterHunkPreviewDialog,
        area: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Div {
        let kind_label = match dialog.hunk.kind {
            GutterDiffKind::Added => tr!(EDITOR_ADDED_LINES),
            GutterDiffKind::Modified => tr!(EDITOR_MODIFIED_LINES),
            GutterDiffKind::DeletedAbove => tr!(EDITOR_DELETED_LINES_ABOVE),
        };
        let start = dialog.hunk.new_start + 1;
        let range_label = if dialog.hunk.new_count <= 1 {
            tr_format!(EditorDiffLine, start)
        } else {
            tr_format!(
                EditorDiffRange,
                start,
                end = dialog.hunk.new_start + dialog.hunk.new_count
            )
        };
        let old_source = dialog.hunk.clone();
        let has_old = !dialog.hunk.old_lines.is_empty();
        let is_read_only = self
            .file_viewer_ui
            .editors
            .get(&dialog.path)
            .is_some_and(|e| e.read(cx).is_read_only());
        let path_rb = dialog.path.clone();
        let hunk_rb = dialog.hunk.clone();
        let old_omitted = dialog
            .hunk
            .old_lines
            .len()
            .saturating_sub(MAX_PREVIEW_LINES);
        let new_omitted = dialog
            .hunk
            .new_lines
            .len()
            .saturating_sub(MAX_PREVIEW_LINES);

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(COMMON_LINE_CHANGE_DIFF)))
            .child(review_detail(
                tr!(EDITOR_LOCATION),
                format!("{} · {range_label} · {kind_label}", dialog.path.display()),
            ))
            .child(
                div()
                    .id("gutter-hunk-diff-body")
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .h((area.height - px(256.)).clamp(px(118.), px(340.)))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .bg(rgb(theme().panel))
                    .child(match &dialog.preview {
                        Some(diff) => diff.render(
                            self,
                            "gutter-preview-lines",
                            area.width,
                            (tr!(IMAGE_DIFF_BEFORE), tr!(IMAGE_DIFF_AFTER)),
                            cx,
                        ),
                        None => empty(tr!(LOG_LOADING_DIFF_ACTION)).into_any_element(),
                    })
                    .when(old_omitted > 0, |body| {
                        body.child(
                            div()
                                .px(px(8.))
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr_format!(EditorMoreRemovedLinesOmitted, old_omitted)),
                        )
                    })
                    .when(new_omitted > 0, |body| {
                        body.child(
                            div()
                                .px(px(8.))
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr_format!(EditorMoreAddedLinesOmitted, new_omitted)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .when(has_old, |row| {
                        row.child(
                            text_button("copy-hunk-old", tr!(EDITOR_COPY_OLD_CODE), false)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        old_source.old_lines.join("\n"),
                                    ));
                                    view.notice = Some(tr!(EDITOR_COPIED_OLD_LINES).to_owned());
                                    view.close_overlay(window, cx);
                                })),
                        )
                    })
                    .child(
                        text_button("close-hunk-preview", tr!(COMMON_CLOSE), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .when(!is_read_only, |row| {
                        row.child(
                            danger_button("confirm-hunk-rollback", tr!(EDITOR_ROLLBACK_HUNK), true)
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    view.close_overlay(window, cx);
                                    view.rollback_gutter_hunk(&path_rb, &hunk_rb, window, cx);
                                })),
                        )
                    }),
            )
    }

    fn open_project_entry(
        &mut self,
        target: &ProjectEntryMenuTarget,
        blame: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        let open =
            move |view: &mut Self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>| {
                view.open_project_file_tab(path.clone(), true, window, cx);
                if blame {
                    view.enable_inline_blame_for_path(&path, cx);
                }
            };
        match target {
            ProjectEntryMenuTarget::File(path) => open(self, path.clone(), window, cx),
            ProjectEntryMenuTarget::SearchFile { path, results } => {
                if let Some(rows) = results.upgrade() {
                    self.with_search_path(&rows, path, window, cx, open);
                }
            }
            _ => {}
        }
    }

    /// Context menu for files and folders in the Project Files sidebar.
    pub(super) fn project_entry_menu_items(
        &self,
        target: &ProjectEntryMenuTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(repo) = self.active_worktree().cloned() else {
            return Vec::new();
        };
        let mut items = Vec::new();
        match target {
            ProjectEntryMenuTarget::File(path)
            | ProjectEntryMenuTarget::SearchFile { path, .. } => {
                let open = target.clone();
                let p_hist = path.clone();
                let blame = target.clone();
                let p_new_file = path.parent().map(Path::to_path_buf).unwrap_or_default();
                let p_new_dir = p_new_file.clone();
                let p_rename = path.clone();
                let p_delete = path.clone();
                let rel_str = path.to_string_lossy().into_owned();
                let abs_path = repo.root.join(path);
                let abs_str = abs_path.to_string_lossy().into_owned();
                let abs_reveal = abs_path.clone();
                let abs_default = abs_path;

                items.push(menu_item(
                    "pf-open",
                    tr!(EDITOR_OPEN_EDITOR),
                    None,
                    cx,
                    move |view, _, window, cx| view.open_project_entry(&open, false, window, cx),
                ));
                if let ProjectEntryMenuTarget::SearchFile { results, .. } = target {
                    let results = results.clone();
                    let path = path.clone();
                    items.push(menu_item(
                        "pf-reveal-in-tree",
                        tr!(FILE_SEARCH_REVEAL),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            if let Some(rows) = results.upgrade() {
                                view.reveal_search_hit(&rows, &path, window, cx);
                            }
                        },
                    ));
                }
                items.push(menu_rule());
                items.push(menu_item(
                    "pf-history",
                    tr!(EDITOR_SHOW_FILE_HISTORY_EDITOR),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_file_inspect_dialog_mode(
                            "HEAD".to_owned(),
                            p_hist.clone(),
                            false,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-blame",
                    tr!(EDITOR_ANNOTATE_GIT_BLAME_DETAIL),
                    None,
                    cx,
                    move |view, _, window, cx| view.open_project_entry(&blame, true, window, cx),
                ));
                if let Some(head_oid) = self
                    .active_branch_snapshot()
                    .and_then(|s| s.head_oid().map(ToOwned::to_owned))
                {
                    let diff_repo = repo.clone();
                    let diff_path = path.clone();
                    items.push(menu_item(
                        "pf-diff-head",
                        tr!(EDITOR_SHOW_DIFF_HEAD),
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_local_compare_tab(
                                diff_repo.clone(),
                                vec![head_oid.clone()],
                                ChangedFile {
                                    path: diff_path.clone(),
                                    status: "M".to_owned(),
                                    previous_path: None,
                                },
                                false,
                                None,
                                cx,
                            );
                        },
                    ));
                }
                items.push(menu_rule());
                items.push(menu_item(
                    "pf-new-file-sibling",
                    tr!(COMMON_NEW_FILE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewFile,
                            p_new_file.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-new-dir-sibling",
                    tr!(COMMON_NEW_FOLDER_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewDir,
                            p_new_dir.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-rename",
                    tr!(COMMON_RENAME_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::Rename,
                            p_rename.parent().map(Path::to_path_buf).unwrap_or_default(),
                            Some(p_rename.clone()),
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pf-delete",
                    tr!(EDITOR_DELETE_FILE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_delete_project_entry_dialog(p_delete.clone(), false, window, cx);
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pf-copy-rel",
                    tr!(COMMON_COPY_RELATIVE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(rel_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pf-copy-abs",
                    tr!(COMMON_COPY_ABSOLUTE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(super::terminal::menu_item(
                    super::terminal::Target::Active(
                        repo.clone(),
                        path.parent().unwrap_or(Path::new("")).to_path_buf(),
                    ),
                    cx,
                ));
                items.push(menu_item(
                    "pf-reveal",
                    if cfg!(target_os = "macos") {
                        tr!(COMMON_REVEAL_FINDER)
                    } else {
                        tr!(COMMON_REVEAL_FILE_MANAGER)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_reveal, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
                if is_html(path) {
                    let browser_path = abs_default.clone();
                    let label = if self.file_viewer_ui.is_dirty(path, cx) {
                        tr!(EDITOR_BROWSER_SAVED)
                    } else {
                        tr!(EDITOR_BROWSER_OPEN)
                    };
                    items.push(menu_item(
                        "pf-open-browser",
                        label,
                        None,
                        cx,
                        move |view, _, window, cx| {
                            view.close_overlay(window, cx);
                            view.open_html_in_browser(browser_path.clone(), cx);
                        },
                    ));
                }
                items.push(menu_item(
                    "pf-open-default",
                    tr!(EDITOR_OPEN_DEFAULT_APP_EDITOR),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = open_with_default_app(&abs_default, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
            ProjectEntryMenuTarget::Dir(dir_path) => {
                let p_new_file = dir_path.clone();
                let p_new_dir = dir_path.clone();
                let p_rename = dir_path.clone();
                let p_delete = dir_path.clone();
                let rel_str = dir_path.to_string_lossy().into_owned();
                let abs_path = repo.root.join(dir_path);
                let abs_str = abs_path.to_string_lossy().into_owned();
                let abs_reveal = abs_path;

                items.push(menu_item(
                    "pd-new-file",
                    tr!(EDITOR_NEW_FILE_HERE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewFile,
                            p_new_file.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pd-new-dir",
                    tr!(EDITOR_NEW_FOLDER_HERE_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewDir,
                            p_new_dir.clone(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pd-rename",
                    tr!(EDITOR_RENAME_FOLDER_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::Rename,
                            p_rename.parent().map(Path::to_path_buf).unwrap_or_default(),
                            Some(p_rename.clone()),
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pd-delete",
                    tr!(EDITOR_DELETE_FOLDER_ACTION),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.open_delete_project_entry_dialog(p_delete.clone(), true, window, cx);
                    },
                ));
                items.push(menu_rule());
                items.push(menu_item(
                    "pd-copy-rel",
                    tr!(COMMON_COPY_RELATIVE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(rel_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pd-copy-abs",
                    tr!(COMMON_COPY_ABSOLUTE_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(super::terminal::menu_item(
                    super::terminal::Target::Active(repo.clone(), dir_path.clone()),
                    cx,
                ));
                items.push(menu_item(
                    "pd-reveal",
                    if cfg!(target_os = "macos") {
                        tr!(COMMON_REVEAL_FINDER)
                    } else {
                        tr!(COMMON_REVEAL_FILE_MANAGER)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_reveal, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
            ProjectEntryMenuTarget::Root => {
                let abs_root = repo.root.clone();
                let abs_str = abs_root.to_string_lossy().into_owned();
                items.push(menu_item(
                    "pr-new-file",
                    tr!(COMMON_NEW_FILE_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewFile,
                            PathBuf::new(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_item(
                    "pr-new-dir",
                    tr!(COMMON_NEW_FOLDER_ACTION),
                    None,
                    cx,
                    |view, _, window, cx| {
                        view.open_project_entry_form(
                            ProjectEntryFormKind::NewDir,
                            PathBuf::new(),
                            None,
                            window,
                            cx,
                        );
                    },
                ));
                items.push(menu_rule());
                items.push(super::terminal::menu_item(
                    super::terminal::Target::Active(repo.clone(), PathBuf::new()),
                    cx,
                ));
                items.push(menu_item(
                    "pr-copy-root",
                    tr!(COMMON_COPY_REPOSITORY_PATH),
                    None,
                    cx,
                    move |view, _, window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_str.clone()));
                        view.close_overlay(window, cx);
                    },
                ));
                items.push(menu_item(
                    "pr-reveal-root",
                    if cfg!(target_os = "macos") {
                        tr!(EDITOR_REVEAL_REPOSITORY_FINDER)
                    } else {
                        tr!(EDITOR_REVEAL_FILE_MANAGER_EDITOR)
                    },
                    None,
                    cx,
                    move |view, _, window, cx| {
                        view.close_overlay(window, cx);
                        if let Err(err) = reveal_in_file_manager(&abs_root, cx) {
                            view.notice = Some(err);
                            cx.notify();
                        }
                    },
                ));
            }
        }
        items
    }

    pub(super) fn open_project_entry_form(
        &mut self,
        kind: ProjectEntryFormKind,
        base_dir: PathBuf,
        original_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = original_path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let placeholder = match kind {
            ProjectEntryFormKind::NewFile => msg::EDITOR_NEW_FILE_NAME_E_G_SRC_FOO_RS,
            ProjectEntryFormKind::NewDir => msg::EDITOR_NEW_FOLDER_NAME,
            ProjectEntryFormKind::Rename => msg::EDITOR_NEW_NAME,
        };
        let input = cx.new(|cx| TextField::new(placeholder, initial, true, cx));
        self.open_confirmation(
            Dialog::ProjectEntryName(ProjectEntryForm {
                kind,
                base_dir,
                original_path,
                input: input.clone(),
                error: None,
            }),
            window,
            cx,
        );
        input.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn project_entry_form_dialog(
        &self,
        form: &ProjectEntryForm,
        cx: &mut Context<Self>,
    ) -> Div {
        let title = match form.kind {
            ProjectEntryFormKind::NewFile => tr!(EDITOR_NEW_FILE),
            ProjectEntryFormKind::NewDir => tr!(EDITOR_NEW_FOLDER),
            ProjectEntryFormKind::Rename => tr!(EDITOR_RENAME),
        };
        let confirm_label = match form.kind {
            ProjectEntryFormKind::NewFile => tr!(EDITOR_CREATE_OPEN),
            ProjectEntryFormKind::NewDir => tr!(EDITOR_CREATE_FOLDER),
            ProjectEntryFormKind::Rename => tr!(EDITOR_RENAME_EDITOR),
        };
        let location = if form.base_dir.as_os_str().is_empty() {
            tr!(EDITOR_REPOSITORY_ROOT).to_owned()
        } else {
            form.base_dir.display().to_string()
        };
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                view.submit_project_entry_form(window, cx);
            }))
            .child(dialog_heading(title))
            .child(review_detail(tr!(EDITOR_DIRECTORY), location))
            .child(form.input.clone())
            .children(
                form.error
                    .clone()
                    .map(|error| div().text_color(rgb(theme().error)).child(error)),
            )
            .child(self.review_buttons(
                "confirm-project-entry",
                confirm_label,
                true,
                Self::submit_project_entry_form,
                cx,
            ))
    }

    fn submit_project_entry_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let Some(Overlay::Dialog(Dialog::ProjectEntryName(form))) = &mut self.overlay else {
            return;
        };
        if form.input.read(cx).is_composing() {
            return;
        }
        let name = form.input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            form.error = Some(tr!(EDITOR_NAME_CANNOT_BE_EMPTY).into());
            cx.notify();
            return;
        }
        let target_path = if form.base_dir.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            form.base_dir.join(&name)
        };
        if (form.kind == ProjectEntryFormKind::NewFile
            && self.file_viewer_ui.is_dirty(&target_path, cx))
            || (form.kind == ProjectEntryFormKind::Rename
                && is_media_preview(&target_path)
                && form
                    .original_path
                    .as_ref()
                    .is_some_and(|p| self.file_viewer_ui.is_dirty(p, cx)))
        {
            form.error = Some(tr!(EDITOR_SAVE_DRAFT_FIRST).into());
            cx.notify();
            return;
        }
        if form.kind == ProjectEntryFormKind::Rename
            && form.original_path.as_ref() != Some(&target_path)
            && self
                .workspace
                .open_project_files
                .iter()
                .any(|f| f.path.starts_with(&target_path))
        {
            form.error = Some(tr!(EDITOR_CLOSE_DESTINATION_FIRST).into());
            cx.notify();
            return;
        }
        let action = match form.kind {
            ProjectEntryFormKind::NewFile => Action::CreateProjectFile(target_path),
            ProjectEntryFormKind::NewDir => Action::CreateProjectDir(target_path),
            ProjectEntryFormKind::Rename => {
                let Some(from) = form.original_path.clone() else {
                    return;
                };
                Action::RenameProjectEntry {
                    from,
                    to: target_path,
                }
            }
        };
        self.close_overlay(window, cx);
        self.dispatch(action, cx);
    }

    pub(super) fn open_delete_project_entry_dialog(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_confirmation(
            Dialog::DeleteProjectEntry(DeleteProjectEntryDialog { path, is_dir }),
            window,
            cx,
        );
    }

    pub(super) fn delete_project_entry_dialog(
        &self,
        dialog: &DeleteProjectEntryDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let path = dialog.path.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(if dialog.is_dir {
                tr!(EDITOR_DELETE_FOLDER)
            } else {
                tr!(EDITOR_DELETE_FILE)
            }))
            .child(review_detail(
                tr!(EDITOR_PATH),
                dialog.path.display().to_string(),
            ))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme().warning))
                    .child(if dialog.is_dir {
                        tr!(EDITOR_PERMANENTLY_DELETES_FOLDER_ALL_ITS_CONTENTS_DISK)
                    } else {
                        tr!(EDITOR_PERMANENTLY_DELETES_FILE_DISK_COMMITTED_HISTORY_CAN)
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("cancel-delete-entry", tr!(COMMON_CANCEL), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        danger_button("confirm-delete-entry", tr!(EDITOR_DELETE), true).on_click(
                            cx.listener(move |view, _, window, cx| {
                                view.close_overlay(window, cx);
                                view.dispatch(Action::DeleteProjectEntry(path.clone()), cx);
                            }),
                        ),
                    ),
            )
    }
}

fn markdown_link_source(
    pane: super::MainPane,
    active: Option<&Path>,
    from: &Path,
    mode: MarkdownViewMode,
) -> bool {
    pane == super::MainPane::Files && active == Some(from) && mode != MarkdownViewMode::Source
}

#[cfg(test)]
mod browser_tests {
    use super::*;

    #[test]
    fn markdown_links_follow_the_visible_file_across_panels_only() {
        use super::super::{FullscreenDiffSource, MainPane, StashSubTab};
        use MarkdownViewMode::{Preview, Source, Split};
        let path = Path::new("07项目.md");
        let other = Path::new("08notes.md");
        for panel in [Panel::ProjectFiles, Panel::Commit, Panel::Stash] {
            let pane = MainPane::resolve(panel, false, StashSubTab::Stash, None, false, true);
            for mode in [Preview, Split] {
                assert!(markdown_link_source(pane, Some(path), path, mode));
                assert!(!markdown_link_source(pane, Some(other), path, mode));
            }
            assert!(!markdown_link_source(pane, Some(path), path, Source));
            assert!(!markdown_link_source(pane, None, path, Preview));
        }
        for hidden in [
            MainPane::History,
            MainPane::Working,
            MainPane::Stash,
            MainPane::Shelf,
            MainPane::Expanded,
            MainPane::Custom(7),
            MainPane::Fullscreen(FullscreenDiffSource::Commit),
        ] {
            assert!(!markdown_link_source(hidden, Some(path), path, Preview));
        }
    }

    #[test]
    fn html_uses_source_and_external_browser_only() {
        for name in ["index.html", "docs/报告.HTM", "report.HtMl"] {
            assert!(is_html(Path::new(name)));
            assert!(!markdown::is_markdown_path(Path::new(name)));
        }
        for name in ["index.html.txt", "index", "report.xlsx", "README.md"] {
            assert!(!is_html(Path::new(name)));
        }
        assert!(markdown::is_markdown_path(Path::new("README.md")));
    }

    #[test]
    fn browser_target_preserves_local_filenames() {
        let path = std::env::temp_dir().join("报告 #1 50%.html");
        let url = browser_file_url(&path).unwrap();
        assert_eq!(url.scheme(), "file");
        assert!(url.fragment().is_none() && url.query().is_none());
        assert_eq!(url.to_file_path().unwrap(), path);
    }
}

#[cfg(test)]
mod gutter_preview_tests {
    use super::*;
    #[test]
    fn gutter_diff_preserves_offsets_and_only_limits_display() {
        let hunk = GutterDiffHunk {
            old_start: 20,
            new_start: 29,
            new_count: 256,
            kind: GutterDiffKind::Modified,
            old_lines: vec!["old".into()],
            new_lines: vec!["new".into(); 256],
        };
        let patch = gutter_preview_patch(&hunk, Path::new("lib.rs")).finish().0;
        assert_eq!(patch.lines.len(), 1 + 1 + MAX_PREVIEW_LINES);
        assert_eq!(patch.row_for_new_line(30, true, true), Some(1));
        assert_eq!(hunk.new_lines.len(), 256);
        assert_eq!(hunk.old_lines, ["old"]);
    }
}
