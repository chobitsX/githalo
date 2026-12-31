//! Context menu, multi-tab Diff / Repository Version viewers, and dialogs for changed files
//! inside the Commit Log details tree (Rebased 1.1.24 parity).

use super::history::encoding::Target as EncodingTarget;
use githalo::i18n::msg;
use githalo::tr;
use githalo::tr_format;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use githalo::diff_apply;
use githalo::history::{self, ChangedFile};
use githalo::workspace::{Action, Panel, ProjectFileContent, RepoOpAction};
use githalo::worktree::WorktreeTarget;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, Pixels, Role,
    ScrollStrategy, SharedString, UniformListScrollHandle, Window, div, prelude::*, px, rgb,
};

use super::code_editor::{CodeEditor, PreparedDocument};
use super::components::*;
use super::file_icons::file_type_icon;
use super::file_viewer::reveal_in_file_manager;
use super::history::{
    DiffActionTone, DiffBlockActions, DiffBlockKind, ExpandOmittedFn, ParsedPatch,
    render_patch_view_with_options,
};
use super::overlay::{Dialog, Overlay, dialog_heading, menu_entry, menu_rule};
use super::{Confirm, DesktopView, FullscreenDiffSource, TextField};

mod snapshot;
pub(super) use snapshot::RestoreDialog;

const MAX_LOCAL_DIFF_UNDO_STEPS: usize = 20;
const MAX_LOCAL_DIFF_UNDO_BYTES: usize = 5 * 1024 * 1024;

fn local_compare_apply_tooltip(kind: DiffBlockKind) -> String {
    let mod_key = if cfg!(target_os = "macos") {
        "⌥"
    } else {
        "Ctrl"
    };
    match kind {
        DiffBlockKind::Modified => {
            tr_format!(ChangeAcceptLeftChangeIntoLocalFileHoldAppend, mod_key)
        }
        DiffBlockKind::Added => tr!(CHANGE_REMOVE_LOCAL_ADDITION).to_owned(),
        DiffBlockKind::Removed => tr!(CHANGE_RESTORE_DELETED_LINES_LOCAL_FILE).to_owned(),
    }
}

fn empty_diff_tooltip(_kind: DiffBlockKind) -> String {
    String::new()
}

/// Target metadata when right-clicking a changed file row inside Commit Details.
#[derive(Clone, Debug)]
pub(super) struct CommitChangeFileTarget {
    pub(super) worktree: WorktreeTarget,
    pub(super) local: Rc<std::cell::Cell<(bool, bool)>>,
    pub(super) oids: Vec<String>,
    pub(super) file: ChangedFile,
    pub(super) parent_oid: Option<String>,
    pub(super) total_commit_files: usize,
}

/// Target metadata when right-clicking a directory row inside Commit Details.
#[derive(Clone, Debug)]
pub(super) struct CommitChangeDirTarget {
    pub(super) exists: Rc<std::cell::Cell<bool>>,
    pub(super) oids: Vec<String>,
    pub(super) dir_path: PathBuf,
    pub(super) files: Vec<ChangedFile>,
    pub(super) parent_oid: Option<String>,
    pub(super) total_commit_files: usize,
}

#[derive(Clone)]
pub(super) enum DiffTabSource {
    CommitFile {
        contiguous: bool,
        target: WorktreeTarget,
        oids: Vec<String>,
        file: ChangedFile,
        parent_oid: Option<String>,
    },
    LocalCompare {
        target: WorktreeTarget,
        oids: Vec<String>,
        file: ChangedFile,
        use_before: bool,
        parent_oid: Option<String>,
        local_path: PathBuf,
        left_oid: Option<String>,
    },
}

const MAX_CUSTOM_TABS: usize = 16;
const MAX_LOCAL_DIFF_UNDO_TOTAL_BYTES: usize = 16 * 1024 * 1024;

pub(super) enum CustomMainTabKind {
    Diff {
        path: PathBuf,
        left_label: String,
        right_label: String,
        badge: String,
        loading: bool,
        applying_block: bool,
        error: Option<String>,
        empty_notice: Option<String>,
        ignored_ws_empty: bool,
        raw_diff: Option<std::sync::Arc<githalo::diff_encoding::DiffText>>,
        images: Option<Box<githalo::image_diff::Request>>,
        diff_applicable: bool,
        local_file_exists: bool,
        full_context: bool,
        request_seq: u64,
        patch: Option<Rc<ParsedPatch>>,
        diff_block_idx: usize,
        scroll: UniformListScrollHandle,
        /// Exact previous local-file byte snapshots for one-click undo after block apply.
        undo_stack: Vec<diff_apply::ApplyBlockOutcome>,
        source: Box<DiffTabSource>,
    },
    RepoVersion {
        // Only tree tabs carry this token. Closing the tab cancels its blob read.
        snapshot: Option<std::sync::Arc<(String, githalo::commit_tree::Kind)>>,
        target: WorktreeTarget,
        path: PathBuf,
        oid: String,
        short_oid: String,
        loading: bool,
        error: Option<String>,
        content: Option<ProjectFileContent>,
        editor: Option<Entity<CodeEditor>>,
    },
}

pub(super) struct CustomMainTab {
    pub(super) id: u64,
    pub(super) key: String,
    pub(super) title: String,
    pub(super) tooltip: String,
    pub(super) kind: CustomMainTabKind,
}

impl CustomMainTab {
    pub(super) fn snapshot_path(&self, worktree: &WorktreeTarget, commit: &str) -> Option<&Path> {
        match &self.kind {
            CustomMainTabKind::RepoVersion {
                snapshot: Some(_),
                target,
                oid,
                path,
                ..
            } if target == worktree && oid == commit => Some(path),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct CustomTabsUi {
    pub(super) tabs: Vec<CustomMainTab>,
    pub(super) active_id: Option<u64>,
    // A comparison dialog borrows the fullscreen renderer, not a document slot.
    // Its reads use their own monotonically allocated IDs, even for the same path.
    comparison: Option<Box<CustomMainTab>>,
    comparison_read: Option<gpui::Task<()>>,
    next_id: u64,
    // An ID, not a retained document. Closing/evicting a tab releases its editor.
    previous_snapshot: Option<u64>,
}

impl CustomTabsUi {
    pub(super) fn clear(&mut self) {
        self.tabs.clear();
        self.comparison_read = None;
        self.comparison = None;
        self.active_id = None;
        self.previous_snapshot = None;
    }

    fn activate_document(&mut self, id: u64) {
        if self.active_id == Some(id) {
            return;
        }
        self.previous_snapshot = match self.active().map(|tab| &tab.kind) {
            Some(CustomMainTabKind::RepoVersion {
                snapshot: Some(_),
                editor: Some(_),
                ..
            }) => self.active_id,
            Some(CustomMainTabKind::RepoVersion {
                snapshot: Some(_),
                loading: true,
                ..
            }) => self.previous_snapshot,
            _ => None,
        };
        self.active_id = Some(id);
    }

    fn previous_snapshot_editor(
        &self,
        target: &WorktreeTarget,
        oid: &str,
    ) -> Option<(&Path, &Entity<CodeEditor>)> {
        let id = self.previous_snapshot?;
        let tab = self.tabs.iter().find(|tab| tab.id == id)?;
        let path = tab.snapshot_path(target, oid)?;
        match &tab.kind {
            CustomMainTabKind::RepoVersion {
                editor: Some(editor),
                ..
            } => Some((path, editor)),
            _ => None,
        }
    }

    pub(super) fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    pub(super) fn push_tab(&mut self, tab: CustomMainTab) {
        self.tabs.push(tab);
        while self.tabs.len() > MAX_CUSTOM_TABS {
            if let Some(evict) = self.tabs.iter().position(|t| Some(t.id) != self.active_id) {
                self.tabs.remove(evict);
            } else {
                break;
            }
        }
    }

    pub(super) fn active(&self) -> Option<&CustomMainTab> {
        let id = self.active_id?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub(super) fn find(&self, id: u64) -> Option<&CustomMainTab> {
        self.comparison
            .as_deref()
            .filter(|t| t.id == id)
            .or_else(|| self.tabs.iter().find(|t| t.id == id))
    }

    pub(super) fn find_mut(&mut self, id: u64) -> Option<&mut CustomMainTab> {
        self.comparison
            .as_deref_mut()
            .filter(|t| t.id == id)
            .or_else(|| self.tabs.iter_mut().find(|t| t.id == id))
    }

    pub(super) fn displayed(&self) -> Option<&CustomMainTab> {
        self.comparison.as_deref().or_else(|| self.active())
    }

    pub(super) fn finish_comparison(&mut self) {
        let Some(tab) = self.comparison.take() else {
            return;
        };
        // A local block write must keep its completion target and undo history.
        // Browsing, including a still loading preview, never creates a document.
        let keep = matches!(&tab.kind,
            CustomMainTabKind::Diff { undo_stack, applying_block, .. }
                if *applying_block || !undo_stack.is_empty());
        if let Some(read) = self.comparison_read.take()
            && keep
        {
            read.detach();
        }
        if keep {
            self.push_tab(*tab);
        }
    }

    fn track_diff_read(&mut self, id: u64, job: gpui::Task<()>) {
        if self.comparison.as_ref().is_some_and(|t| t.id == id) {
            // Replacing the handle cancels publication of any previous read.
            self.comparison_read = Some(job);
        } else {
            job.detach();
        }
    }

    fn show_comparison(&mut self, tab: CustomMainTab) {
        self.finish_comparison();
        self.comparison = Some(Box::new(tab));
    }

    pub(super) fn close(&mut self, id: u64) {
        if let Some(pos) = self.tabs.iter().position(|t| t.id == id) {
            self.tabs.remove(pos);
            if self.active_id == Some(id) {
                self.active_id = self
                    .tabs
                    .get(pos.saturating_sub(1))
                    .or_else(|| self.tabs.first())
                    .map(|t| t.id);
            }
        }
    }

    pub(super) fn rehighlight_all(
        &mut self,
        view_cx: &mut Context<DesktopView>,
    ) -> Vec<(Rc<ParsedPatch>, Option<super::history::DiffSyntaxJob>)> {
        let mut jobs = Vec::new();
        for tab in self.tabs.iter_mut().chain(self.comparison.as_deref_mut()) {
            match &mut tab.kind {
                CustomMainTabKind::Diff { patch, .. } => {
                    if let Some(rc) = patch.clone()
                        && let Some(job) = rc.prepare_rehighlight()
                    {
                        jobs.push((rc, Some(job)));
                    }
                }
                CustomMainTabKind::RepoVersion { editor, .. } => {
                    if let Some(ed) = editor {
                        ed.update(view_cx, |ed, cx| ed.rehighlight(cx));
                    }
                }
            }
        }
        jobs
    }

    pub(super) fn invalidate_editor_layouts(&self, cx: &mut Context<DesktopView>) {
        for tab in &self.tabs {
            if let CustomMainTabKind::RepoVersion {
                editor: Some(ed), ..
            } = &tab.kind
            {
                ed.update(cx, |ed, cx| ed.invalidate_layout_for_style_change(cx));
            }
        }
    }

    pub(super) fn set_editors_soft_wrap(&self, on: bool, cx: &mut Context<DesktopView>) {
        for tab in &self.tabs {
            if let CustomMainTabKind::RepoVersion {
                editor: Some(ed), ..
            } = &tab.kind
            {
                ed.update(cx, |ed, cx| ed.set_soft_wrap(on, cx));
            }
        }
    }

    pub(super) fn set_editors_line_numbers(&self, on: bool, cx: &mut Context<DesktopView>) {
        for tab in &self.tabs {
            if let CustomMainTabKind::RepoVersion {
                editor: Some(ed), ..
            } = &tab.kind
            {
                ed.update(cx, |ed, cx| ed.set_show_line_numbers(on, cx));
            }
        }
    }

    pub(super) fn set_editors_git_markers(&self, on: bool, cx: &mut Context<DesktopView>) {
        for tab in &self.tabs {
            if let CustomMainTabKind::RepoVersion {
                editor: Some(ed), ..
            } = &tab.kind
            {
                ed.update(cx, |ed, cx| ed.set_show_git_markers(on, cx));
            }
        }
    }
}

pub(super) struct ExtractChangesDialog {
    pub(super) target: WorktreeTarget,
    pub(super) commit_oid: String,
    pub(super) files: Vec<ChangedFile>,
    pub(super) message_input: Entity<TextField>,
    pub(super) error: Option<SharedString>,
}

pub(super) struct DropChangesDialog {
    pub(super) target: WorktreeTarget,
    pub(super) commit_oid: String,
    pub(super) files: Vec<ChangedFile>,
    pub(super) is_head: bool,
}

pub(super) struct GetFromRevisionDialog {
    pub(super) target: WorktreeTarget,
    pub(super) oid: String,
    pub(super) files: Vec<ChangedFile>,
    pub(super) local_dirty: bool,
}

pub(super) struct CreatePatchDialog {
    pub(super) target: WorktreeTarget,
    pub(super) files: Vec<ChangedFile>,
    pub(super) default_filename: String,
    pub(super) loading: bool,
    request: Rc<()>,
    pub(super) patch_text: Option<std::sync::Arc<history::FilePatch>>,
    pub(super) error: Option<String>,
    pub(super) saved_notice: Option<String>,
}

fn short_hash(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Reusable context-menu item supporting optional leading checkmark/icon, right-aligned shortcut,
/// muted description, and clean disabled state.
#[allow(clippy::too_many_arguments)]
fn ctx_item(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    shortcut: Option<&'static str>,
    subtitle: Option<String>,
    enabled: bool,
    checked: Option<bool>,
    cx: &mut Context<DesktopView>,
    on_click: impl Fn(&mut DesktopView, &gpui::ClickEvent, &mut Window, &mut Context<DesktopView>)
    + 'static,
) -> AnyElement {
    let label = label.into();
    let title_row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(elide(label.clone()).flex_1().text_color(rgb(if enabled {
            theme().text
        } else {
            theme().subtle
        })))
        .when_some(checked, |row, is_checked| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(if is_checked {
                        theme().brand_text
                    } else {
                        theme().subtle
                    }))
                    .child(if is_checked { "✓" } else { "" }),
            )
        })
        .when_some(shortcut, |row, key| {
            row.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(theme().subtle))
                    .child(key),
            )
        });

