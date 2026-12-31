//! Keep document selection, preview work and permission to write scoped to this dialog.
pub(super) mod export;
mod render;
use super::{
    DesktopView,
    branch_compare::with_vertical_scrollbar,
    components::*,
    file_icons::file_type_icon,
    history::{PatchData, ReadOnlyDiff},
    overlay::{Dialog, Overlay, dialog_heading, menu_item},
    scrollbar::ListScrollbar,
};
pub(super) use export::Export;
use githalo::{
    history::ChangedFile,
    history_ops::patch::{self, Review},
    tr, tr_format,
    workspace::{Commit, RepoOpAction},
    worktree::WorktreeTarget,
};
use gpui::{
    AnyElement, Context, Div, FontWeight, Pixels, Role, ScrollStrategy, UniformListScrollHandle,
    Window, div, prelude::*, px, rgb, uniform_list,
};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Default)]
struct Owner(Arc<AtomicBool>);
impl Drop for Owner {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release)
    }
}
impl Owner {
    fn owns(&self, key: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.0, key)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Selection {
    message: usize,
    file: usize,
}

enum Preview<T> {
    Diff(T),
    Large,
    Binary,
}

impl Selection {
    fn parse(self, r: &Review, tab: u8) -> Preview<PatchData> {
        let file = &r.messages()[self.message].files[self.file];
        if file.added.is_none() {
            return Preview::Binary;
        }
        let Some(diff) = r.diff(self.message, self.file) else {
            return Preview::Large;
        };
        if diff.len() > 512 * 1024
            || diff
                .split(|b| *b == b'\n')
                .enumerate()
                .any(|(i, line)| i >= 10000 || line.len() > 8192)
        {
            return Preview::Large;
        }
        let text = githalo::diff_text::DiffEncoding::Auto.decode(diff);
        let status = if text
            .lines()
            .take(3)
            .any(|l| l.starts_with("new file mode "))
        {
            "A"
        } else if text
            .lines()
            .take(3)
            .any(|l| l.starts_with("deleted file mode "))
        {
            "D"
        } else {
            "M"
        };
        let changed = ChangedFile {
            path: file.path.clone(),
            status: status.into(),
            previous_path: None,
        };
        Preview::Diff(PatchData::parse_preview(&text, &changed, tab))
    }
}
pub(super) struct Import {
    target: WorktreeTarget,
    paths: Arc<[PathBuf]>,
    source: String,
    work: Owner,
    review: Option<Arc<Review>>,
    rows: Arc<[Selection]>,
    selected: usize,
    shown: Option<(Selection, Preview<ReadOnlyDiff>)>,
    pending: Option<gpui::Task<()>>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
    submitted: Option<u64>,
    refreshing: bool,
    dirty: bool,
    checked: bool,
    error: Option<String>,
}
impl Import {
    fn new(target: WorktreeTarget, paths: Arc<[PathBuf]>) -> Self {
        let source = if paths.len() == 1 {
            paths[0]
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            tr_format!(PatchFileOrder, count = paths.len())
        };
        Self {
            target,
            paths,
            source,
            work: Owner::default(),
            review: None,
            rows: Arc::from([]),
            selected: 0,
            shown: None,
            pending: None,
            submitted: None,
            refreshing: false,
            dirty: false,
            scroll: UniformListScrollHandle::new(),
            scrollbar: Default::default(),
            checked: false,
            error: None,
        }
    }

