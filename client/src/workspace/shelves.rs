use super::runtime::ReadKey;
use crate::tr;
use crate::tr_format;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};

use super::{Event, Panel, Workspace, browse_cache::Recent, daily::Effect, runtime::LatestRead};
use crate::{
    shelf::{self, ShelfEntry, ShelfFile, ShelfSnapshot, UnshelveOutcome},
    worktree::WorktreeTarget,
};

#[derive(Clone, Debug)]
pub enum ShelfAction {
    Reload,
    SelectEntry {
        snapshot: Arc<ShelfSnapshot>,
        entry: ShelfEntry,
    },
    SelectFile {
        entry: ShelfEntry,
        file: ShelfFile,
    },
    CloseDiff,
    Shelve {
        target: WorktreeTarget,
        name: String,
        paths: Vec<PathBuf>,
        keep_local: bool,
    },
    UnshelveFiles {
        snapshot: Arc<ShelfSnapshot>,
        entry: ShelfEntry,
        paths: Vec<PathBuf>,
        keep_entry: bool,
    },
    Unshelve {
        snapshot: Arc<ShelfSnapshot>,
        entry: ShelfEntry,
        keep_entry: bool,
    },
    Delete {
        snapshot: Arc<ShelfSnapshot>,
        entry: ShelfEntry,
    },
}

#[derive(Default)]
pub struct ShelfState {
    previews: Recent<(String, ShelfFile), Arc<crate::diff_encoding::DiffText>, 12>,
    read: LatestRead,
    pub snapshot: Option<Arc<ShelfSnapshot>>,
    pub selected: Option<ShelfEntry>,
    pub selected_file: Option<ShelfFile>,
    pub diff: Option<Arc<crate::diff_encoding::DiffText>>,
    pub loading: bool,
    pub diff_loading: bool,
    pub error: Option<String>,
    list_request: u64,
    diff_request: u64,
}

impl ShelfState {
    pub fn preview_request(&self) -> u64 {
        self.diff_request
    }
    pub(super) fn suspend_reads(&mut self) {
        self.read.cancel();
        self.diff_request = 0;
        self.diff_loading = false;
    }
}

pub(super) enum ShelfEvent {
    List(u64, Result<ShelfSnapshot, String>),
    Diff(u64, Result<crate::diff_encoding::DiffText, String>),
}

fn event(e: ShelfEvent) -> Event {
    Event::Shelf(Box::new(e))
}

impl Workspace {
    pub(super) fn load_shelves(&mut self) {
        let Some(target) = self
            .current_target()
            .filter(|target| !self.writing(target.id))
        else {
            return;
        };
        let request = self.next_id();
        self.shelves.list_request = request;
        self.latest_shelves_request
            .store(request, Ordering::Relaxed);
        self.shelves.loading = true;
        let latest = self.latest_shelves_request.clone();
        let pool = if self.panel == Panel::Stash {
            &self.runtime.detail
        } else {
            &self.runtime.prefetch
        };
        pool.read_latest(
            ReadKey::Shelves,
            latest,
            request,
            move |error| event(ShelfEvent::List(request, Err(error))),
            move || event(ShelfEvent::List(request, shelf::list_shelves(&target))),
        );
    }

