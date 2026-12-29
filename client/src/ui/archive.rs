//! The picker is a separate view. Typing, scrolling or checking rows does not
//! re-render the commit graph or the diff behind it.
mod job;
mod render;
mod selection;

use super::{
    DesktopView,
    components::*,
    daily::{CheckState, check_indicator, tri_check_indicator},
    file_icons::{file_type_icon, folder_type_icon},
    overlay::{Dialog, Overlay, dialog_heading},
    scrollbar::ListScrollbar,
    text_field::{self, TextField},
};
use githalo::{
    archive::{self, Change, Format, Manifest, Progress, Request, Scope},
    history::compare_tree::{CompareFileRow, CompareFileTree},
    i18n::msg,
    tr, tr_format,
    worktree::WorktreeTarget,
};
use gpui::{
    App, ClipboardItem, Context, Div, Entity, Focusable, FontWeight, Pixels, Role, ScrollStrategy,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, rgb, uniform_list,
};
use selection::{Bulk, List};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub(super) use job::Job;
pub(super) struct Form {
    pub(super) picker: Entity<Picker>,
    target: WorktreeTarget,
    // Move the original dialog, including the navigator, cache and scroll handles.
    pub(super) origin: Option<Dialog>,
    focus: Option<gpui::FocusHandle>,
}

struct Pending(Arc<AtomicBool>);
impl Drop for Pending {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Page {
    changes: bool,
    reversed: bool,
    expanded: bool,
    jump_after_filter: bool,
    grouped: bool,
    default_name: String,
    name: Entity<TextField>,
    filter: Entity<TextField>,
    list: Option<List>,
    pending: Option<Pending>,
    error: Option<String>,
    scroll: UniformListScrollHandle,
    scrollbar: ListScrollbar,
}

pub(super) struct Picker {
    owner: WeakEntity<DesktopView>,
    target: WorktreeTarget,
    repo: String,
    preview: Arc<[githalo::history::ChangedFile]>,
    subject: String,
    labels: Option<(String, String)>,
    base: Option<String>,
    tip: String,
    page: Page,
    saved: Vec<Page>,
    format: Format,
    folder: bool,
    save_error: Option<String>,
    prompting: bool,
    existing: Option<PathBuf>,
}

fn short(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}

impl Page {
    fn new(
        changes: bool,
        reversed: bool,
        repo: &str,
        base: Option<&str>,
        tip: &str,
        cx: &mut Context<Picker>,
    ) -> Self {
        let repo = if archive::valid_name(repo) && repo.len() < 96 {
            repo
        } else {
            "GitHalo"
        };
        let stem = match (changes, base) {
            (true, Some(a)) => format!("{repo}-{}-{}", short(a), short(tip)),
            (true, None) => format!("{repo}-{}-changes", short(tip)),
            _ => format!("{repo}-{}", short(tip)),
        };
        let name = cx.new(|cx| {
            TextField::new(msg::ARCHIVE_NAME, stem.clone(), false, cx).with_char_limit(160)
        });
        let filter = cx.new(|cx| TextField::search(msg::ARCHIVE_FILTER, cx).with_char_limit(256));
        cx.subscribe(&name, |v, _, _: &text_field::Changed, cx| {
            v.save_error = None;
            v.existing = None;
            cx.notify();
        })
        .detach();
        cx.subscribe(&filter, |v, f, _: &text_field::Changed, cx| {
            if v.page.filter == f {
                v.load(true, cx);
            }
        })
        .detach();
        Self {
            changes,
            reversed,
            jump_after_filter: false,
            default_name: stem,
            expanded: changes,
            grouped: !changes,
            name,
            filter,
            list: None,
            pending: None,
            error: None,
            scroll: UniformListScrollHandle::new(),
            scrollbar: Default::default(),
        }
    }