    fn select(&mut self, row: usize, cx: &mut Context<DesktopView>) {
        if self.refreshing {
            return;
        }
        let Some(&at) = self.rows.get(row) else {
            return;
        };
        let Some(review) = self.review.clone() else {
            return;
        };
        if row == self.selected && self.pending.is_some() {
            return;
        }
        self.selected = row;
        self.pending = None;
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
        if self.shown.as_ref().is_some_and(|(key, _)| *key == at) {
            return;
        }
        let work = self.work.0.clone();
        let warm = self.shown.is_some();
        let size = githalo::code_style::tab_size();
        self.pending = Some(cx.spawn(async move |weak, cx| {
            if warm {
                cx.background_executor()
                    .timer(Duration::from_millis(28))
                    .await;
            }
            let preview = cx
                .background_executor()
                .spawn(async move { at.parse(&review, size) })
                .await;
            let _ = weak.update(cx, |v, cx| {
                let Some(Overlay::Dialog(Dialog::ImportPatch(form))) = &mut v.overlay else {
                    return;
                };
                if !form.work.owns(&work) || form.rows.get(form.selected) != Some(&at) {
                    return;
                }
                form.pending = None;
                form.shown = Some((
                    at,
                    match preview {
                        Preview::Diff(data) => Preview::Diff(ReadOnlyDiff::new(data, cx)),
                        Preview::Binary => Preview::Binary,
                        Preview::Large => Preview::Large,
                    },
                ));
                cx.notify()
            });
        }));
    }
}

impl DesktopView {
    pub(super) fn choose_patch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.path_prompt_open {
            return;
        }
        let Some(target) = self.active_worktree().cloned() else {
            return;
        };
        self.path_prompt_open = true;
        let pick = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr!(PATCH_CHOOSE).into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            let result = pick.await;
            let _ = weak.update_in(cx, |v, w, cx| {
                v.path_prompt_open = false;
                v.suppress_activation_reload(Duration::from_millis(1500));
                if v.active_worktree() != Some(&target) || v.overlay.is_some() {
                    return;
                }
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        v.open_patch(target, paths.into(), w, cx)
                    }
                    Ok(Err(e)) => {
                        v.notice = Some(e.to_string());
                        cx.notify()
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    pub(super) fn route_patch_drop(
        &mut self,
        paths: &gpui::ExternalPaths,
        target: Option<WorktreeTarget>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let paths = paths.paths();
        if !paths
            .iter()
            .take(patch::MAX_COMMITS + 1)
            .any(|p| patch::supported(p))
        {
            return false;
        }
        if self.overlay.is_some() || self.path_prompt_open {
            return true;
        }
        if paths.len() > patch::MAX_COMMITS {
            self.notice = Some(tr!(PATCH_TOO_MANY).to_owned());
            cx.notify();
            return true;
        }
        let Some(target) = target.or_else(|| self.active_worktree().cloned()) else {
            self.notice = Some(tr!(PATCH_NO_TARGET).to_owned());
            cx.notify();
            return true;
        };
        self.open_patch(target, Arc::from(paths), w, cx);
        true
    }

    fn open_patch(
        &mut self,
        target: WorktreeTarget,
        paths: Arc<[PathBuf]>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.read_patch(target, paths, None, w, cx);
    }

    fn toggle_patch_text(&mut self, at: Selection, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ImportPatch(f))) = &self.overlay else {
            return;
        };
        if f.submitted.is_some()
            || f.refreshing
            || f.pending.is_some()
            || f.rows.get(f.selected) != Some(&at)
        {
            return;
        }
        self.read_patch(f.target.clone(), f.paths.clone(), Some(at.message), w, cx);
    }