    fn current_shelf_snapshot(&self, snapshot: &Arc<ShelfSnapshot>) -> bool {
        self.panel == Panel::Stash
            && self.current_target().as_ref() == Some(snapshot.worktree())
            && self
                .shelves
                .snapshot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, snapshot))
    }

    fn close_shelf_diff(&mut self) {
        self.shelves.read.cancel();
        self.shelves.diff_request = self.next_id();
        self.shelves.diff_loading = false;
        self.shelves.selected_file = None;
        self.shelves.diff = None;
    }

    fn open_shelf_file(&mut self, entry: ShelfEntry, file: ShelfFile) {
        let Some(target) = self.current_target() else {
            return;
        };
        if self.panel != Panel::Stash
            || self.shelves.selected.as_ref() != Some(&entry)
            || !entry.files.contains(&file)
        {
            return;
        }
        if self.shelves.selected_file.as_ref() != Some(&file) {
            self.shelves.diff = self
                .shelves
                .previews
                .get(&(entry.id.clone(), file.clone()))
                .cloned();
        }
        self.shelves.diff_request = self.next_id();
        self.shelves.selected_file = Some(file.clone());
        self.shelves.diff_loading = true;
        self.shelves.error = None;
        let request = self.shelves.diff_request;
        let current = self.shelves.read.start();
        self.runtime.detail.replace_read(
            ReadKey::ShelfDiff,
            current,
            move |err| event(ShelfEvent::Diff(request, Err(err))),
            move || {
                event(ShelfEvent::Diff(
                    request,
                    shelf::file_diff(&target, &entry, &file),
                ))
            },
        );
    }

    pub(super) fn dispatch_shelf(&mut self, action: ShelfAction) {
        match action {
            ShelfAction::Reload => self.load_shelves(),
            ShelfAction::CloseDiff => self.close_shelf_diff(),
            ShelfAction::SelectEntry { snapshot, entry } => {
                if self.current_shelf_snapshot(&snapshot)
                    && snapshot.entries().contains(&entry)
                    && self.shelves.selected.as_ref() != Some(&entry)
                {
                    self.close_shelf_diff();
                    self.shelves.selected = Some(entry);
                }
            }
            ShelfAction::SelectFile { entry, file } => self.open_shelf_file(entry, file),
            ShelfAction::Shelve {
                target,
                name,
                paths,
                keep_local,
            } => {
                self.write(target.clone(), move || {
                    let entry = shelf::shelve_files(&target, &name, &paths, keep_local)?;
                    Ok(Effect::Changed(tr_format!(
                        WorkspaceShelvesFilesShelved,
                        count = entry.files.len(),
                        name = entry.name
                    )))
                });
            }
            ShelfAction::Unshelve {
                snapshot,
                entry,
                keep_entry,
            } => self.restore_shelf(snapshot, entry, None, keep_entry),
            ShelfAction::UnshelveFiles {
                snapshot,
                entry,
                paths,
                keep_entry,
            } => self.restore_shelf(snapshot, entry, Some(paths), keep_entry),
            ShelfAction::Delete { snapshot, entry } => {
                if self.shelves.loading || !self.current_shelf_snapshot(&snapshot) {
                    self.daily_error(tr!(
                        WORKSPACE_SHELVES_WORKTREE_OR_SHELF_LIST_CHANGED_REFRESH_TRY_AGAIN
                    ));
                    return;
                }
                let name = entry.name.clone();
                self.write(snapshot.worktree().clone(), move || {
                    shelf::delete_shelf(&snapshot, &entry)?;
                    Ok(Effect::Changed(tr_format!(
                        WorkspaceShelvesDeletedShelfEntry,
                        name
                    )))
                });
            }
        }
    }

    fn restore_shelf(
        &mut self,
        snapshot: Arc<ShelfSnapshot>,
        entry: ShelfEntry,
        paths: Option<Vec<PathBuf>>,
        keep_entry: bool,
    ) {
        if self.shelves.loading || !self.current_shelf_snapshot(&snapshot) {
            self.daily_error(tr!(
                WORKSPACE_SHELVES_WORKTREE_OR_SHELF_LIST_CHANGED_REFRESH_TRY_AGAIN
            ));
            return;
        }
        let name = entry.name.clone();
        self.write(snapshot.worktree().clone(), move || {
            let UnshelveOutcome::Restored { kept } = match paths {
                Some(paths) => shelf::unshelve_files(&snapshot, &entry, &paths, keep_entry)?,
                None => shelf::unshelve(&snapshot, &entry, keep_entry)?,
            };
            let tail = if kept {
                tr!(WORKSPACE_SHELVES_ORIGINAL_ENTRY_KEPT)
            } else {
                tr!(WORKSPACE_SHELVES_REMOVED_SHELF)
            };
            Ok(Effect::Changed(tr_format!(
                WorkspaceShelvesRestoredShelfEntry,
                name,
                tail
            )))
        });
    }

    pub(super) fn apply_shelf(&mut self, event: ShelfEvent) {
        match event {
            ShelfEvent::List(serial, result) if serial == self.shelves.list_request => {
                self.shelves.loading = false;
                self.browse.indicators.current.shelf =
                    result.as_ref().ok().map(|s| s.entries().len());
                self.shelves.previews = Default::default();
                let snapshot = match result {
                    Ok(s) => s,
                    Err(err) => {
                        self.shelves.snapshot = None;
                        self.shelves.selected = None;
                        self.close_shelf_diff();
                        if self.panel == Panel::Stash {
                            self.shelves.error = Some(err);
                        }
                        return;
                    }
                };
                self.shelves.error = None;
                let prev_id = self.shelves.selected.as_ref().map(|e| e.id.clone());
                let selected = prev_id
                    .and_then(|id| snapshot.entries().iter().find(|e| e.id == id))
                    .or_else(|| snapshot.entries().first())
                    .cloned();
                if self.shelves.selected != selected {
                    self.close_shelf_diff();
                    self.shelves.selected = selected;
                }
                self.shelves.snapshot = Some(Arc::new(snapshot));
            }
            ShelfEvent::Diff(serial, result) if serial == self.shelves.diff_request => {
                self.shelves.diff_loading = false;
                match result {
                    Ok(diff) => {
                        if self.shelves.diff.as_deref() != Some(&diff) {
                            self.shelves.diff = Some(diff.into());
                        }
                        if let (Some(entry), Some(file), Some(text)) = (
                            &self.shelves.selected,
                            &self.shelves.selected_file,
                            &self.shelves.diff,
                        ) && text.retained_bytes() <= 256 * 1024
                        {
                            self.shelves
                                .previews
                                .put((entry.id.clone(), file.clone()), text.clone());
                        }
                    }
                    Err(err) => {
                        self.shelves.previews = Default::default();
                        self.shelves.diff = None;
                        self.shelves.error = Some(err);
                    }
                }
            }
            _ => {}
        }
    }
}