    fn update_name(&mut self, cx: &mut Context<Picker>) {
        let Some(list) = &self.list else { return };
        let partial = list.selection.count < list.manifest.selectable;
        let stem = self.default_name.trim_end_matches("-selected");
        let name = if partial {
            format!("{stem}-selected")
        } else {
            stem.to_string()
        };
        if self.default_name != name && self.name.read(cx).text() == self.default_name {
            self.name
                .update(cx, |field, cx| field.restore_text(name.clone(), cx));
        }
        self.default_name = name;
    }
}

impl Picker {
    fn ends(&self, reversed: bool) -> (Option<&str>, &str) {
        if reversed && let Some(a) = self.base.as_deref() {
            (Some(&self.tip), a)
        } else {
            (self.base.as_deref(), &self.tip)
        }
    }
    fn switch(&mut self, changes: bool, reversed: bool, cx: &mut Context<Self>) {
        if (changes, reversed) == (self.page.changes, self.page.reversed) || self.prompting {
            return;
        }
        self.existing = None;
        self.save_error = None;
        self.page.pending = None;
        let next = if let Some(i) = self
            .saved
            .iter()
            .position(|p| p.changes == changes && p.reversed == reversed)
        {
            self.saved.swap_remove(i)
        } else {
            let (base, tip) = self.ends(reversed);
            Page::new(changes, reversed, &self.repo, base, tip, cx)
        };
        self.saved.push(std::mem::replace(&mut self.page, next));
        self.load(false, cx);
        cx.notify();
    }
    fn ticket(&mut self, cx: &mut Context<Self>) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.page.pending = Some(Pending(cancel.clone()));
        self.page.error = None;
        self.save_error = None;
        self.existing = None;
        cx.notify();
        cancel
    }
    fn load(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let query = self.page.filter.read(cx).text().trim().to_owned();
        if let Some(list) = &self.page.list {
            if query == list.query {
                self.page.pending = None;
                cx.notify();
                return;
            }
        } else if !self.page.expanded && !self.page.changes {
            return;
        }
        let cancel = self.ticket(cx);
        let root = self.target.root.clone();
        let (base, tip) = self.ends(self.page.reversed);
        let (base, tip) = (base.map(str::to_owned), tip.to_owned());
        let (changes, grouped) = (self.page.changes, self.page.grouped);
        let saved = self
            .page
            .list
            .as_ref()
            .map(|l| (l.manifest.clone(), l.selection.marks.clone()));
        cx.spawn(async move |weak, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(95))
                    .await;
            }
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let token = cancel.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let (manifest, marks) = match saved {
                        Some((m, marks)) => (m, Some(marks)),
                        None => {
                            let scope = if changes {
                                base.as_deref().map_or(Scope::Commit, Scope::Between)
                            } else {
                                Scope::Snapshot
                            };
                            (
                                Arc::new(archive::manifest(&root, &tip, scope, &token)?),
                                None,
                            )
                        }
                    };
                    Ok::<_, String>(List::build(manifest, marks, query, grouped, &token))
                })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                v.page.pending = None;
                match result {
                    Ok(Some(list)) => {
                        v.page.scroll = UniformListScrollHandle::new();
                        if std::mem::take(&mut v.page.jump_after_filter) {
                            v.page
                                .scroll
                                .scroll_to_item(list.tree.len(), ScrollStrategy::Top);
                        }
                        v.page.list = Some(list);
                    }
                    Ok(None) => return,
                    Err(e) => v.page.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn bulk(&mut self, action: Bulk, cx: &mut Context<Self>) {
        if self.page.pending.is_some() {
            return;
        }
        let Some(list) = &self.page.list else { return };
        let index = list.index.clone();
        let marks = list.selection.marks.clone();
        let cancel = self.ticket(cx);
        cx.spawn(async move |weak, cx| {
            let selected = cx
                .background_executor()
                .spawn(async move { index.apply(marks, action) })
                .await;
            let _ = weak.update(cx, |v, cx| {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                v.page.pending = None;
                if let Some(list) = &mut v.page.list {
                    list.selection = selected;
                }
                v.page.update_name(cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn toggle(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.page.pending.is_some() {
            return;
        }
        if let Some(list) = &mut self.page.list {
            list.toggle(id);
            self.save_error = None;
            self.existing = None;
            self.page.update_name(cx);
            cx.notify();
        }
    }
    fn expand(&mut self, cx: &mut Context<Self>) {
        self.page.expanded = !self.page.expanded;
        if self.page.expanded && self.page.list.is_none() {
            self.load(false, cx);
        }
        if !self.page.expanded && !self.page.changes && self.page.list.is_none() {
            self.page.error = None;
            self.page.pending = None;
        }
        cx.notify();
    }
    fn ready(&self, cx: &App) -> bool {
        !self.prompting
            && self.page.pending.is_none()
            && self.page.error.is_none()
            && archive::valid_name(self.page.name.read(cx).text())
            && self
                .page
                .list
                .as_ref()
                .map_or(!self.page.changes, |l| l.selection.count > 0)
    }
    fn request(&self) -> Request {
        let (_, oid) = self.ends(self.page.reversed);
        Request {
            oid: oid.to_string(),
            format: self.format,
            folder: self.folder,
            subset: self
                .page
                .list
                .as_ref()
                .map(|l| (l.manifest.clone(), l.selection.marks.clone())),
        }
    }
    fn close(&self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.prompting {
            let _ = self.owner.update(cx, |v, cx| v.close_overlay(w, cx));
        }
    }
}

pub(super) enum Source {
    Commit {
        tip: String,
        subject: String,
    },
    Comparison {
        base: Option<String>,
        tip: String,
        labels: Option<(String, String)>,
        files: Arc<[githalo::history::ChangedFile]>,
    },
}

impl DesktopView {
    pub(super) fn open_archive(
        &mut self,
        target: WorktreeTarget,
        source: Source,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_worktree() != Some(&target) || self.path_prompt_open {
            return;
        }
        if self.archive_job.as_ref().is_some_and(Job::running) {
            return;
        }
        self.archive_job = None;
        let (base, tip, subject, labels, changes, preview) = match source {
            Source::Commit { tip, subject } => (None, tip, subject, None, false, Arc::from([])),
            Source::Comparison {
                base,
                tip,
                labels,
                files,
            } => (base, tip, String::new(), labels, true, files),
        };
        let repo = target
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let owner = cx.weak_entity();
        let picker = cx.new(|cx: &mut Context<Picker>| {
            cx.on_release(|picker, cx| {
                // Dropping hundreds of thousands of file names can take longer
                // than a frame. Only Send data leaves the UI thread.
                let lists = std::iter::once(&mut picker.page)
                    .chain(&mut picker.saved)
                    .filter_map(|page| page.list.take())
                    .collect::<Vec<_>>();
                if !lists.is_empty() {
                    cx.background_executor()
                        .spawn(async move { drop(lists) })
                        .detach();
                }
            })
            .detach();
            let page = Page::new(changes, false, &repo, base.as_deref(), &tip, cx);
            Picker {
                owner,
                target,
                repo,
                base,
                tip,
                subject,
                labels,
                preview,
                page,
                saved: vec![],
                format: Format::Zip,
                folder: true,
                save_error: None,
                prompting: false,
                existing: None,
            }
        });
        self.show_archive(picker, w, cx);
    }
    fn show_archive(&mut self, picker: Entity<Picker>, w: &mut Window, cx: &mut Context<Self>) {
        let focus = self.comparison_file_focus();
        let origin = match &self.overlay {
            Some(Overlay::Dialog(Dialog::CompareRevisions(_) | Dialog::BranchCompare(_))) => {
                let Some(Overlay::Dialog(dialog)) = self.overlay.take() else {
                    unreachable!()
                };
                Some(dialog)
            }
            _ => None,
        };
        self.close_popup_menu(cx);
        if origin.is_none() {
            self.remember_focus(w, cx);
        }
        self.overlay_focus.focus(w, cx);
        let target = picker.read(cx).target.clone();
        self.overlay = Some(Overlay::Dialog(Dialog::Archive(Box::new(Form {
            target,
            focus,
            picker: picker.clone(),
            origin,
        }))));
        picker.update(cx, |v, cx| v.load(false, cx));
        cx.notify();
    }

    pub(super) fn restore_archive_origin(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Overlay::Dialog(Dialog::Archive(form))) = &mut self.overlay else {
            return false;
        };
        if self.path_prompt_open {
            return true;
        }
        if let Some(origin) = form.origin.take()
            && self.workspace.active_target() == Some(&form.target)
        {
            let focus = form
                .focus
                .take()
                .unwrap_or_else(|| self.overlay_focus.clone());
            self.overlay = Some(Overlay::Dialog(origin));
            focus.focus(w, cx);
            cx.notify();
            return true;
        }
        false
    }
    pub(super) fn escape_archive(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Overlay::Dialog(Dialog::Archive(form))) = &self.overlay else {
            return false;
        };
        let p = form.picker.read(cx);
        if p.existing.is_some() {
            form.picker.update(cx, |p, cx| {
                p.existing = None;
                cx.notify();
            });
            return true;
        }
        if !p.page.filter.read(cx).text().is_empty() && p.page.filter.focus_handle(cx).is_focused(w)
        {
            p.page.filter.clone().update(cx, |f, cx| f.reset(cx));
            return true;
        }
        false
    }
}