    let mut row = menu_entry(subtitle.is_some())
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label)
        .rounded(px(4.))
        .child(title_row)
        .when_some(subtitle, |item, sub| {
            item.child(
                elide(sub)
                    .text_size(px(10.5))
                    .text_color(rgb(theme().subtle)),
            )
        });

    if enabled {
        let on_click = Rc::new(on_click);
        row = row
            .tab_index(0)
            .on_click(cx.listener(move |view, event, window, cx| {
                cx.stop_propagation();
                view.run_menu_action(event, window, cx, Rc::clone(&on_click));
            }));
    } else {
        row = row.opacity(0.62);
    }
    Control::row(row, false, enabled).into_any_element()
}

impl DesktopView {
    pub(super) fn rehighlight_custom_tabs(&mut self, cx: &mut Context<Self>) {
        let jobs = self.custom_tabs.rehighlight_all(cx);
        for (patch, job) in jobs {
            self.schedule_patch_highlight(&patch, job, cx);
        }
    }

    /// Context menu for a single changed file in the Commit Details tree (Rebased 1.1.24 parity).
    pub(super) fn commit_changed_file_menu_items(
        &self,
        item: &CommitChangeFileTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(target) = self.active_worktree().cloned() else {
            return vec![];
        };
        let file = item.file.clone();
        let oids = item.oids.clone();
        let primary_oid = oids
            .first()
            .cloned()
            .or_else(|| self.workspace.selected_commit.clone())
            .unwrap_or_default();
        let parent_oid = item.parent_oid.clone();
        let writable = self.daily_can_write();
        let is_single = oids.len() == 1 && !primary_oid.is_empty();
        let commit_obj = is_single
            .then(|| {
                self.workspace
                    .commit_position(&primary_oid)
                    .and_then(|i| self.workspace.commits.get(i))
            })
            .flatten();
        let is_merge = commit_obj.is_some_and(|c| c.parents.len() > 1);
        let is_deleted_in_commit = file.status.starts_with('D');
        let (local_path_exists, fallback_local_exists) = item.local.get();
        let has_local_file = local_path_exists || fallback_local_exists;
        let edit_local_path = if local_path_exists {
            Some(file.path.clone())
        } else if fallback_local_exists {
            file.previous_path.clone()
        } else {
            None
        };

        // Determine if Extract / Drop are valid for this single commit.
        let can_rewrite_single = writable
            && is_single
            && !is_merge
            && parent_oid.is_none()
            && item.total_commit_files > 1;
        let rewrite_disabled_reason = if !writable {
            Some(tr!(CHANGE_WORKTREE_BUSY).to_owned())
        } else if !is_single {
            Some(tr!(CHANGE_REQUIRES_SINGLE_SELECTED_COMMIT).to_owned())
        } else if is_merge {
            Some(tr!(CHANGE_NOT_AVAILABLE_MERGE_COMMITS).to_owned())
        } else if parent_oid.is_some() {
            Some(tr!(CHANGE_USE_PRIMARY_CHANGE_LIST).to_owned())
        } else if item.total_commit_files <= 1 {
            Some(tr!(CHANGE_ALL_CHANGES_COMMIT_ARE_SELECTED).to_owned())
        } else {
            None
        };

        let show_parents = self.workspace.show_changes_to_parents;
        let shortcut_diff = if cfg!(target_os = "macos") {
            "⌘D"
        } else {
            "Ctrl+D"
        };
        let shortcut_edit = if cfg!(target_os = "macos") {
            "⌘↓"
        } else {
            "F4"
        };

        let mut items = Vec::with_capacity(20);

        // --- Group 1: View & Compare ---
        {
            let p = file.path.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-show-diff",
                tr!(CHANGE_SHOW_DIFF),
                Some(shortcut_diff),
                None,
                true,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.custom_tabs.active_id = None;
                    if let Some(parent) = p_oid.clone() {
                        view.dispatch(
                            Action::SelectParentFile {
                                parent_oid: parent,
                                path: p.clone(),
                            },
                            cx,
                        );
                    } else {
                        view.dispatch(Action::SelectFile(p.clone()), cx);
                    }
                    view.commit_diff_expanded = true;
                    cx.notify();
                },
            ));
        }

        {
            let t = target.clone();
            let o = oids.clone();
            let f = file.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-show-diff-new-tab",
                tr!(CHANGE_SHOW_DIFF_NEW_TAB),
                None,
                None,
                true,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_commit_file_diff_tab(
                        t.clone(),
                        o.clone(),
                        f.clone(),
                        p_oid.clone(),
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let o = oids.clone();
            let f = file.clone();
            let p_oid = parent_oid.clone();
            let enabled = !is_deleted_in_commit || has_local_file;
            items.push(ctx_item(
                "chg-compare-local",
                tr!(CHANGE_COMPARE_LOCAL),
                None,
                None,
                enabled,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_local_compare_tab(
                        t.clone(),
                        o.clone(),
                        f.clone(),
                        false,
                        p_oid.clone(),
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let o = oids.clone();
            let f = file.clone();
            let p_oid = parent_oid.clone();
            let is_added = file.status.starts_with('A');
            let enabled = !is_added || has_local_file;
            items.push(ctx_item(
                "chg-compare-before-local",
                tr!(CHANGE_COMPARE_BEFORE_LOCAL),
                None,
                None,
                enabled,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_local_compare_tab(
                        t.clone(),
                        o.clone(),
                        f.clone(),
                        true,
                        p_oid.clone(),
                        cx,
                    );
                },
            ));
        }

        {
            let edit_p = edit_local_path.clone();
            let enabled = edit_p.is_some();
            let sub = (!enabled).then(|| tr!(CHANGE_FILE_DOES_NOT_EXIST_LOCALLY).to_owned());
            items.push(ctx_item(
                "chg-edit-source",
                tr!(CHANGE_EDIT_SOURCE),
                Some(shortcut_edit),
                sub,
                enabled,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Some(p) = edit_p.clone() {
                        view.custom_tabs.active_id = None;
                        view.open_project_file_tab(p, true, window, cx);
                    }
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let p = file.path.clone();
            let enabled = !oid.is_empty() && !is_deleted_in_commit;
            let sub = is_deleted_in_commit.then(|| tr!(CHANGE_FILE_WAS_DELETED_COMMIT).to_owned());
            items.push(ctx_item(
                "chg-open-repo-version",
                tr!(CHANGE_OPEN_REPOSITORY_VERSION),
                None,
                sub,
                enabled,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.open_repo_version_tab(t.clone(), oid.clone(), p.clone(), cx);
                },
            ));
        }

        items.push(menu_rule());

        // --- Group 2: Apply to Working Tree & Rewrite Commit ---
        {
            let t = target.clone();
            let o = oids.clone();
            let f = file.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-revert-selected",
                tr!(CHANGE_REVERT_SELECTED_CHANGES),
                None,
                None,
                writable && !o.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch_repo_op(
                        RepoOpAction::ApplySelectedFileChanges {
                            target: t.clone(),
                            oids: o.clone(),
                            files: vec![f.clone()],
                            reverse: true,
                            explicit_parent: p_oid.clone(),
                        },
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let o = oids.clone();
            let f = file.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-cherry-pick-selected",
                tr!(CHANGE_CHERRY_PICK_SELECTED_CHANGES),
                None,
                None,
                writable && !o.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch_repo_op(
                        RepoOpAction::ApplySelectedFileChanges {
                            target: t.clone(),
                            oids: o.clone(),
                            files: vec![f.clone()],
                            reverse: false,
                            explicit_parent: p_oid.clone(),
                        },
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let f = file.clone();
            items.push(ctx_item(
                "chg-extract-selected",
                tr!(CHANGE_EXTRACT_SELECTED_CHANGES_SEPARATE_COMMIT_ACTION),
                None,
                rewrite_disabled_reason.clone(),
                can_rewrite_single,
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_extract_changes_dialog(
                        t.clone(),
                        oid.clone(),
                        vec![f.clone()],
                        window,
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let f = file.clone();
            items.push(ctx_item(
                "chg-drop-selected",
                tr!(CHANGE_DROP_SELECTED_CHANGES_ACTION),
                None,
                rewrite_disabled_reason,
                can_rewrite_single,
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_drop_changes_dialog(
                        t.clone(),
                        oid.clone(),
                        vec![f.clone()],
                        window,
                        cx,
                    );
                },
            ));
        }

        items.push(menu_rule());

        // --- Group 3: Patch, Checkout, History & Parents ---
        {
            let t = target.clone();
            let o = oids.clone();
            let f = file.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-create-patch",
                tr!(CHANGE_CREATE_PATCH_ACTION),
                None,
                None,
                !o.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_create_patch_dialog(
                        t.clone(),
                        o.clone(),
                        vec![f.clone()],
                        p_oid.clone(),
                        window,
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let f = file.clone();
            items.push(ctx_item(
                "chg-get-from-revision",
                tr!(CHANGE_GET_REVISION_ACTION),
                None,
                None,
                writable && !oid.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_get_from_revision_dialog(
                        t.clone(),
                        oid.clone(),
                        vec![f.clone()],
                        window,
                        cx,
                    );
                },
            ));
        }

        {
            let rev = if !primary_oid.is_empty() {
                primary_oid.clone()
            } else {
                "HEAD".to_owned()
            };
            let p = file.path.clone();
            items.push(ctx_item(
                "chg-history-up-to-here",
                tr!(CHANGE_HISTORY_UP_HERE),
                None,
                None,
                true,
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_file_inspect_dialog_mode(rev.clone(), p.clone(), false, window, cx);
                },
            ));
        }

        items.push(ctx_item(
            "chg-show-changes-to-parents",
            tr!(CHANGE_SHOW_CHANGES_PARENTS),
            None,
            None,
            true,
            Some(show_parents),
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !view.workspace.show_changes_to_parents;
                view.dispatch(Action::SetShowChangesToParents(next), cx);
                view.save_preferences();
                cx.notify();
            },
        ));

        items.push(menu_rule());

        // --- Group 4: Copy Path & File Manager ---
        {
            let rel = file.path.display().to_string();
            items.push(ctx_item(
                "chg-copy-rel-path",
                tr!(COMMON_COPY_RELATIVE_PATH),
                None,
                None,
                true,
                None,
                cx,
                move |view, _, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                    view.notice = Some(tr!(CHANGE_COPIED_RELATIVE_PATH).to_owned());
                    view.close_overlay(window, cx);
                },
            ));
        }

        {
            let abs = target.root.join(&file.path).display().to_string();
            items.push(ctx_item(
                "chg-copy-abs-path",
                tr!(COMMON_COPY_ABSOLUTE_PATH),
                None,
                None,
                true,
                None,
                cx,
                move |view, _, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(abs.clone()));
                    view.notice = Some(tr!(CHANGE_COPIED_ABSOLUTE_PATH).to_owned());
                    view.close_overlay(window, cx);
                },
            ));
        }

        {
            let path = file.path.clone();
            let commit = primary_oid.clone();
            let source = item.worktree.clone();
            let reason = if !is_single {
                Some(tr!(CHANGE_REQUIRES_SINGLE_SELECTED_COMMIT))
            } else if is_deleted_in_commit {
                Some(tr!(CHANGE_FILE_WAS_DELETED_COMMIT))
            } else {
                None
            };
            items.push(ctx_item(
                "chg-reveal-in-commit-tree",
                tr!(FILE_SEARCH_REVEAL),
                None,
                reason.map(str::to_owned),
                reason.is_none(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.reveal_snapshot_file(&source, &commit, &path, cx);
                },
            ));
        }

        {
            let reveal_target = edit_local_path.map(|p| target.root.join(p));
            let enabled = reveal_target.is_some();
            items.push(ctx_item(
                "chg-reveal-finder",
                if cfg!(target_os = "macos") {
                    tr!(COMMON_REVEAL_FINDER)
                } else {
                    tr!(CHANGE_SHOW_FILE_MANAGER)
                },
                None,
                None,
                enabled,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Some(abs) = reveal_target.as_deref()
                        && let Err(e) = reveal_in_file_manager(abs, cx)
                    {
                        view.notice = Some(e);
                        cx.notify();
                    }
                },
            ));
        }

        items
    }

    /// Context menu for a directory node in the Commit Details changed files tree.
    pub(super) fn commit_changed_dir_menu_items(
        &self,
        dir_target: &CommitChangeDirTarget,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(target) = self.active_worktree().cloned() else {
            return vec![];
        };
        let files = dir_target.files.clone();
        let oids = dir_target.oids.clone();
        let primary_oid = oids
            .first()
            .cloned()
            .or_else(|| self.workspace.selected_commit.clone())
            .unwrap_or_default();
        let parent_oid = dir_target.parent_oid.clone();
        let writable = self.daily_can_write();
        let is_single = oids.len() == 1 && !primary_oid.is_empty();
        let is_merge = is_single
            && self
                .workspace
                .commits
                .iter()
                .find(|c| c.oid == primary_oid)
                .is_some_and(|c| c.parents.len() > 1);
        let can_rewrite = writable
            && is_single
            && !is_merge
            && parent_oid.is_none()
            && !files.is_empty()
            && files.len() < dir_target.total_commit_files;
        let count = files.len();

        let mut items = Vec::new();

        {
            let t = target.clone();
            let o = oids.clone();
            let f = files.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-dir-revert",
                tr_format!(ChangeRevertSelectedChangesCount, count),
                None,
                None,
                writable && !o.is_empty() && !f.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch_repo_op(
                        RepoOpAction::ApplySelectedFileChanges {
                            target: t.clone(),
                            oids: o.clone(),
                            files: f.clone(),
                            reverse: true,
                            explicit_parent: p_oid.clone(),
                        },
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let o = oids.clone();
            let f = files.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-dir-pick",
                tr_format!(ChangeCherryPickSelectedChangesCount, count),
                None,
                None,
                writable && !o.is_empty() && !f.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    view.dispatch_repo_op(
                        RepoOpAction::ApplySelectedFileChanges {
                            target: t.clone(),
                            oids: o.clone(),
                            files: f.clone(),
                            reverse: false,
                            explicit_parent: p_oid.clone(),
                        },
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let f = files.clone();
            items.push(ctx_item(
                "chg-dir-extract",
                tr!(CHANGE_EXTRACT_SELECTED_CHANGES_SEPARATE_COMMIT_ACTION_CHANGE),
                None,
                None,
                can_rewrite,
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_extract_changes_dialog(t.clone(), oid.clone(), f.clone(), window, cx);
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let f = files.clone();
            items.push(ctx_item(
                "chg-dir-drop",
                tr!(CHANGE_DROP_SELECTED_CHANGES_ACTION_CHANGE),
                None,
                None,
                can_rewrite,
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_drop_changes_dialog(t.clone(), oid.clone(), f.clone(), window, cx);
                },
            ));
        }

        items.push(menu_rule());

        {
            let t = target.clone();
            let o = oids.clone();
            let f = files.clone();
            let p_oid = parent_oid.clone();
            items.push(ctx_item(
                "chg-dir-patch",
                tr!(CHANGE_CREATE_PATCH_ACTION_CHANGE),
                None,
                None,
                !o.is_empty() && !f.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_create_patch_dialog(
                        t.clone(),
                        o.clone(),
                        f.clone(),
                        p_oid.clone(),
                        window,
                        cx,
                    );
                },
            ));
        }

        {
            let t = target.clone();
            let oid = primary_oid.clone();
            let f = files.clone();
            items.push(ctx_item(
                "chg-dir-get-rev",
                tr!(CHANGE_GET_REVISION_ACTION_CHANGE),
                None,
                None,
                writable && !oid.is_empty() && !f.is_empty(),
                None,
                cx,
                move |view, _, window, cx| {
                    view.open_get_from_revision_dialog(
                        t.clone(),
                        oid.clone(),
                        f.clone(),
                        window,
                        cx,
                    );
                },
            ));
        }

        items.push(ctx_item(
            "chg-dir-show-parents",
            tr!(CHANGE_SHOW_CHANGES_PARENTS),
            None,
            None,
            true,
            Some(self.workspace.show_changes_to_parents),
            cx,
            move |view, _, window, cx| {
                view.close_overlay(window, cx);
                let next = !view.workspace.show_changes_to_parents;
                view.dispatch(Action::SetShowChangesToParents(next), cx);
                view.save_preferences();
                cx.notify();
            },
        ));

        items.push(menu_rule());

        {
            let rel = dir_target.dir_path.display().to_string();
            items.push(ctx_item(
                "chg-dir-copy-rel",
                tr!(CHANGE_COPY_RELATIVE_PATH),
                None,
                None,
                true,
                None,
                cx,
                move |view, _, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(rel.clone()));
                    view.notice = Some(tr!(CHANGE_COPIED_DIRECTORY_PATH).to_owned());
                    view.close_overlay(window, cx);
                },
            ));
        }

        {
            let abs = target.root.join(&dir_target.dir_path);
            let exists = dir_target.exists.get();
            items.push(ctx_item(
                "chg-dir-reveal",
                if cfg!(target_os = "macos") {
                    tr!(COMMON_REVEAL_FINDER)
                } else {
                    tr!(CHANGE_SHOW_FILE_MANAGER)
                },
                None,
                None,
                exists,
                None,
                cx,
                move |view, _, window, cx| {
                    view.close_overlay(window, cx);
                    if let Err(e) = reveal_in_file_manager(&abs, cx) {
                        view.notice = Some(e);
                        cx.notify();
                    }
                },
            ));
        }

        items
    }

    // -------------------------------------------------------------------------
    // Opening & refreshing independent Diff / Repository Version tabs
    // -------------------------------------------------------------------------

    pub(super) fn deactivate_other_main_panes(&mut self, cx: &mut Context<Self>) {
        if self.workspace.panel == Panel::ProjectFiles {
            self.show_repo_view(Panel::Repositories, cx);
        }
        self.main_tabs.reveal();
        self.commit_diff_expanded = false;
        if self.workspace.active_project_file.is_some() {
            self.dispatch(Action::ActivateProjectFile(None), cx);
        }
        if self.working_patch_open() {
            self.show_working_patch(false, cx);
        }
        if self.stash_patch_open() {
            self.show_stash_patch(false, cx);
        }
        if self.shelf_patch_open() {
            self.show_shelf_patch(false, cx);
        }
    }

    pub(super) fn open_commit_file_diff_tab(
        &mut self,
        target: WorktreeTarget,
        oids: Vec<String>,
        file: ChangedFile,
        parent_oid: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let primary = oids.first().map(|s| short_hash(s)).unwrap_or("commit");
        let parent_tag = parent_oid.as_deref().map(short_hash).unwrap_or("parent");
        let key = format!(
            "diff:{}:{}:{}:{}",
            target.id.get(),
            oids.join(","),
            parent_oid.as_deref().unwrap_or(""),
            file.path.display()
        );
        if let Some(existing) = self.custom_tabs.tabs.iter().find(|t| t.key == key) {
            let id = existing.id;
            self.deactivate_other_main_panes(cx);
            self.custom_tabs.active_id = Some(id);
            cx.notify();
            return;
        }

        let name = file_name(&file.path);
        let title = format!("{name} ({primary})");
        let tooltip = format!("Diff {} · {}", file.path.display(), primary);
        let (left_label, right_label) = if let Some(ref p_oid) = parent_oid {
            (
                format!("{}  {}", short_hash(p_oid), file.path.display()),
                format!("{primary}  {}", file.path.display()),
            )
        } else {
            (
                format!(
                    "{parent_tag}  {}",
                    file.previous_path
                        .as_deref()
                        .unwrap_or(&file.path)
                        .display()
                ),
                format!("{primary}  {}", file.path.display()),
            )
        };
        let badge = if oids.len() > 1 {
            tr_format!(ChangeCommitsDiff, count = oids.len())
        } else {
            format!("Diff · {primary}")
        };

        let id = self.custom_tabs.alloc_id();
        let tab = CustomMainTab {
            id,
            key,
            title,
            tooltip,
            kind: CustomMainTabKind::Diff {
                path: file.path.clone(),
                left_label,
                right_label,
                badge,
                loading: true,
                applying_block: false,
                error: None,
                empty_notice: None,
                ignored_ws_empty: false,
                raw_diff: None,
                images: None,
                diff_applicable: false,
                local_file_exists: false,
                full_context: false,
                request_seq: 0,
                patch: None,
                diff_block_idx: 0,
                scroll: UniformListScrollHandle::new(),
                undo_stack: Vec::new(),
                source: Box::new(DiffTabSource::CommitFile {
                    contiguous: oids.len() <= 1 || self.workspace.changes_contiguous,
                    target: target.clone(),
                    oids: oids.clone(),
                    file: file.clone(),
                    parent_oid: parent_oid.clone(),
                }),
            },
        };
        self.custom_tabs.push_tab(tab);
        self.deactivate_other_main_panes(cx);
        self.custom_tabs.active_id = Some(id);
        cx.notify();

        self.load_commit_diff_tab_async(id, target, oids, file, parent_oid, cx);
    }

    pub(super) fn select_fullscreen_comparison_file(
        &mut self,
        file: ChangedFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.comparison_sidebar.as_mut() else {
            return;
        };
        let id = self.custom_tabs.alloc_id();
        side.tab_id = id;
        let from = &side.from_label;
        let to = &side.to_label;
        let before = file.previous_path.as_deref().unwrap_or(&file.path);
        let key = if side.to_working_tree {
            format!(
                "local:after:{}:{}::{:?}",
                side.target.id.get(),
                side.from_oid,
                file.path.as_os_str()
            )
        } else {
            format!(
                "cmp:{}:{}:{}:{:?}",
                side.target.id.get(),
                side.from_oid,
                side.to_oid,
                file.path.as_os_str()
            )
        };
        let source = if side.to_working_tree {
            DiffTabSource::LocalCompare {
                target: side.target.clone(),
                oids: vec![side.from_oid.clone()],
                file: file.clone(),
                use_before: false,
                parent_oid: None,
                local_path: file.path.clone(),
                left_oid: Some(side.from_oid.clone()),
            }
        } else {
            DiffTabSource::CommitFile {
                contiguous: true,
                target: side.target.clone(),
                oids: vec![side.to_oid.clone()],
                file: file.clone(),
                parent_oid: Some(side.from_oid.clone()),
            }
        };
        self.custom_tabs.show_comparison(CustomMainTab {
            id,
            key,
            title: format!("{} ({from}→{to})", file_name(&file.path)),
            tooltip: format!("{from} → {to}  {}", file.path.display()),
            kind: CustomMainTabKind::Diff {
                path: file.path.clone(),
                left_label: format!("{from}  {}", before.display()),
                right_label: format!("{to}  {}", file.path.display()),
                badge: format!("{from} → {to}"),
                loading: true,
                applying_block: false,
                error: None,
                empty_notice: None,
                ignored_ws_empty: false,
                raw_diff: None,
                images: None,
                diff_applicable: false,
                local_file_exists: false,
                full_context: true,
                request_seq: 0,
                patch: None,
                diff_block_idx: 0,
                scroll: UniformListScrollHandle::new(),
                undo_stack: Vec::new(),
                source: Box::new(source),
            },
        });
        self.refresh_custom_diff_tab(id, cx);
        self.enter_fullscreen_diff(FullscreenDiffSource::CustomTab(id), true, None, window, cx);
    }

    pub(super) fn custom_diff_tab_full_context(&self, tab_id: u64) -> bool {
        self.custom_tabs.find(tab_id).is_some_and(|t| {
            matches!(
                t.kind,
                CustomMainTabKind::Diff {
                    full_context: true,
                    ..
                }
            )
        })
    }

    pub(super) fn set_custom_diff_full_context(
        &mut self,
        tab_id: u64,
        next_full: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if let Some(tab) = self.custom_tabs.find_mut(tab_id)
            && let CustomMainTabKind::Diff { full_context, .. } = &mut tab.kind
            && *full_context != next_full
        {
            *full_context = next_full;
            true
        } else {
            false
        };
        if changed {
            self.refresh_custom_diff_tab(tab_id, cx);
        }
    }

    pub(super) fn scroll_fullscreen_custom_diff_to_line(
        &mut self,
        tab_id: u64,
        target_line: usize,
    ) {
        if let Some(tab) = self.custom_tabs.find(tab_id)
            && let CustomMainTabKind::Diff {
                loading: false,
                patch: Some(patch),
                scroll,
                ..
            } = &tab.kind
            && let Some(row) = patch.row_for_new_line(target_line, self.diff_side_by_side, true)
        {
            scroll.scroll_to_item(row, ScrollStrategy::Center);
            self.fullscreen_pending_line = None;
        }
    }

    fn load_commit_diff_tab_async(
        &mut self,
        tab_id: u64,
        target: WorktreeTarget,
        oids: Vec<String>,
        file: ChangedFile,
        parent_oid: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.custom_tabs.find_mut(tab_id) else {
            return;
        };
        let CustomMainTabKind::Diff {
            source,
            loading,
            images,
            empty_notice,
            full_context,
            request_seq,
            ..
        } = &mut tab.kind
        else {
            return;
        };
        *request_seq = request_seq.wrapping_add(1);
        let (req, full_context) = (*request_seq, *full_context);
        if githalo::image_diff::supports_change(&file)
            && let (Some(first), Some(last)) = (oids.first(), oids.last())
        {
            use githalo::image_diff::{Request, Version};
            if matches!(
                source.as_ref(),
                DiffTabSource::CommitFile {
                    contiguous: false,
                    ..
                }
            ) {
                *empty_notice = Some(tr!(IMAGE_DIFF_NONCONTIGUOUS).to_owned());
            } else {
                let base = parent_oid
                    .map(Version::Commit)
                    .unwrap_or_else(|| Version::Parent(last.clone(), 1));
                *images = Request::between(
                    &target,
                    &file,
                    Some(base),
                    Version::Commit(first.clone()),
                    0,
                )
                .map(Box::new);
            }
            *loading = false;
            cx.notify();
            return;
        }
        let contiguous = matches!(
            source.as_ref(),
            DiffTabSource::CommitFile {
                contiguous: true,
                ..
            }
        );
        let ignore_whitespace = self.diff_ignore_whitespace;
        let job = cx.spawn(async move |this, cx| {
            let root = target.root.clone();
            let options = history::DiffQueryOptions {
                full_context,
                ignore_whitespace,
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let text = if let Some(p_oid) = parent_oid.as_deref()
                        && let Some(oid) = oids.first()
                    {
                        history::file_diff_to_parent_with_options(&root, p_oid, oid, &file, options)
                    } else {
                        history::file_diff_for_commits_with_options(&root, &oids, &file, options)
                    }?;
                    let patch = (!text.trim().is_empty()).then(|| {
                        let tab = githalo::code_style::tab_size();
                        if contiguous {
                            super::history::PatchData::parse_commit(&text, &file, tab)
                        } else {
                            super::history::PatchData::parse(&text, Some(&file.path), tab)
                        }
                    });
                    Ok::<_, String>((text, patch))
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                let mut highlight_job = None;
                let mut matched_request = false;
                if let Some(tab) = view.custom_tabs.find_mut(tab_id)
                    && let CustomMainTabKind::Diff {
                        loading,
                        error,
                        empty_notice,
                        ignored_ws_empty,
                        raw_diff,
                        request_seq,
                        patch,
                        diff_block_idx,
                        ..
                    } = &mut tab.kind
                    && *request_seq == req
                {
                    matched_request = true;
                    *loading = false;
                    *diff_block_idx = 0;
                    match result {
                        Ok((_, None)) => {
                            *error = None;
                            *raw_diff = None;
                            *patch = None;
                            *ignored_ws_empty = ignore_whitespace;
                            *empty_notice = Some(tr!(COMMON_NO_TEXT_DIFF_FILE).to_owned());
                        }
                        Ok((diff_text, Some(data))) => {
                            let (parsed, job) = data.finish();
                            let rc = Rc::new(parsed);
                            *error = None;
                            *empty_notice = None;
                            *ignored_ws_empty = false;
                            *raw_diff = Some(diff_text.into());
                            *patch = Some(rc.clone());
                            highlight_job = Some((rc, job));
                        }
                        Err(e) => {
                            *error = Some(e);
                            *ignored_ws_empty = false;
                            *raw_diff = None;
                            *patch = None;
                        }
                    }
                }
                if let Some((rc, job)) = highlight_job {
                    view.schedule_patch_highlight(&rc, job, cx);
                }
                if matched_request {
                    view.apply_pending_fullscreen_scroll(FullscreenDiffSource::CustomTab(tab_id));
                    cx.notify();
                }
            });
        });
        self.custom_tabs.track_diff_read(tab_id, job);
    }

    pub(super) fn open_local_compare_tab(
        &mut self,
        target: WorktreeTarget,
        oids: Vec<String>,
        file: ChangedFile,
        use_before: bool,
        parent_oid: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let primary = oids.first().map(|s| short_hash(s)).unwrap_or("commit");
        let mode_key = if use_before { "before" } else { "after" };
        let key = format!(
            "local:{mode_key}:{}:{}:{}:{:?}",
            target.id.get(),
            oids.join(","),
            parent_oid.as_deref().unwrap_or(""),
            file.path.as_os_str()
        );
        if let Some(existing) = self.custom_tabs.tabs.iter().find(|t| t.key == key) {
            let id = existing.id;
            self.deactivate_other_main_panes(cx);
            self.custom_tabs.active_id = Some(id);
            self.refresh_custom_diff_tab(id, cx);
            cx.notify();
            return;
        }

        let name = file_name(&file.path);
        let title = if use_before {
            tr_format!(ChangeBeforeLocal, name)
        } else {
            tr_format!(ChangeLocal, name)
        };
        let tooltip = if use_before {
            format!("{} · {} (Before) ↔ Local", file.path.display(), primary)
        } else {
            format!("{} · {} ↔ Local", file.path.display(), primary)
        };
        let badge = if use_before {
            tr_format!(ChangeBeforeLocalPrimary, primary)
        } else {
            tr_format!(ChangeLocalPrimary, primary)
        };

        let id = self.custom_tabs.alloc_id();
        let tab = CustomMainTab {
            id,
            key,
            title,
            tooltip,
            kind: CustomMainTabKind::Diff {
                path: file.path.clone(),
                left_label: format!("{primary}  {}", file.path.display()),
                right_label: format!("Local  {}", file.path.display()),
                badge,
                loading: true,
                applying_block: false,
                error: None,
                empty_notice: None,
                ignored_ws_empty: false,
                raw_diff: None,
                images: None,
                diff_applicable: false,
                local_file_exists: false,
                full_context: false,
                request_seq: 0,
                patch: None,
                diff_block_idx: 0,
                scroll: UniformListScrollHandle::new(),
                undo_stack: Vec::new(),
                source: Box::new(DiffTabSource::LocalCompare {
                    target: target.clone(),
                    oids: oids.clone(),
                    file: file.clone(),
                    use_before,
                    parent_oid: parent_oid.clone(),
                    local_path: file.path.clone(),
                    left_oid: oids.first().cloned(),
                }),
            },
        };
        self.custom_tabs.push_tab(tab);
        self.deactivate_other_main_panes(cx);
        self.custom_tabs.active_id = Some(id);
        cx.notify();

        self.load_local_compare_tab_async(id, target, oids, file, use_before, parent_oid, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn load_local_compare_tab_async(
        &mut self,
        tab_id: u64,
        target: WorktreeTarget,
        oids: Vec<String>,
        file: ChangedFile,
        use_before: bool,
        parent_oid: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((req, full_context)) = self.custom_tabs.find_mut(tab_id).and_then(|tab| {
            let CustomMainTabKind::Diff {
                full_context,
                request_seq,
                ..
            } = &mut tab.kind
            else {
                return None;
            };
            *request_seq = request_seq.wrapping_add(1);
            Some((*request_seq, *full_context))
        }) else {
            return;
        };
        let ignore_whitespace = self.diff_ignore_whitespace;
        let job = cx.spawn(async move |this, cx| {
            let root = target.root.clone();
            let options = history::DiffQueryOptions {
                full_context,
                ignore_whitespace,
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let cmp = history::diff_commit_file_with_local_with_options(
                        &root,
                        &oids,
                        &file,
                        use_before,
                        parent_oid.as_deref(),
                        options,
                    )?;
                    let data = (!cmp.diff.trim().is_empty()).then(|| {
                        super::history::PatchData::parse(
                            &cmp.diff,
                            Some(&file.path),
                            githalo::code_style::tab_size(),
                        )
                    });
                    let applicable = !ignore_whitespace
                        && cmp.diff.block_count() > 0
                        && data
                            .as_ref()
                            .is_some_and(|p| p.diff_blocks.len() == cmp.diff.block_count());
                    Ok::<_, String>((cmp, data, applicable))
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                let mut highlight_job = None;
                let mut matched_request = false;
                if let Some(tab) = view.custom_tabs.find_mut(tab_id)
                    && let CustomMainTabKind::Diff {
                        left_label,
                        right_label,
                        loading,
                        applying_block,
                        error,
                        empty_notice,
                        ignored_ws_empty,
                        raw_diff,
                        images,
                        diff_applicable,
                        local_file_exists,
                        request_seq,
                        patch,
                        diff_block_idx,
                        source,
                        ..
                    } = &mut tab.kind
                    && *request_seq == req
                {
                    matched_request = true;
                    *loading = false;
                    *applying_block = false;
                    *diff_block_idx = 0;
                    *images = None;
                    match result {
                        Ok((cmp, data, applicable)) => {
                            if let DiffTabSource::LocalCompare {
                                target,
                                file,
                                use_before,
                                ..
                            } = source.as_ref()
                            {
                                use githalo::image_diff::{Request, Side, Version, supported};
                                let before_path = if *use_before {
                                    file.previous_path.as_ref().unwrap_or(&file.path)
                                } else {
                                    &file.path
                                };
                                if (cmp.left_exists || cmp.right_exists)
                                    && (supported(before_path) || supported(&cmp.local_path))
                                {
                                    *images = Some(Box::new(Request {
                                        target: target.clone(),
                                        before: cmp
                                            .left_oid
                                            .as_ref()
                                            .filter(|_| cmp.left_exists)
                                            .map(|oid| Side {
                                                version: Version::Commit(oid.clone()),
                                                path: before_path.clone(),
                                            }),
                                        after: cmp.right_exists.then(|| Side {
                                            version: Version::Worktree,
                                            path: cmp.local_path.clone(),
                                        }),
                                        generation: req,
                                    }));
                                }
                            }
                            *left_label = cmp.left_label;
                            *right_label = cmp.right_label;
                            *local_file_exists = cmp.right_exists;
                            if let DiffTabSource::LocalCompare {
                                local_path,
                                left_oid,
                                ..
                            } = source.as_mut()
                            {
                                *local_path = cmp.local_path;
                                *left_oid = cmp.left_oid;
                            }
                            if images.is_some() {
                                *error = None;
                                *empty_notice = None;
                                *ignored_ws_empty = false;
                                *diff_applicable = false;
                                *raw_diff = None;
                                *patch = None;
                            } else if !cmp.left_exists && !cmp.right_exists {
                                *error = None;
                                *raw_diff = None;
                                *diff_applicable = false;
                                *patch = None;
                                *ignored_ws_empty = false;
                                *empty_notice = Some(
                                    tr!(CHANGE_FILE_DOES_NOT_EXIST_EITHER_SELECTED_REVISION)
                                        .to_owned(),
                                );
                            } else if data.is_none() {
                                *error = None;
                                *raw_diff = None;
                                *diff_applicable = false;
                                *patch = None;
                                *ignored_ws_empty = ignore_whitespace;
                                *empty_notice = Some(
                                    tr!(CHANGE_CONTENTS_ARE_IDENTICAL_LOCAL_WORKING_TREE_FILE)
                                        .to_owned(),
                                );
                            } else if let Some(data) = data {
                                let (parsed, job) = data.finish();
                                let rc = Rc::new(parsed);
                                *error = None;
                                *empty_notice = None;
                                *ignored_ws_empty = false;
                                *diff_applicable = applicable;
                                *raw_diff = Some(cmp.diff.into());
                                *patch = Some(rc.clone());
                                highlight_job = Some((rc, job));
                            }
                        }
                        Err(e) => {
                            *error = Some(e);
                            *ignored_ws_empty = false;
                            *raw_diff = None;
                            *diff_applicable = false;
                            *local_file_exists = false;
                            *patch = None;
                        }
                    }
                }
                if let Some((rc, job)) = highlight_job {
                    view.schedule_patch_highlight(&rc, job, cx);
                }
                if matched_request {
                    view.apply_pending_fullscreen_scroll(FullscreenDiffSource::CustomTab(tab_id));
                    cx.notify();
                }
            });
        });
        self.custom_tabs.track_diff_read(tab_id, job);
    }

    pub(super) fn refresh_custom_diff_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let source = {
            let Some(tab) = self.custom_tabs.find_mut(tab_id) else {
                return;
            };
            let CustomMainTabKind::Diff {
                loading,
                error,
                empty_notice,
                source,
                ..
            } = &mut tab.kind
            else {
                return;
            };
            *loading = true;
            *error = None;
            *empty_notice = None;
            source.clone()
        };
        cx.notify();
        match *source {
            DiffTabSource::CommitFile {
                target,
                oids,
                file,
                parent_oid,
                ..
            } => self.load_commit_diff_tab_async(tab_id, target, oids, file, parent_oid, cx),
            DiffTabSource::LocalCompare {
                target,
                oids,
                file,
                use_before,
                parent_oid,
                ..
            } => self.load_local_compare_tab_async(
                tab_id, target, oids, file, use_before, parent_oid, cx,
            ),
        }
    }

    pub(super) fn refresh_all_custom_diff_tabs(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .custom_tabs
            .tabs
            .iter()
            .chain(self.custom_tabs.comparison.as_deref())
            .filter_map(|tab| matches!(tab.kind, CustomMainTabKind::Diff { .. }).then_some(tab.id))
            .collect();
        for id in ids {
            self.refresh_custom_diff_tab(id, cx);
        }
    }

    pub(super) fn rebuild_custom_diff_patches_for_tab_size(&mut self, cx: &mut Context<Self>) {
        let tab_size = githalo::code_style::tab_size();
        for tab in self
            .custom_tabs
            .tabs
            .iter()
            .chain(self.custom_tabs.comparison.as_deref())
        {
            let CustomMainTabKind::Diff {
                path,
                raw_diff: Some(text),
                source,
                request_seq,
                ..
            } = &tab.kind
            else {
                continue;
            };
            let (id, seq, path, text) = (tab.id, *request_seq, path.clone(), text.clone());
            let file = match source.as_ref() {
                DiffTabSource::CommitFile {
                    contiguous: true,
                    file,
                    ..
                } => Some(file.clone()),
                _ => None,
            };
            let original = std::sync::Arc::downgrade(&text);
            let job = cx.background_executor().spawn(async move {
                match file {
                    Some(file) => super::history::PatchData::parse_commit(&text, &file, tab_size),
                    None => super::history::PatchData::parse(&text, Some(&path), tab_size),
                }
            });
            cx.spawn(async move |view, cx| {
                let data = job.await;
                let _ = view.update(cx, |view, cx| {
                    if githalo::code_style::tab_size() != tab_size {
                        return;
                    }
                    let Some(tab) = view.custom_tabs.find_mut(id) else {
                        return;
                    };
                    if let CustomMainTabKind::Diff {
                        raw_diff: Some(text),
                        request_seq,
                        patch,
                        ..
                    } = &mut tab.kind
                        && *request_seq == seq
                        && original.ptr_eq(&std::sync::Arc::downgrade(text))
                    {
                        let (parsed, highlight) = data.finish();
                        let rc = Rc::new(parsed);
                        *patch = Some(rc.clone());
                        view.schedule_patch_highlight(&rc, highlight, cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Apply a single diff block from the left (historical revision) into the local working-tree file,
    /// pushing a byte-exact undo snapshot and seamlessly reloading the diff without losing scroll position.
    pub(super) fn apply_custom_diff_block(
        &mut self,
        tab_id: u64,
        block_index: usize,
        append: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.daily_can_write() || self.diff_ignore_whitespace {
            return;
        }
        if let Some(entry) = self.custom_tabs.find(tab_id)
            && let CustomMainTabKind::Diff { patch, path, .. } = &entry.kind
            && (patch.as_ref().is_none_or(|p| p.encoding_blocked())
                || self.file_viewer_ui.is_dirty(path, cx))
        {
            return;
        }
        let Some((target, oids, file, use_before, parent_oid, local_path, raw_diff)) = ({
            let Some(tab) = self.custom_tabs.find_mut(tab_id) else {
                return;
            };
            let CustomMainTabKind::Diff {
                loading,
                applying_block,
                diff_applicable,
                raw_diff,
                source,
                ..
            } = &mut tab.kind
            else {
                return;
            };
            if *loading || *applying_block || !*diff_applicable {
                return;
            }
            let DiffTabSource::LocalCompare {
                target,
                oids,
                file,
                use_before,
                parent_oid,
                local_path,
                ..
            } = source.as_ref()
            else {
                return;
            };
            let Some(raw) = raw_diff.clone() else {
                return;
            };
            *applying_block = true;
            Some((
                target.clone(),
                oids.clone(),
                file.clone(),
                *use_before,
                parent_oid.clone(),
                local_path.clone(),
                raw,
            ))
        }) else {
            return;
        };
        cx.notify();

        let root = target.root.clone();
        let write_path = local_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    diff_apply::apply_diff_block_to_local_file(
                        &root,
                        &write_path,
                        &raw_diff,
                        block_index,
                        append,
                    )
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(outcome) => {
                        if let Some(tab) = view.custom_tabs.find_mut(tab_id)
                            && let CustomMainTabKind::Diff { undo_stack, .. } = &mut tab.kind
                        {
                            let cacheable = outcome
                                .previous_bytes
                                .as_ref()
                                .is_none_or(|b| b.len() <= MAX_LOCAL_DIFF_UNDO_BYTES);
                            if cacheable {
                                undo_stack.push(outcome);
                                while undo_stack.len() > MAX_LOCAL_DIFF_UNDO_STEPS
                                    || (undo_stack
                                        .iter()
                                        .map(|e| e.previous_bytes.as_ref().map_or(0, Vec::len))
                                        .sum::<usize>()
                                        > MAX_LOCAL_DIFF_UNDO_TOTAL_BYTES
                                        && undo_stack.len() > 1)
                                {
                                    undo_stack.remove(0);
                                }
                            }
                        }
                        view.notice = Some(if append {
                            tr_format!(ChangeAppendedLeftBlock, local_path = local_path.display())
                        } else {
                            tr_format!(ChangeAppliedLeftBlock, local_path = local_path.display())
                        });
                        // Reload diff seamlessly (keep current scroll & content while recomputing)
                        view.load_local_compare_tab_async(
                            tab_id, target, oids, file, use_before, parent_oid, cx,
                        );
                        view.dispatch(Action::RefreshActive, cx);
                    }
                    Err(err) => {
                        if let Some(tab) = view.custom_tabs.find_mut(tab_id)
                            && let CustomMainTabKind::Diff { applying_block, .. } = &mut tab.kind
                        {
                            *applying_block = false;
                        }
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Undo the most recent single-block local write performed in a "Compare with Local" tab.
    pub(super) fn undo_custom_diff_block(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let Some((target, oids, file, use_before, parent_oid, local_path, snapshot)) = ({
            let Some(tab) = self.custom_tabs.find_mut(tab_id) else {
                return;
            };
            let CustomMainTabKind::Diff {
                loading,
                applying_block,
                undo_stack,
                source,
                ..
            } = &mut tab.kind
            else {
                return;
            };
            if *loading || *applying_block {
                return;
            }
            let DiffTabSource::LocalCompare {
                target,
                oids,
                file,
                use_before,
                parent_oid,
                local_path,
                ..
            } = source.as_ref()
            else {
                return;
            };
            let Some(prev) = undo_stack.pop() else {
                return;
            };
            *applying_block = true;
            Some((
                target.clone(),
                oids.clone(),
                file.clone(),
                *use_before,
                parent_oid.clone(),
                local_path.clone(),
                prev,
            ))
        }) else {
            return;
        };
        cx.notify();

        let root = target.root.clone();
        let write_path = local_path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    diff_apply::restore_local_file_bytes(&root, &write_path, &snapshot)
                        .map_err(|err| (err, snapshot))
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                match res {
                    Ok(()) => {
                        view.notice = Some(tr_format!(
                            ChangeUndidBlockApply,
                            local_path = local_path.display()
                        ));
                        view.load_local_compare_tab_async(
                            tab_id, target, oids, file, use_before, parent_oid, cx,
                        );
                        view.dispatch(Action::RefreshActive, cx);
                    }
                    Err((err, snapshot)) => {
                        if let Some(tab) = view.custom_tabs.find_mut(tab_id)
                            && let CustomMainTabKind::Diff {
                                applying_block,
                                undo_stack,
                                ..
                            } = &mut tab.kind
                        {
                            *applying_block = false;
                            undo_stack.push(snapshot);
                        }
                        view.notice = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_repo_version_tab(
        &mut self,
        target: WorktreeTarget,
        oid: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.open_version_tab(target, oid, path, None, cx);
    }

    pub(super) fn open_version_tab(
        &mut self,
        target: WorktreeTarget,
        oid: String,
        path: PathBuf,
        blob: Option<(String, githalo::commit_tree::Kind)>,
        cx: &mut Context<Self>,
    ) {
        let short = short_hash(&oid).to_owned();
        // Display strings may collapse distinct non-UTF8 paths. Only reuse an exact match.
        if let Some(existing) = self.custom_tabs.tabs.iter().find(|t| {
            matches!(&t.kind, CustomMainTabKind::RepoVersion {
                target: worktree, path: file, oid: revision, snapshot, ..
            } if worktree == &target && file == &path && revision == &oid && snapshot.is_some() == blob.is_some())
        }) {
            let id = existing.id;
            self.deactivate_other_main_panes(cx);
            self.custom_tabs.activate_document(id);
            cx.notify();
            return;
        }
        let name = file_name(&path);
        let id = self.custom_tabs.alloc_id();
        let key = format!("rev:{id}");
        let image = !matches!(blob, Some((_, githalo::commit_tree::Kind::Link)))
            && githalo::image_diff::supported(&path);
        let snapshot = blob.clone().map(std::sync::Arc::new);
        let token = snapshot.as_ref().map(std::sync::Arc::downgrade);
        let tab = CustomMainTab {
            id,
            key,
            title: format!("{name} @{short}"),
            tooltip: format!("{} @ {}", path.display(), short),
            kind: CustomMainTabKind::RepoVersion {
                snapshot,
                target: target.clone(),
                path: path.clone(),
                oid: oid.clone(),
                short_oid: short,
                loading: !image,
                error: None,
                content: image.then_some(ProjectFileContent::Image),
                editor: None,
            },
        };
        self.custom_tabs.push_tab(tab);
        self.deactivate_other_main_panes(cx);
        self.custom_tabs.activate_document(id);
        cx.notify();
        if image {
            return;
        }

        cx.spawn(async move |this, cx| {
            let root = target.root.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let data = if let (Some((id, _)), Some(token)) = (blob, token) {
                        githalo::commit_tree::read_file(&root, &id, || token.strong_count() != 0)
                    } else {
                        history::file_content_at_revision(&root, &oid, &path)
                    }?;
                    let prepared = match &data {
                        ProjectFileContent::Text { content, .. } => {
                            Some(PreparedDocument::new(&path, content))
                        }
                        _ => None,
                    };
                    Ok::<_, String>((data, prepared))
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some(tab) = view.custom_tabs.find_mut(tab_id_of(id))
                    && let CustomMainTabKind::RepoVersion {
                        loading,
                        error,
                        path,
                        editor,
                        content,
                        ..
                    } = &mut tab.kind
                {
                    *loading = false;
                    match result {
                        Ok((data, prepared)) => {
                            *editor = prepared.map(|doc| {
                                cx.new(|cx| {
                                    CodeEditor::from_prepared(path.clone(), doc, 1, None, true, cx)
                                })
                            });
                            *error = None;
                            *content = Some(data);
                        }
                        Err(e) => {
                            *error = Some(e);
                            *content = None;
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -------------------------------------------------------------------------
    // Rendering custom main tabs in the workspace tab bar & content pane
    // -------------------------------------------------------------------------

    pub(super) fn close_custom_tab(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.custom_tabs.active_id == Some(id);
        self.custom_tabs.close(id);
        // A clicked close control disappears on the next frame. Keep keyboard
        // shortcuts attached to the remaining document or history view.
        self.focus.focus(window, cx);
        if active {
            self.main_tabs.reveal();
            self.expect_navigation_paint(cx);
            self.restore_snapshot_tab(cx);
        }
        cx.notify();
    }

    pub(super) fn render_custom_main_tab_strip(
        &self,
        active: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.custom_tabs
            .tabs
            .iter()
            .map(|tab| {
                let is_active = active && self.custom_tabs.active_id == Some(tab.id);
                let tab_id = tab.id;
                let path = match &tab.kind {
                    CustomMainTabKind::Diff { path, .. }
                    | CustomMainTabKind::RepoVersion { path, .. } => path,
                };
                let element = workspace_tab(
                    ("custom-main-tab", tab_id as usize),
                    tab.tooltip.clone(),
                    is_active,
                )
                .pr(px(3.))
                .tooltip(tooltip(tab.tooltip.clone()))
                .child(file_type_icon(path))
                .child(
                    elide(tab.title.clone())
                        .text_ellipsis_middle()
                        .max_w(px(190.)),
                )
                .child(
                    workspace_tab_close(
                        ("close-custom-tab", tab_id as usize),
                        tr!(CHANGE_CLOSE_TAB),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        cx.stop_propagation();
                        view.close_custom_tab(tab_id, window, cx);
                    })),
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.deactivate_other_main_panes(cx);
                    view.focus.focus(window, cx);
                    view.custom_tabs.activate_document(tab_id);
                    view.expect_navigation_paint(cx);
                    view.restore_snapshot_tab(cx);
                    cx.notify();
                }));
                self.main_tabs.tab(
                    is_active.then_some(super::history::Tab::Custom(tab_id)),
                    element,
                )
            })
            .collect()
    }

    pub(super) fn render_active_custom_tab(
        &self,
        tab: &CustomMainTab,
        cx: &mut Context<Self>,
    ) -> Div {
        let tab_id = tab.id;
        match &tab.kind {
            CustomMainTabKind::Diff {
                path,
                left_label,
                right_label,
                badge,
                loading,
                applying_block,
                error,
                empty_notice,
                ignored_ws_empty,
                diff_applicable,
                local_file_exists,
                full_context,
                patch,
                scroll,
                undo_stack,
                source,
                images,
                ..
            } => {
                let diff_count = patch.as_ref().map_or(0, |p| {
                    if self.diff_side_by_side {
                        p.diff_blocks.len()
                    } else {
                        p.unified_block_rows.len()
                    }
                });
                let diff_count_label = (diff_count > 0).then(|| tr_format!(DiffCount, diff_count));

                let undo_count = undo_stack.len();
                let local_actions = match source.as_ref() {
                    DiffTabSource::LocalCompare {
                        target,
                        local_path,
                        left_oid,
                        ..
                    } => Some((
                        target.clone(),
                        local_path.clone(),
                        left_oid.clone(),
                        *local_file_exists,
                    )),
                    DiffTabSource::CommitFile { .. } => None,
                };
                let can_full_context = if images.is_some() {
                    *full_context
                } else {
                    match source.as_ref() {
                        DiffTabSource::LocalCompare { .. } => true,
                        DiffTabSource::CommitFile { contiguous, .. } => *contiguous,
                    }
                };
                let can_apply_blocks = images.is_none()
                    && local_actions.is_some()
                    && patch.as_ref().is_some_and(|p| !p.encoding_blocked())
                    && *diff_applicable
                    && !self.diff_ignore_whitespace;
                let writable = self.daily_can_write();
                let refresh_enabled = !*loading && !*applying_block;
                let undo_enabled = undo_count > 0 && writable && refresh_enabled;

                let toolbar = div()
                    .h(px(38.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .px(px(9.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(
                        command_button("custom-diff-prev", "↑", false, diff_count > 0)
                            .when(images.is_some(), |button| button.hidden())
                            .h(px(23.))
                            .px(px(6.))
                            .tooltip(tooltip(tr!(COMMON_PREVIOUS_DIFFERENCE).to_owned()))
                            .when(diff_count > 0, |btn| {
                                btn.on_click(cx.listener(move |view, _, _, cx| {
                                    view.jump_custom_diff_block(tab_id, -1, cx);
                                }))
                            }),
                    )
                    .child(
                        command_button("custom-diff-next", "↓", false, diff_count > 0)
                            .when(images.is_some(), |button| button.hidden())
                            .h(px(23.))
                            .px(px(6.))
                            .tooltip(tooltip(tr!(COMMON_NEXT_DIFFERENCE).to_owned()))
                            .when(diff_count > 0, |btn| {
                                btn.on_click(cx.listener(move |view, _, _, cx| {
                                    view.jump_custom_diff_block(tab_id, 1, cx);
                                }))
                            }),
                    )
                    .child(pill(
                        badge.clone(),
                        theme().brand_bg,
                        theme().brand_border,
                        theme().brand_text,
                    ))
                    .child(
                        elide(path.display().to_string())
                            .text_ellipsis_middle()
                            .flex_1()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .children(diff_count_label.map(|lbl| {
                        div()
                            .flex_shrink_0()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(theme().card))
                            .border_1()
                            .border_color(rgb(theme().border))
                            .text_size(px(11.))
                            .text_color(rgb(theme().muted))
                            .child(lbl)
                    }))
                    .when(undo_count > 0, |bar| {
                        let undo_label = tr_format!(CommonUndo, undo_count);
                        bar.child(
                            command_button("custom-diff-undo", undo_label, false, undo_enabled)
                                .h(px(23.))
                                .tooltip(tooltip(
                                    tr!(CHANGE_UNDO_LAST_APPLIED_DIFF_BLOCK_LOCAL_FILE).to_owned(),
                                ))
                                .when(undo_enabled, |btn| {
                                    btn.on_click(cx.listener(move |view, _, _, cx| {
                                        view.undo_custom_diff_block(tab_id, cx);
                                    }))
                                }),
                        )
                    })
                    .child(
                        command_button(
                            "custom-diff-refresh",
                            tr!(CHANGE_REFRESH),
                            false,
                            refresh_enabled,
                        )
                        .h(px(23.))
                        .when(refresh_enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, _, cx| {
                                view.refresh_custom_diff_tab(tab_id, cx);
                            }))
                        }),
                    )
                    .when_some(local_actions, |bar, (target, local_p, left_oid, exists)| {
                        let edit_p = local_p.clone();
                        let restore_t = target.clone();
                        let restore_oid = left_oid.clone();
                        let restore_file = ChangedFile {
                            path: local_p,
                            status: "M".to_owned(),
                            previous_path: None,
                        };
                        let writable = self.daily_can_write();
                        bar.when(exists, |b| {
                            b.child(
                                command_button(
                                    "custom-diff-edit-local",
                                    tr!(CHANGE_EDIT_LOCAL),
                                    false,
                                    true,
                                )
                                .h(px(23.))
                                .on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.custom_tabs.active_id = None;
                                        view.open_project_file_tab(
                                            edit_p.clone(),
                                            true,
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                        })
                        .when_some(restore_oid, |b, oid| {
                            b.child(
                                command_button(
                                    "custom-diff-restore-rev",
                                    tr!(CHANGE_GET_VERSION),
                                    false,
                                    writable,
                                )
                                .h(px(23.))
                                .when(writable, |btn| {
                                    btn.on_click(cx.listener(move |view, _, window, cx| {
                                        view.open_get_from_revision_dialog(
                                            restore_t.clone(),
                                            oid.clone(),
                                            vec![restore_file.clone()],
                                            window,
                                            cx,
                                        );
                                    }))
                                }),
                            )
                        })
                    })
                    .when(images.is_none(), |bar| {
                        bar.children(self.encoding_button(EncodingTarget::Tab(tab_id), true, cx))
                            .child(self.diff_whitespace_controls("custom-diff-ws", true, cx))
                            .child(self.diff_context_toggle(
                                "custom-diff-context",
                                super::history::context::Mode::history(
                                    *full_context,
                                    patch.as_deref(),
                                    Some(tab_id),
                                ),
                                can_full_context,
                                None,
                                move |view, next, cx| {
                                    view.set_custom_diff_full_context(tab_id, next, cx);
                                },
                                cx,
                            ))
                            .child(
                                command_button(
                                    "custom-diff-toggle-mode",
                                    if self.diff_side_by_side {
                                        tr!(CHANGE_SIDE_SIDE)
                                    } else {
                                        tr!(COMMON_UNIFIED_CHANGE)
                                    },
                                    false,
                                    true,
                                )
                                .h(px(23.))
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.set_diff_side_by_side(!view.diff_side_by_side, cx);
                                    },
                                )),
                            )
                    })
                    .child(
                        icon_button(
                            "custom-diff-fullscreen",
                            Icon::Maximize,
                            tr!(COMMON_FULLSCREEN_FULL_FILE_DIFF),
                        )
                        .size(px(23.))
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.enter_fullscreen_diff(
                                    FullscreenDiffSource::CustomTab(tab_id),
                                    can_full_context,
                                    None,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                    .child(
                        icon_button("custom-diff-close-btn", Icon::Close, tr!(CHANGE_CLOSE_TAB))
                            .size(px(23.))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.close_custom_tab(tab_id, window, cx);
                            })),
                    );

                let body = if let Some(request) = images {
                    self.image_preview(request, false, cx)
                } else {
                    self.render_custom_diff_body(
                        tab_id,
                        "custom-tab-diff-list",
                        *loading,
                        error,
                        empty_notice,
                        *ignored_ws_empty,
                        patch,
                        *full_context,
                        can_full_context,
                        can_apply_blocks,
                        *applying_block,
                        writable,
                        left_label,
                        right_label,
                        scroll,
                        cx,
                    )
                };

                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(toolbar)
                    .child(body)
            }
            CustomMainTabKind::RepoVersion {
                snapshot,
                target,
                path,
                oid,
                short_oid,
                loading,
                error,
                content,
                editor,
            } => {
                let cmp_t = target.clone();
                let cmp_oid = oid.clone();
                let cmp_file = ChangedFile {
                    path: path.clone(),
                    status: "M".to_owned(),
                    previous_path: None,
                };
                let get_t = target.clone();
                let get_oid = oid.clone();
                let get_file = cmp_file.clone();
                let has_copy_text = matches!(content, Some(ProjectFileContent::Text { .. }));
                let truncated_note = match content {
                    Some(ProjectFileContent::Text {
                        truncated: true,
                        total_bytes,
                        ..
                    }) => Some(tr_format!(
                        ChangeLargeFileShowingFirst2Mib,
                        value = format_bytes(*total_bytes)
                    )),
                    _ => None,
                };
                let writable = self.daily_can_write();

                let toolbar = div()
                    .h(px(38.))
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .px(px(10.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(pill(
                        tr_format!(ChangeReadOnly, short_oid),
                        theme().accent_bg,
                        theme().accent_border,
                        theme().link,
                    ))
                    .child(
                        elide(path.display().to_string())
                            .flex_1()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .children(
                        truncated_note.map(|n| {
                            pill(n, theme().warn_bg, theme().warn_border, theme().warning)
                        }),
                    )
                    .when(snapshot.is_none(), |bar| {
                        bar.child(
                            command_button(
                                "repo-ver-compare-local",
                                tr!(COMMON_COMPARE_LOCAL),
                                false,
                                true,
                            )
                            .h(px(23.))
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.open_local_compare_tab(
                                        cmp_t.clone(),
                                        vec![cmp_oid.clone()],
                                        cmp_file.clone(),
                                        false,
                                        None,
                                        cx,
                                    );
                                },
                            )),
                        )
                        .child(
                            command_button(
                                "repo-ver-get",
                                tr!(CHANGE_GET_REVISION_ACTION_DETAIL),
                                false,
                                writable,
                            )
                            .h(px(23.))
                            .when(writable, |btn| {
                                btn.on_click(cx.listener(move |view, _, window, cx| {
                                    view.open_get_from_revision_dialog(
                                        get_t.clone(),
                                        get_oid.clone(),
                                        vec![get_file.clone()],
                                        window,
                                        cx,
                                    );
                                }))
                            }),
                        )
                    })
                    .when(
                        snapshot.as_ref().is_some_and(|s| {
                            matches!(
                                s.1,
                                githalo::commit_tree::Kind::File
                                    | githalo::commit_tree::Kind::Executable
                            ) && self.active_worktree() == Some(target)
                                && self.accepts_snapshot(oid)
                        }),
                        |bar| {
                            bar.child(
                                icon_button(
                                    "snapshot-actions",
                                    Icon::More,
                                    tr!(SNAPSHOT_FILE_ACTIONS),
                                )
                                .size(px(23.))
                                .on_click(cx.listener(
                                    move |view, event: &gpui::ClickEvent, window, cx| {
                                        view.open_snapshot_tab_menu(
                                            tab_id,
                                            event.position(),
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                        },
                    )
                    .when(has_copy_text, |bar| {
                        bar.child(
                            command_button("repo-ver-copy", tr!(CHANGE_COPY_ALL), false, true)
                                .h(px(23.))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if let Some(tab) =
                                        view.custom_tabs.tabs.iter().find(|t| t.id == tab_id)
                                        && let CustomMainTabKind::RepoVersion {
                                            content: Some(ProjectFileContent::Text { content, .. }),
                                            ..
                                        } = &tab.kind
                                    {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            content.clone(),
                                        ));
                                        view.notice =
                                            Some(tr!(CHANGE_COPIED_REVISION_CONTENT).to_owned());
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        icon_button("repo-ver-close", Icon::Close, tr!(CHANGE_CLOSE_TAB))
                            .size(px(23.))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.close_custom_tab(tab_id, window, cx);
                            })),
                    );

                let body: AnyElement = if *loading {
                    if snapshot.is_some()
                        && let Some((source, editor)) =
                            self.custom_tabs.previous_snapshot_editor(target, oid)
                    {
                        super::file_viewer::previous_file_preview(source, editor)
                    } else {
                        empty(tr!(CHANGE_LOADING_REPOSITORY_VERSION_ACTION)).into_any_element()
                    }
                } else if let Some(err) = error {
                    empty(err.clone()).into_any_element()
                } else if let Some(ed) = editor {
                    div()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(ed.clone())
                        .into_any_element()
                } else if let Some(ProjectFileContent::Image) = content {
                    use githalo::image_diff::{Side, Version};
                    let (tools, body) = self.file_image_preview(
                        target,
                        Side {
                            version: Version::Commit(oid.clone()),
                            path: path.clone(),
                        },
                        0,
                        cx,
                    );
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(
                            tools
                                .flex_none()
                                .h(px(34.))
                                .px(px(10.))
                                .border_b_1()
                                .border_color(rgb(theme().border)),
                        )
                        .child(body)
                        .into_any_element()
                } else if let Some(ProjectFileContent::Binary { total_bytes }) = content {
                    empty(tr_format!(
                        ChangeBinarySnapshotTextPreviewUnavailable,
                        value = format_bytes(*total_bytes)
                    ))
                    .into_any_element()
                } else {
                    empty(tr!(CHANGE_CANNOT_DISPLAY_SNAPSHOT)).into_any_element()
                };

                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(toolbar)
                    .child(body)
            }
        }
    }

    fn jump_custom_diff_block(&mut self, tab_id: u64, delta: isize, cx: &mut Context<Self>) {
        let side_by_side = self.diff_side_by_side;
        if let Some(tab) = self.custom_tabs.find_mut(tab_id)
            && let CustomMainTabKind::Diff {
                patch: Some(patch),
                diff_block_idx,
                scroll,
                ..
            } = &mut tab.kind
        {
            let count = if side_by_side {
                patch.diff_blocks.len()
            } else {
                patch.unified_block_rows.len()
            };
            if count == 0 {
                return;
            }
            let next = if delta < 0 {
                if *diff_block_idx == 0 {
                    count - 1
                } else {
                    (*diff_block_idx - 1).min(count - 1)
                }
            } else {
                (*diff_block_idx + 1) % count
            };
            *diff_block_idx = next;
            let visible_row = if side_by_side {
                patch
                    .visible_diff_blocks
                    .get(next)
                    .map(|b| b.start_row)
                    .unwrap_or_else(|| {
                        let raw = patch.diff_blocks[next].start_row;
                        patch.visible_split_rows.binary_search(&raw).unwrap_or(raw)
                    })
            } else {
                patch.unified_block_rows[next]
            };
            scroll.scroll_to_item(visible_row, ScrollStrategy::Center);
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_custom_diff_body(
        &self,
        tab_id: u64,
        list_id: &'static str,
        loading: bool,
        error: &Option<String>,
        empty_notice: &Option<String>,
        ignored_ws_empty: bool,
        patch: &Option<Rc<ParsedPatch>>,
        full_context: bool,
        can_full_context: bool,
        can_apply_blocks: bool,
        applying_block: bool,
        writable: bool,
        left_label: &str,
        right_label: &str,
        scroll: &UniformListScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if loading && patch.is_none() {
            empty(tr!(CHANGE_COMPUTING_DIFF_ACTION)).into_any_element()
        } else if let Some(err) = error {
            empty(err.clone()).into_any_element()
        } else if let Some(parsed) = patch.clone() {
            let on_expand_omitted: Option<ExpandOmittedFn> = (!full_context).then(|| {
                let weak = cx.entity().downgrade();
                Rc::new(
                    move |line: usize, window: &mut Window, app: &mut gpui::App| {
                        let _ = weak.update(app, |view, cx| {
                            view.enter_fullscreen_diff(
                                FullscreenDiffSource::CustomTab(tab_id),
                                can_full_context,
                                Some(line),
                                window,
                                cx,
                            );
                        });
                    },
                ) as ExpandOmittedFn
            });
            let actions = if can_apply_blocks {
                let weak = cx.entity().downgrade();
                let on_apply = Rc::new(
                    move |block_idx: usize,
                          append: bool,
                          _window: &mut Window,
                          cx: &mut gpui::App| {
                        let _ = weak.update(cx, |view, cx| {
                            view.apply_custom_diff_block(tab_id, block_idx, append, cx);
                        });
                    },
                );
                Some(DiffBlockActions {
                    id_prefix: "local-cmp-blk",
                    disabled: !writable || applying_block,
                    left_to_right: Some(on_apply),
                    left_icon: Icon::DiffApplyRight,
                    left_tone: DiffActionTone::ApplyToLocal,
                    left_tooltip: local_compare_apply_tooltip,
                    right_to_left: None,
                    right_icon: Icon::DiffApplyLeft,
                    right_tone: DiffActionTone::Stage,
                    right_tooltip: empty_diff_tooltip,
                })
            } else {
                None
            };
            parsed.sync_layout(scroll, self.diff_side_by_side, true);
            parsed.with_file_summary(cx, |cx| {
                let mut host = self.diff_selection_host(cx);
                if !full_context && !loading && can_full_context && !can_apply_blocks {
                    host.context = Some(super::history::context::Target::new(
                        cx,
                        Some(tab_id),
                        scroll,
                        self.diff_side_by_side,
                    ));
                }
                render_patch_view_with_options(
                    list_id,
                    parsed.clone(),
                    self.diff_side_by_side,
                    scroll,
                    left_label,
                    right_label,
                    actions,
                    on_expand_omitted,
                    Some(host),
                )
            })
        } else if loading {
            empty(tr!(CHANGE_COMPUTING_DIFF_ACTION)).into_any_element()
        } else if ignored_ws_empty && self.diff_ignore_whitespace {
            let empty_id = if list_id.starts_with("fullscreen") {
                "fs-custom-diff-ws-empty"
            } else {
                "custom-diff-ws-empty"
            };
            self.diff_ignored_whitespace_empty(empty_id, cx)
        } else {
            empty(
                empty_notice
                    .clone()
                    .unwrap_or_else(|| tr!(CHANGE_NO_DIFFERENCES).to_owned()),
            )
            .into_any_element()
        }
    }

    pub(super) fn render_fullscreen_custom_diff(
        &self,
        tab_id: u64,
        viewport_width: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(tab) = self.custom_tabs.find(tab_id) else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(theme().panel))
                .child(
                    self.fullscreen_header_shell(cx).child(
                        self.fullscreen_drag_region()
                            .child(elide(tr!(CHANGE_FILE_DIFF)).flex_1().min_w_0()),
                    ),
                )
                .child(empty(tr!(CHANGE_DIFF_TAB_CLOSED)));
        };
        let CustomMainTabKind::Diff {
            path,
            left_label,
            right_label,
            badge,
            loading,
            applying_block,
            error,
            empty_notice,
            ignored_ws_empty,
            diff_applicable,
            local_file_exists,
            full_context,
            patch,
            scroll,
            undo_stack,
            source,
            images,
            ..
        } = &tab.kind
        else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .bg(rgb(theme().panel))
                .child(
                    self.fullscreen_header_shell(cx).child(
                        self.fullscreen_drag_region()
                            .child(elide(tr!(CHANGE_FILE_DIFF)).flex_1().min_w_0()),
                    ),
                )
                .child(empty(tr!(CHANGE_UNSUPPORTED_TAB_KIND)));
        };
        let diff_count = patch.as_ref().map_or(0, |p| {
            if self.diff_side_by_side {
                p.diff_blocks.len()
            } else {
                p.unified_block_rows.len()
            }
        });
        let diff_count_label = (diff_count > 0).then(|| tr_format!(DiffCount, diff_count));
        let undo_count = undo_stack.len();
        let local_actions = match source.as_ref() {
            DiffTabSource::LocalCompare {
                target,
                local_path,
                left_oid,
                ..
            } => Some((
                target.clone(),
                local_path.clone(),
                left_oid.clone(),
                *local_file_exists,
            )),
            DiffTabSource::CommitFile { .. } => None,
        };
        let can_full_context = match source.as_ref() {
            DiffTabSource::LocalCompare { .. } => true,
            DiffTabSource::CommitFile { contiguous, .. } => *contiguous,
        };
        let can_apply_blocks = images.is_none()
            && local_actions.is_some()
            && *diff_applicable
            && patch.as_ref().is_some_and(|p| !p.encoding_blocked());
        let writable = self.daily_can_write();
        let refresh_enabled = !*loading && !*applying_block;
        let undo_enabled = undo_count > 0 && writable && refresh_enabled;

        let header = self
            .fullscreen_header_shell(cx)
            .child(
                command_button("fs-custom-diff-prev", "↑", false, diff_count > 0)
                    .when(images.is_some(), |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .tooltip(tooltip(tr!(COMMON_PREVIOUS_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(move |view, _, _, cx| {
                            view.jump_custom_diff_block(tab_id, -1, cx);
                        }))
                    }),
            )
            .child(
                command_button("fs-custom-diff-next", "↓", false, diff_count > 0)
                    .when(images.is_some(), |button| button.hidden())
                    .h(px(23.))
                    .px(px(6.))
                    .tooltip(tooltip(tr!(COMMON_NEXT_DIFFERENCE).to_owned()))
                    .when(diff_count > 0, |btn| {
                        btn.on_click(cx.listener(move |view, _, _, cx| {
                            view.jump_custom_diff_block(tab_id, 1, cx);
                        }))
                    }),
            )
            .child(
                self.fullscreen_drag_region()
                    .child(pill(
                        badge.clone(),
                        theme().brand_bg,
                        theme().brand_border,
                        theme().brand_text,
                    ))
                    .child(
                        elide(path.display().to_string())
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM),
                    )
                    .when(*loading, |bar| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(rgb(theme().subtle))
                                .child(tr!(COMMON_LOADING_ACTION)),
                        )
                    })
                    .when_some(diff_count_label, |bar, lbl| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .text_size(px(11.5))
                                .text_color(rgb(theme().muted))
                                .child(lbl),
                        )
                    }),
            )
            .when(undo_count > 0, |bar| {
                let undo_label = tr_format!(CommonUndo, undo_count);
                bar.child(
                    command_button("fs-custom-diff-undo", undo_label, false, undo_enabled)
                        .h(px(23.))
                        .tooltip(tooltip(
                            tr!(CHANGE_UNDO_LAST_APPLIED_DIFF_BLOCK_LOCAL_FILE).to_owned(),
                        ))
                        .when(undo_enabled, |btn| {
                            btn.on_click(cx.listener(move |view, _, _, cx| {
                                view.undo_custom_diff_block(tab_id, cx);
                            }))
                        }),
                )
            })
            .child(
                command_button(
                    "fs-custom-diff-refresh",
                    tr!(CHANGE_REFRESH),
                    false,
                    refresh_enabled,
                )
                .h(px(23.))
                .when(refresh_enabled, |btn| {
                    btn.on_click(cx.listener(move |view, _, _, cx| {
                        view.refresh_custom_diff_tab(tab_id, cx);
                    }))
                }),
            )
            .when_some(local_actions, |bar, (target, local_p, left_oid, exists)| {
                let edit_p = local_p.clone();
                let restore_t = target.clone();
                let restore_oid = left_oid.clone();
                let restore_file = ChangedFile {
                    path: local_p,
                    status: "M".to_owned(),
                    previous_path: None,
                };
                bar.when(exists, |b| {
                    b.child(
                        command_button(
                            "fs-custom-diff-edit-local",
                            tr!(CHANGE_EDIT_LOCAL),
                            false,
                            true,
                        )
                        .h(px(23.))
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                // Opening an editor is explicit navigation, not Back.
                                view.discard_comparison(cx);
                                view.exit_fullscreen_diff(window, cx);
                                view.custom_tabs.active_id = None;
                                view.open_project_file_tab(edit_p.clone(), true, window, cx);
                            },
                        )),
                    )
                })
                .when_some(restore_oid, |b, oid| {
                    b.child(
                        command_button(
                            "fs-custom-diff-restore-rev",
                            tr!(CHANGE_GET_VERSION),
                            false,
                            writable,
                        )
                        .h(px(23.))
                        .when(writable, |btn| {
                            btn.on_click(cx.listener(move |view, _, window, cx| {
                                view.open_get_from_revision_dialog(
                                    restore_t.clone(),
                                    oid.clone(),
                                    vec![restore_file.clone()],
                                    window,
                                    cx,
                                );
                            }))
                        }),
                    )
                })
            })
            .when(images.is_none(), |bar| {
                bar.children(self.encoding_button(EncodingTarget::Tab(tab_id), true, cx))
                    .child(self.diff_whitespace_controls("fs-custom-diff-ws", true, cx))
                    .child(self.diff_context_toggle(
                        "fs-custom-diff-context",
                        super::history::context::Mode::history(
                            *full_context,
                            patch.as_deref(),
                            Some(tab_id),
                        ),
                        can_full_context,
                        None,
                        move |view, next, cx| {
                            view.set_custom_diff_full_context(tab_id, next, cx);
                        },
                        cx,
                    ))
                    .child(self.diff_mode_toggle("fs-custom-diff-mode", cx))
            });

        let body = if let Some(request) = images {
            self.image_preview(request, false, cx)
        } else {
            self.render_custom_diff_body(
                tab_id,
                "fullscreen-custom-tab-diff-list",
                *loading,
                error,
                empty_notice,
                *ignored_ws_empty,
                patch,
                *full_context,
                can_full_context,
                can_apply_blocks,
                *applying_block,
                writable,
                left_label,
                right_label,
                scroll,
                cx,
            )
        };

        let body = if self
            .comparison_sidebar
            .as_ref()
            .is_some_and(|sidebar| sidebar.tab_id == tab_id)
        {
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .child(self.render_comparison_sidebar(tab_id, viewport_width, cx))
                .child(body)
                .into_any_element()
        } else {
            body
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme().panel))
            .on_mouse_move(cx.listener(Self::move_column_resize))
            .child(header)
            .child(body)
    }

    // -------------------------------------------------------------------------
    // Dialogs: Extract Selected Changes, Drop Selected Changes,
    // Get from Revision, Create Patch
    // -------------------------------------------------------------------------

    pub(super) fn open_extract_changes_dialog(
        &mut self,
        target: WorktreeTarget,
        commit_oid: String,
        files: Vec<ChangedFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let default_msg = self
            .workspace
            .commits
            .iter()
            .find(|c| c.oid == commit_oid)
            .map(|c| {
                if let Some(body) = self.workspace.selected_commit_bodies.get(&commit_oid)
                    && !body.is_empty()
                {
                    format!("{}\n\n{body}", c.subject)
                } else {
                    c.subject.clone()
                }
            })
            .unwrap_or_default();
        let message_input = cx.new(|cx| {
            TextField::new(
                msg::CHANGE_COMMIT_MESSAGE_EXTRACTED_CHANGES_ACTION,
                default_msg,
                true,
                cx,
            )
        });
        let focus = message_input.focus_handle(cx);
        self.open_confirmation(
            Dialog::ExtractSelectedChanges(ExtractChangesDialog {
                target,
                commit_oid,
                files,
                message_input,
                error: None,
            }),
            window,
            cx,
        );
        focus.focus(window, cx);
    }

    pub(super) fn extract_changes_dialog(
        &self,
        form: &ExtractChangesDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let short = short_hash(&form.commit_oid);
        let file_preview = form
            .files
            .iter()
            .take(5)
            .map(|f| f.path.display().to_string())
            .collect::<Vec<_>>()
            .join(tr!(LIST_SEPARATOR));
        let more = form.files.len().saturating_sub(5);
        let files_line = if more > 0 {
            tr_format!(ChangeMoreFilesTotal, file_preview, count = form.files.len())
        } else {
            file_preview
        };
        let enabled = self.daily_can_write();
        div()
            .key_context("GroupNameDialog")
            .flex()
            .flex_col()
            .gap(px(10.))
            .on_action(cx.listener(|view, _: &Confirm, window, cx| {
                view.submit_extract_changes(window, cx);
            }))
            .child(dialog_heading(tr!(
                CHANGE_EXTRACT_SELECTED_CHANGES_SEPARATE_COMMIT
            )))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme().muted))
                    .child(tr_format!(
                        ChangeExtractSelectedChangesIntoNewCommitRight,
                        short
                    )),
            )
            .child(
                div()
                    .px(px(9.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .bg(rgb(theme().card))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .text_size(px(12.))
                    .text_color(rgb(theme().text))
                    .child(files_line),
            )
            .child(div().h(px(92.)).child(form.message_input.clone()))
            .children(form.error.clone().map(|e| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme().error))
                    .child(e)
            }))
            .child(self.review_buttons(
                "confirm-extract-changes",
                tr!(CHANGE_EXTRACT_COMMIT),
                enabled,
                Self::submit_extract_changes,
                cx,
            ))
    }

    fn submit_extract_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_wt = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::ExtractSelectedChanges(form))) = &mut self.overlay else {
            return;
        };
        if active_wt.as_ref() != Some(&form.target) || form.message_input.read(cx).is_composing() {
            return;
        }
        let msg = form.message_input.read(cx).text().trim().to_owned();
        if msg.is_empty() {
            form.error = Some(tr!(CHANGE_PLEASE_ENTER_COMMIT_MESSAGE).into());
            cx.notify();
            return;
        }
        let target = form.target.clone();
        let commit_oid = form.commit_oid.clone();
        let files = form.files.clone();
        self.close_overlay(window, cx);
        self.dispatch_repo_op(
            RepoOpAction::ExtractSelectedChanges {
                target,
                commit_oid,
                files,
                new_message: msg,
            },
            cx,
        );
    }

    pub(super) fn open_drop_changes_dialog(
        &mut self,
        target: WorktreeTarget,
        commit_oid: String,
        files: Vec<ChangedFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_head = self
            .workspace
            .daily
            .changes
            .as_ref()
            .and_then(|s| s.head.oid.as_deref())
            == Some(commit_oid.as_str());
        self.open_confirmation(
            Dialog::DropSelectedChanges(DropChangesDialog {
                target,
                commit_oid,
                files,
                is_head,
            }),
            window,
            cx,
        );
    }

    pub(super) fn drop_changes_dialog(
        &self,
        form: &DropChangesDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let short = short_hash(&form.commit_oid);
        let files_text = form
            .files
            .iter()
            .take(6)
            .map(|f| format!("• {}", f.path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        let more = form.files.len().saturating_sub(6);
        let enabled = self.daily_can_write();

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(CHANGE_DROP_SELECTED_CHANGES)))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme().text))
                    .child(tr_format!(
                        ChangeRemoveFromCommit,
                        short,
                        count = form.files.len()
                    )),
            )
            .child(
                div()
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(5.))
                    .bg(rgb(theme().card))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .text_size(px(12.))
                    .child(if more > 0 {
                        format!("{files_text}\n… (+{more})")
                    } else {
                        files_text
                    }),
            )
            .child(
                div()
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(5.))
                    .bg(rgb(theme().warn_bg))
                    .border_1()
                    .border_color(rgb(theme().warn_border))
                    .text_size(px(11.5))
                    .text_color(rgb(theme().warning))
                    .child(if form.is_head {
                        tr!(CHANGE_REWRITES_HEAD_RESTORES_AFFECTED_FILES_BE_CAREFUL)
                    } else {
                        tr!(CHANGE_REWRITES_HISTORY_REPLAYS_LATER_COMMITS_VIA_REBASE)
                    }),
            )
            .child(self.review_buttons(
                "confirm-drop-changes",
                tr!(CHANGE_DROP_CHANGES),
                enabled,
                Self::submit_drop_changes,
                cx,
            ))
    }

    fn submit_drop_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_wt = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::DropSelectedChanges(form))) = &self.overlay else {
            return;
        };
        if active_wt.as_ref() != Some(&form.target) {
            return;
        }
        let target = form.target.clone();
        let commit_oid = form.commit_oid.clone();
        let files = form.files.clone();
        self.close_overlay(window, cx);
        self.dispatch_repo_op(
            RepoOpAction::DropSelectedChanges {
                target,
                commit_oid,
                files,
            },
            cx,
        );
    }

    pub(super) fn open_get_from_revision_dialog(
        &mut self,
        target: WorktreeTarget,
        oid: String,
        files: Vec<ChangedFile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local_dirty = self.workspace.daily.changes.as_ref().is_some_and(|snap| {
            files.iter().any(|f| {
                snap.staged.iter().any(|s| s.path == f.path)
                    || snap.unstaged.iter().any(|u| u.path == f.path)
            })
        });
        self.open_confirmation(
            Dialog::GetFromRevision(GetFromRevisionDialog {
                target,
                oid,
                files,
                local_dirty,
            }),
            window,
            cx,
        );
    }

    pub(super) fn get_from_revision_dialog(
        &self,
        form: &GetFromRevisionDialog,
        cx: &mut Context<Self>,
    ) -> Div {
        let short = short_hash(&form.oid);
        let files_text = form
            .files
            .iter()
            .take(6)
            .map(|f| format!("• {}", f.path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        let more = form.files.len().saturating_sub(6);
        let enabled = self.daily_can_write();

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(dialog_heading(tr!(COMMON_GET_REVISION)))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(theme().text))
                    .child(tr_format!(
                        ChangeRestoreRevision,
                        short,
                        count = form.files.len()
                    )),
            )
            .child(
                div()
                    .px(px(9.))
                    .py(px(7.))
                    .rounded(px(5.))
                    .bg(rgb(theme().card))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .text_size(px(12.))
                    .child(if more > 0 {
                        format!("{files_text}\n… (+{more})")
                    } else {
                        files_text
                    }),
            )
            .when(form.local_dirty, |col| {
                col.child(
                    div()
                        .px(px(9.))
                        .py(px(7.))
                        .rounded(px(5.))
                        .bg(rgb(theme().warn_bg))
                        .border_1()
                        .border_color(rgb(theme().warn_border))
                        .text_size(px(11.5))
                        .text_color(rgb(theme().warning))
                        .child(tr!(CHANGE_OVERWRITE_WARNING)),
                )
            })
            .child(self.review_buttons(
                "confirm-get-from-revision",
                tr!(CHANGE_GET_REVISION),
                enabled,
                Self::submit_get_from_revision,
                cx,
            ))
    }

    fn submit_get_from_revision(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.daily_can_write() {
            return;
        }
        let active_wt = self.active_worktree().cloned();
        let Some(Overlay::Dialog(Dialog::GetFromRevision(form))) = &self.overlay else {
            return;
        };
        if active_wt.as_ref() != Some(&form.target) {
            return;
        }
        let target = form.target.clone();
        let oid = form.oid.clone();
        let files = form.files.clone();
        self.close_overlay(window, cx);
        self.dispatch_repo_op(
            RepoOpAction::GetFilesFromRevision { target, oid, files },
            cx,
        );
    }

    pub(super) fn open_create_patch_dialog(
        &mut self,
        target: WorktreeTarget,
        oids: Vec<String>,
        files: Vec<ChangedFile>,
        explicit_parent: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let short = oids.first().map(|o| short_hash(o)).unwrap_or("patch");
        let stem = if files.len() == 1 {
            files[0]
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("changes")
                .to_owned()
        } else {
            format!("{}-files", files.len())
        };
        let default_filename = format!("{stem}-{short}.patch");

        let request = Rc::new(());
        self.open_confirmation(
            Dialog::CreatePatch(CreatePatchDialog {
                request: request.clone(),
                target: target.clone(),
                files: files.clone(),
                default_filename,
                loading: true,
                patch_text: None,
                error: None,
                saved_notice: None,
            }),
            window,
            cx,
        );

        cx.spawn(async move |this, cx| {
            let root = target.root.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    history::build_files_patch(
                        &root,
                        &oids,
                        &files,
                        false,
                        explicit_parent.as_deref(),
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some(Overlay::Dialog(Dialog::CreatePatch(dialog))) = &mut view.overlay
                    && Rc::ptr_eq(&request, &dialog.request)
                {
                    dialog.loading = false;
                    match result {
                        Ok(text) if text.bytes.is_empty() => {
                            dialog.error = Some(tr!(CHANGE_NO_PATCH_DIFF_GENERATED).to_owned());
                        }
                        Ok(text) => {
                            dialog.patch_text = Some(text.into());
                            dialog.error = None;
                        }
                        Err(e) => {
                            dialog.error = Some(e);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn create_patch_dialog(
        &self,
        form: &CreatePatchDialog,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> Div {
        let preview_h = (viewport_height * 0.45).clamp(px(180.), px(360.));
        let stats = form.patch_text.as_ref().map(|text| {
            let lines = text.lines;
            let bytes = format_bytes(text.bytes.len() as u64);
            tr_format!(
                ChangePatchStatistics,
                count = form.files.len(),
                lines,
                bytes
            )
        });
        let has_patch = form.patch_text.is_some();
        let can_copy = form.patch_text.as_ref().is_some_and(|text| text.can_copy);

        let preview: AnyElement = if form.loading {
            div()
                .h(preview_h)
                .child(empty(tr!(CHANGE_GENERATING_PATCH_ACTION)))
                .into_any_element()
        } else if let Some(err) = &form.error {
            div()
                .h(preview_h)
                .child(empty(err.clone()))
                .into_any_element()
        } else if let Some(text) = &form.patch_text {
            let snippet = text.preview.clone();
            div()
                .id("create-patch-preview")
                .h(preview_h)
                .overflow_y_scroll()
                .rounded(px(6.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(theme().border))
                .p(px(8.))
                .font_family(crate::ui::history::mono_font())
                .text_size(px(11.5))
                .line_height(px(17.))
                .text_color(rgb(theme().text))
                .child(snippet)
                .into_any_element()
        } else {
            div()
                .h(preview_h)
                .child(empty(tr!(CHANGE_NO_PATCH_CONTENT)))
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dialog_heading(tr!(CHANGE_CREATE_PATCH)))
                    .children(
                        stats.map(|s| {
                            pill(s, theme().accent_bg, theme().accent_border, theme().link)
                        }),
                    ),
            )
            .child(preview)
            .when(has_patch && !can_copy, |panel| {
                panel.child(
                    elide(tr!(DIFF_PATCH_SAVE_ORIGINAL))
                        .text_color(rgb(theme().muted))
                        .text_size(px(12.)),
                )
            })
            .children(form.saved_notice.clone().map(|msg| {
                div()
                    .text_size(px(12.))
                    .text_color(rgb(theme().success))
                    .child(msg)
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        text_button("close-create-patch", tr!(COMMON_CLOSE), false).on_click(
                            cx.listener(|view, _, window, cx| view.close_overlay(window, cx)),
                        ),
                    )
                    .child(
                        command_button(
                            "copy-create-patch",
                            tr!(CHANGE_COPY_CLIPBOARD),
                            false,
                            can_copy,
                        )
                        .when(can_copy, |btn| {
                            btn.on_click(cx.listener(|view, _, _, cx| {
                                if let Some(Overlay::Dialog(Dialog::CreatePatch(d))) =
                                    &mut view.overlay
                                    && let Some(data) = &d.patch_text
                                    && data.can_copy
                                    && let Ok(text) = String::from_utf8(data.bytes.clone())
                                {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                    d.saved_notice =
                                        Some(tr!(CHANGE_COPIED_PATCH_CLIPBOARD).to_owned());
                                    cx.notify();
                                }
                            }))
                        }),
                    )
                    .child(
                        command_button(
                            "save-create-patch",
                            tr!(CHANGE_SAVE_FILE_ACTION),
                            true,
                            has_patch,
                        )
                        .when(has_patch, |btn| {
                            btn.on_click(cx.listener(|view, _, _, cx| {
                                view.save_patch_to_disk(cx);
                            }))
                        }),
                    ),
            )
    }

    fn save_patch_to_disk(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::CreatePatch(dialog))) = &self.overlay else {
            return;
        };
        let Some(patch_text) = dialog.patch_text.clone() else {
            return;
        };
        let dir = dialog.target.root.clone();
        let suggested = dialog.default_filename.clone();
        if self.path_prompt_open {
            return;
        }
        self.path_prompt_open = true;
        let prompt = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let result = prompt.await;
            let _ = this.update(cx, |view, _| {
                view.path_prompt_open = false;
                view.suppress_activation_reload(std::time::Duration::from_millis(1500));
            });
            let Ok(Ok(Some(dest))) = result else {
                return;
            };
            let dest_write = dest.clone();
            let write_res = cx
                .background_executor()
                .spawn(async move { std::fs::write(&dest_write, &patch_text.bytes) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match write_res {
                    Ok(()) => {
                        let msg = tr_format!(ChangeSavedPatch, dest = dest.display());
                        if let Some(Overlay::Dialog(Dialog::CreatePatch(d))) = &mut view.overlay {
                            d.saved_notice = Some(msg.clone());
                        }
                        view.notice = Some(msg);
                    }
                    Err(e) => {
                        let msg = tr_format!(CommonFailedWritePatchFile, e);
                        if let Some(Overlay::Dialog(Dialog::CreatePatch(d))) = &mut view.overlay {
                            d.error = Some(msg);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // -------------------------------------------------------------------------
    // Keyboard shortcuts for selected changed file (Cmd+D / Cmd+Down)
    // -------------------------------------------------------------------------

    pub(super) fn trigger_selected_change_show_diff(&mut self, cx: &mut Context<Self>) {
        if self.workspace.panel == Panel::ProjectFiles {
            return;
        }
        if self.workspace.selected_file.is_some() {
            self.custom_tabs.active_id = None;
            self.commit_diff_expanded = true;
            cx.notify();
        } else if let Some(first) = self.workspace.changes.first() {
            let p = first.path.clone();
            self.custom_tabs.active_id = None;
            self.dispatch(Action::SelectFile(p), cx);
            self.commit_diff_expanded = true;
            cx.notify();
        }
    }

    pub(super) fn trigger_selected_change_edit_source(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.panel == Panel::ProjectFiles {
            if let Some(path) = self.workspace.active_project_file.clone() {
                self.open_project_file_tab(path, true, window, cx);
            }
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        let Some(path) = self.workspace.selected_file.clone() else {
            return;
        };
        let request = self.workspace.patch_request();
        cx.spawn_in(window, async move |weak, cx| {
            let absolute = target.root.join(&path);
            let exists = cx
                .background_executor()
                .spawn(async move { absolute.is_file() })
                .await;
            let _ = cx.update(|window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.active_worktree() != Some(&target)
                        || view.workspace.patch_request() != request
                    {
                        return;
                    }
                    if exists {
                        view.custom_tabs.active_id = None;
                        view.open_project_file_tab(path, true, window, cx);
                    } else {
                        view.notice =
                            Some(tr!(CHANGE_FILE_DOES_NOT_EXIST_LOCAL_WORKING_TREE).to_owned());
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
}

#[inline]
fn tab_id_of(id: u64) -> u64 {
    id
}

#[cfg(test)]
mod snapshot_tab_tests {
    use super::*;
    use githalo::worktree::WorktreeId;

    fn tab(id: u64, target: &WorktreeTarget) -> CustomMainTab {
        CustomMainTab {
            id,
            key: format!("rev:{id}"),
            title: "README.md".into(),
            tooltip: String::new(),
            kind: CustomMainTabKind::RepoVersion {
                snapshot: Some(std::sync::Arc::new((
                    "b".repeat(40),
                    githalo::commit_tree::Kind::File,
                ))),
                target: target.clone(),
                path: "README.md".into(),
                oid: "123456789a".into(),
                short_oid: "12345678".into(),
                loading: true,
                error: None,
                content: None,
                editor: None,
            },
        }
    }

    fn worktree() -> WorktreeTarget {
        WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: "repo".into(),
            path_revision: 1,
        }
    }

    #[test]
    fn only_tree_files_from_the_exact_worktree_and_commit_share_navigation() {
        let mut target = worktree();
        let mut file = tab(1, &target);
        let commit = "123456789a";
        assert_eq!(
            file.snapshot_path(&target, commit),
            Some(Path::new("README.md"))
        );
        assert!(file.snapshot_path(&target, "123456789b").is_none());
        target.path_revision += 1;
        assert!(file.snapshot_path(&target, commit).is_none());
        if let CustomMainTabKind::RepoVersion { snapshot, .. } = &mut file.kind {
            *snapshot = None;
        }
        assert!(file.snapshot_path(&worktree(), commit).is_none());
    }

    #[test]
    fn fullscreen_file_browsing_round_trip_never_replaces_or_evicts_documents() {
        let mut tabs = CustomTabsUi::default();
        let target = worktree();
        for _ in 0..MAX_CUSTOM_TABS {
            let id = tabs.alloc_id();
            tabs.push_tab(tab(id, &target));
        }
        tabs.activate_document(3);
        let before: Vec<_> = tabs.tabs.iter().map(|t| t.id).collect();
        let mut last = None;
        for _ in 0..2 {
            for _ in 0..=MAX_CUSTOM_TABS {
                let id = tabs.alloc_id();
                let mut preview = tab(id, &target);
                preview.key = tabs.active().unwrap().key.clone();
                tabs.show_comparison(preview);
                assert_eq!(tabs.displayed().unwrap().id, id);
                assert_eq!(tabs.active().unwrap().id, 3);
                if let Some(prev) = last {
                    assert!(tabs.find_mut(prev).is_none());
                }
                last = Some(id);
            }
            tabs.finish_comparison();
            assert!(tabs.find_mut(last.unwrap()).is_none());
            assert_eq!(tabs.displayed().unwrap().id, 3);
            assert!(tabs.tabs.iter().map(|t| t.id).eq(before.iter().copied()));
        }
        tabs.clear();
        assert!(tabs.displayed().is_none());
    }

    #[test]
    fn fullscreen_before_first_document_returns_to_no_document() {
        let mut tabs = CustomTabsUi::default();
        let id = tabs.alloc_id();
        tabs.show_comparison(tab(id, &worktree()));
        assert!(tabs.active().is_none());
        assert_eq!(tabs.displayed().unwrap().id, id);
        tabs.finish_comparison();
        assert!(tabs.displayed().is_none());
        assert!(tabs.tabs.is_empty());
    }

    #[test]
    fn closing_background_snapshot_does_not_switch_tabs_and_cancels_its_read() {
        let mut tabs = CustomTabsUi::default();
        for id in 1..=3 {
            tabs.push_tab(tab(id, &worktree()));
        }
        tabs.activate_document(2);
        let CustomMainTabKind::RepoVersion {
            snapshot: Some(token),
            ..
        } = &tabs.tabs[0].kind
        else {
            unreachable!()
        };
        let read = std::sync::Arc::downgrade(token);
        tabs.close(1);
        assert!(read.upgrade().is_none());
        assert_eq!(tabs.active_id, Some(2));
        tabs.close(2);
        assert_eq!(tabs.active_id, Some(3));
        tabs.close(3);
        assert!(tabs.active().is_none());
    }
}