    fn read_patch(
        &mut self,
        target: WorktreeTarget,
        paths: Arc<[PathBuf]>,
        toggle: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self.file_viewer_ui.has_dirty_editors(cx);
        let mut previous = None;
        let mut form = Import::new(target.clone(), paths.clone());
        form.dirty = dirty;
        if let Some(Overlay::Dialog(Dialog::ImportPatch(old))) = &mut self.overlay
            && old.target == target
            && Arc::ptr_eq(&old.paths, &paths)
            && old.review.is_some()
        {
            // Keep the last readable snapshot during revalidation. It cannot
            // authorize a write and navigation is paused until the files agree.
            previous = old.rows.get(old.selected).copied();
            form.review = old.review.take();
            form.shown = old.shown.take();
            form.rows = old.rows.clone();
            form.selected = old.selected;
            form.scroll = old.scroll.clone();
            form.refreshing = true;
        }
        let snapshot = form.review.clone();
        let work = form.work.0.clone();
        self.open_confirmation(Dialog::ImportPatch(Box::new(form)), w, cx);
        cx.spawn(async move |weak, cx| {
            let cancel = work.clone();
            let parsed = cx
                .background_executor()
                .spawn(async move {
                    let review = Arc::new(match snapshot {
                        Some(snapshot) => snapshot.reload(toggle, &cancel)?,
                        None => Review::open(target, paths.to_vec(), &cancel)?,
                    });
                    let rows = review
                        .messages()
                        .iter()
                        .enumerate()
                        .flat_map(|(message, m)| {
                            (0..m.files.len()).map(move |file| Selection { message, file })
                        })
                        .collect::<Vec<_>>();
                    Ok::<_, String>((review, Arc::from(rows)))
                })
                .await;
            let review = weak.update(cx, |v, cx| {
                let Some(Overlay::Dialog(Dialog::ImportPatch(form))) = &mut v.overlay else {
                    return None;
                };
                if !form.work.owns(&work) {
                    return None;
                }
                form.refreshing = false;
                match parsed {
                    Err(e) => {
                        form.review = None;
                        form.rows = Arc::from([]);
                        form.shown = None;
                        form.error = Some(e);
                        cx.notify();
                        None
                    }
                    Ok((r, rows)) => {
                        form.review = Some(r.clone());
                        form.rows = rows;
                        form.shown = None;
                        let index = previous
                            .and_then(|key| {
                                form.rows
                                    .binary_search_by_key(&(key.message, key.file), |i| {
                                        (i.message, i.file)
                                    })
                                    .ok()
                            })
                            .unwrap_or(0);
                        form.select(index, cx);
                        Some(r)
                    }
                }
            });
            let Ok(Some(review)) = review else { return };
            let cancel = work.clone();
            let result = cx
                .background_executor()
                .spawn(async move { review.check(&cancel) })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if let Some(Overlay::Dialog(Dialog::ImportPatch(form))) = &mut v.overlay
                    && form.work.owns(&work)
                {
                    form.checked = result.is_ok();
                    form.error = result.err();
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn move_patch_commit(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ImportPatch(f))) = &mut self.overlay else {
            return;
        };
        let Some(at) = f.rows.get(f.selected) else {
            return;
        };
        let Some(next) = (if forward {
            at.message.checked_add(1)
        } else {
            at.message.checked_sub(1)
        }) else {
            return;
        };
        let row = f.rows.partition_point(|item| item.message < next);
        f.select(row, cx);
    }

    fn patch_blocker(&self, t: &WorktreeTarget, dirty: bool) -> Option<&'static str> {
        let Some(row) = self.workspace.repo(t.id) else {
            return Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
        };
        if &row.target != t && self.active_worktree() != Some(t) {
            return Some(tr!(COMMON_TARGET_CHANGED_SELECT_AGAIN_CURRENT_WORKTREE));
        }
        if self.workspace.writing(t.id) || row.fetching {
            return Some(tr!(PATCH_BUSY));
        }
        if dirty {
            return Some(tr!(PATCH_UNSAVED));
        }
        None
    }
    fn confirm_patch(&mut self, cx: &mut Context<Self>) {
        let Some(Overlay::Dialog(Dialog::ImportPatch(form))) = &self.overlay else {
            return;
        };
        if form.submitted.is_some()
            || !form.checked
            || form.pending.is_some()
            || self
                .patch_blocker(&form.target, self.file_viewer_ui.has_dirty_editors(cx))
                .is_some()
        {
            return;
        }
        let Some(review) = form.review.clone() else {
            return;
        };
        let target = form.target.clone();
        let before = self.workspace.write_serial(&target);
        self.dispatch_repo_op(RepoOpAction::ApplyPatch(review), cx);
        if let Some(Overlay::Dialog(Dialog::ImportPatch(form))) = &mut self.overlay {
            form.checked = false;
            form.submitted = self
                .workspace
                .write_serial(&target)
                .filter(|id| Some(*id) != before);
            if form.submitted.is_none() {
                form.error = Some(
                    self.workspace
                        .daily
                        .error
                        .clone()
                        .unwrap_or_else(|| tr!(PATCH_BUSY).to_owned()),
                );
            }
            cx.notify();
        }
    }
}
