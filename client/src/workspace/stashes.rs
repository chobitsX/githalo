use super::runtime::ReadKey;
use crate::tr;
use crate::tr_format;
use std::sync::{Arc, atomic::Ordering};

use super::{Event, Panel, Workspace, browse_cache::Recent, daily::Effect, runtime::LatestRead};
use crate::stash::{
    self, StashEntry, StashFile, StashRestoreMode, StashRestoreOutcome, StashSaveOptions,
    StashSaveOutcome, StashSnapshot,
};

#[derive(Clone, Debug)]
pub enum StashAction {
    Reload,
    SelectEntry {
        snapshot: Arc<StashSnapshot>,
        entry: StashEntry,
    },
    SelectFile {
        entry: StashEntry,
        file: StashFile,
    },
    CloseDiff,
    SetDiffFullContext(bool),
    Save {
        snapshot: Arc<StashSnapshot>,
        options: StashSaveOptions,
    },
    Restore {
        snapshot: Arc<StashSnapshot>,
        entry: StashEntry,
        mode: StashRestoreMode,
    },
    Drop {
        snapshot: Arc<StashSnapshot>,
        entry: StashEntry,
    },
}

type EntryKey = (String, String);
type FileKey = (EntryKey, StashFile, crate::history::DiffQueryOptions);

fn entry_key(entry: &StashEntry) -> EntryKey {
    (entry.oid.clone(), entry.base_oid.clone())
}

#[derive(Default)]
pub struct StashState {
    // State is discarded on checkout switches. Reflog indices are never cache keys.
    lists: Recent<EntryKey, Arc<Vec<StashFile>>, 8>,
    patches: Recent<FileKey, Arc<crate::diff_encoding::DiffText>, 16>,
    list_read: LatestRead,
    patch_read: LatestRead,
    pending: Option<FileKey>,
    pub snapshot: Option<Arc<StashSnapshot>>,
    pub selected: Option<StashEntry>,
    pub files: Arc<Vec<StashFile>>,
    pub selected_file: Option<StashFile>,
    pub diff: Option<Arc<crate::diff_encoding::DiffText>>,
    pub diff_full_context: bool,
    pub diff_ignore_whitespace: bool,
    pub loading: bool,
    pub files_loading: bool,
    pub diff_loading: bool,
    pub error: Option<String>,
    list_request: u64,
    files_request: u64,
    diff_request: u64,
}

impl StashState {
    pub fn preview_request(&self) -> u64 {
        self.diff_request
    }
    pub(super) fn suspend_reads(&mut self) {
        self.list_read.cancel();
        self.patch_read.cancel();
        self.pending = None;
        self.files_request = 0;
        self.diff_request = 0;
        self.files_loading = false;
        self.diff_loading = false;
    }
}

pub(super) enum StashEvent {
    List(u64, Result<StashSnapshot, String>),
    Files(u64, Result<Vec<StashFile>, String>),
    Diff(u64, Result<crate::diff_encoding::DiffText, String>),
}

impl Workspace {
    pub(super) fn load_stashes(&mut self) {
        let Some(target) = self
            .current_target()
            .filter(|target| !self.writing(target.id))
        else {
            return;
        };
        let request = self.next_id();
        self.stashes.list_request = request;
        self.latest_stashes_request
            .store(request, Ordering::Relaxed);
        self.stashes.loading = true;
        let latest = self.latest_stashes_request.clone();
        let pool = if self.panel == Panel::Stash {
            &self.runtime.detail
        } else {
            &self.runtime.prefetch
        };
        pool.read_latest(
            ReadKey::Stashes,
            latest,
            request,
            move |error| Event::Stash(Box::new(StashEvent::List(request, Err(error)))),
            move || {
                Event::Stash(Box::new(StashEvent::List(
                    request,
                    stash::read_stashes(&target),
                )))
            },
        );
    }

    fn current_stash_snapshot(&self, snapshot: &Arc<StashSnapshot>) -> bool {
        self.panel == Panel::Stash
            && self.current_target().as_ref() == Some(snapshot.worktree())
            && self
                .stashes
                .snapshot
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, snapshot))
    }

    fn stash_action_available(
        &mut self,
        snapshot: &Arc<StashSnapshot>,
        entry: Option<&StashEntry>,
    ) -> bool {
        if self.stashes.loading
            || !self.current_stash_snapshot(snapshot)
            || entry.is_some_and(|e| {
                self.stashes.selected.as_ref() != Some(e) || !snapshot.entries().contains(e)
            })
        {
            self.daily_error(tr!(
                WORKSPACE_STASHES_WORKTREE_OR_STASH_LIST_CHANGED_REVIEW_ENTRY_AGAIN
            ));
            return false;
        }
        true
    }

    fn close_stash_diff(&mut self) {
        self.stashes.patch_read.cancel();
        self.stashes.pending = None;
        self.stashes.diff_request = self.next_id();
        self.stashes.diff_loading = false;
        self.stashes.selected_file = None;
        self.stashes.diff = None;
    }

    fn read_stash_files(&mut self, entry: Option<StashEntry>, keep_file: bool) {
        self.stashes.list_read.cancel();
        self.stashes.patch_read.cancel();
        self.stashes.files_request = self.next_id();
        let request = self.stashes.files_request;
        if keep_file && entry.is_some() {
            // Same immutable stash (its reflog index may have moved). Keep the
            // preview until revalidation, but reject a late read for the old index.
            self.stashes.diff_request = self.next_id();
            self.stashes.diff_loading = false;
        } else {
            self.close_stash_diff();
            self.stashes.files = Arc::default();
        }
        self.stashes.files_loading = false;
        self.stashes.selected = entry.clone();
        let (Some(entry), Some(target)) = (entry, self.current_target()) else {
            return;
        };
        self.stashes.error = None;
        if !keep_file && let Some(files) = self.stashes.lists.get(&entry_key(&entry)) {
            self.stashes.files = files.clone();
            return;
        }
        self.stashes.files_loading = true;
        let current = self.stashes.list_read.start();
        self.runtime.detail.replace_read(
            ReadKey::StashFiles,
            current,
            move |err| Event::Stash(Box::new(StashEvent::Files(request, Err(err)))),
            move || {
                Event::Stash(Box::new(StashEvent::Files(
                    request,
                    stash::files(&target, &entry),
                )))
            },
        );
    }

    pub(super) fn open_stash_file(&mut self, entry: StashEntry, file: StashFile) {
        let Some(target) = self.current_target() else {
            return;
        };
        if self.panel != Panel::Stash
            || self.stashes.selected.as_ref() != Some(&entry)
            || !self.stashes.files.contains(&file)
        {
            return;
        }
        let same_target = self.stashes.selected_file.as_ref() == Some(&file);
        self.stashes.diff_request = self.next_id();
        self.stashes.diff_loading = true;
        self.stashes.selected_file = Some(file.clone());
        if !same_target {
            self.stashes.diff = None;
        }
        self.stashes.error = None;
        let options = crate::history::DiffQueryOptions {
            full_context: self.stashes.diff_full_context,
            ignore_whitespace: self.stashes.diff_ignore_whitespace,
        };
        let request = self.stashes.diff_request;
        let key = (entry_key(&entry), file.clone(), options);
        self.stashes.patch_read.cancel();
        self.stashes.pending = None;
        #[cfg(feature = "desktop")]
        if crate::image_diff::supports_change(&file.change) {
            // The validated stash file list already identifies both Git blobs.
            self.stashes.diff = None;
            self.stashes.diff_loading = false;
            return;
        }
        if !same_target && let Some(text) = self.stashes.patches.get(&key) {
            self.stashes.diff = Some(text.clone());
            self.stashes.diff_loading = false;
            return;
        }
        self.stashes.pending = Some(key);
        let current = self.stashes.patch_read.start();
        self.runtime.detail.replace_read(
            ReadKey::StashDiff,
            current,
            move |err| Event::Stash(Box::new(StashEvent::Diff(request, Err(err)))),
            move || {
                Event::Stash(Box::new(StashEvent::Diff(
                    request,
                    stash::diff_with_options(&target, &entry, &file, options),
                )))
            },
        );
    }

    pub(super) fn dispatch_stash(&mut self, action: StashAction) {
        match action {
            StashAction::Reload => self.load_stashes(),
            StashAction::CloseDiff => self.close_stash_diff(),
            StashAction::SetDiffFullContext(full) => {
                if self.stashes.diff_full_context != full {
                    self.stashes.diff_full_context = full;
                    if let (Some(entry), Some(file)) = (
                        self.stashes.selected.clone(),
                        self.stashes.selected_file.clone(),
                    ) {
                        self.open_stash_file(entry, file);
                    }
                }
            }
            StashAction::SelectEntry { snapshot, entry } => {
                if self.current_stash_snapshot(&snapshot) && snapshot.entries().contains(&entry) {
                    let same = self.stashes.selected.as_ref() == Some(&entry);
                    if !same || (!self.stashes.files_loading && self.stashes.files.is_empty()) {
                        self.read_stash_files(Some(entry), same);
                    }
                }
            }
            StashAction::SelectFile { entry, file } => self.open_stash_file(entry, file),
            StashAction::Save { snapshot, options } => {
                if !self.stash_action_available(&snapshot, None) {
                    return;
                }
                self.write(snapshot.worktree().clone(), move || {
                    let message = match stash::save_stash(&snapshot, &options)? {
                        StashSaveOutcome::Saved { oid } => {
                            tr_format!(WorkspaceStashesSavedStash, commit = short_oid(&oid))
                        }
                        StashSaveOutcome::NoChanges => {
                            tr!(WORKSPACE_STASHES_NO_CHANGES_STASH).into()
                        }
                    };
                    Ok(Effect::Changed(message))
                });
            }
            StashAction::Restore {
                snapshot,
                entry,
                mode,
            } => {
                if !self.stash_action_available(&snapshot, Some(&entry)) {
                    return;
                }
                self.write(snapshot.worktree().clone(), move || {
                    let text = match stash::restore_stash(&snapshot, &entry, &mode)? {
                        StashRestoreOutcome::Applied => {
                            tr!(WORKSPACE_STASHES_APPLIED_CHANGES_KEPT_ORIGINAL_STASH).into()
                        }
                        StashRestoreOutcome::Popped => {
                            tr!(WORKSPACE_STASHES_RESTORED_CHANGES_REMOVED_SELECTED_STASH).into()
                        }
                        StashRestoreOutcome::Branched { name } => {
                            tr_format!(WorkspaceStashesRestoredChangesBranch, name)
                        }
                    };
                    Ok(Effect::Changed(text))
                });
            }
            StashAction::Drop { snapshot, entry } => {
                if !self.stash_action_available(&snapshot, Some(&entry)) {
                    return;
                }
                self.write(snapshot.worktree().clone(), move || {
                    stash::drop_stash(&snapshot, &entry)?;
                    Ok(Effect::Changed(tr_format!(
                        WorkspaceStashesDroppedStash,
                        commit = short_oid(&entry.oid)
                    )))
                });
            }
        }
    }

    pub(super) fn apply_stash(&mut self, event: StashEvent) {
        match event {
            StashEvent::List(serial, result) if serial == self.stashes.list_request => {
                self.stashes.loading = false;
                self.browse.indicators.current.stash =
                    result.as_ref().ok().map(|s| s.entries().len());
                let snapshot = match result {
                    Ok(snapshot) => snapshot,
                    Err(err) => {
                        self.stashes.snapshot = None;
                        self.stashes.lists = Default::default();
                        self.stashes.patches = Default::default();
                        self.read_stash_files(None, false);
                        if self.panel == Panel::Stash {
                            self.stashes.error = Some(err);
                        }
                        return;
                    }
                };
                self.stashes.error = None;
                if self.stashes.snapshot.as_deref() == Some(&snapshot) {
                    if self.panel == Panel::Stash
                        && let Some(entry) = self.stashes.selected.clone()
                    {
                        if self.stashes.files.is_empty() && !self.stashes.files_loading {
                            self.read_stash_files(Some(entry), true);
                        } else if self.stashes.diff.is_none()
                            && !self.stashes.diff_loading
                            && let Some(file) = self.stashes.selected_file.clone()
                        {
                            self.open_stash_file(entry, file);
                        }
                    }
                    return;
                }
                self.stashes.lists = Default::default();
                self.stashes.patches = Default::default();
                let old = self.stashes.selected.as_ref();
                let entries = snapshot.entries();
                let keep = old.and_then(|old| {
                    let mut matching = entries.iter().filter(|e| e.same_log_entry(old));
                    let first = matching.next();
                    if matching.next().is_some() {
                        None
                    } else {
                        first
                    }
                });
                let keep_file = keep.is_some();
                let selected = keep.or_else(|| entries.first()).cloned();
                self.stashes.snapshot = Some(Arc::new(snapshot));
                if self.panel == Panel::Stash {
                    self.read_stash_files(selected, keep_file);
                } else {
                    self.stashes.selected = selected;
                    self.stashes.files = Arc::default();
                    self.close_stash_diff();
                }
            }
            StashEvent::Files(serial, result) if serial == self.stashes.files_request => {
                self.stashes.files_loading = false;
                match result {
                    Ok(files) => {
                        self.stashes.files = Arc::new(files);
                        if self.stashes.files.len() <= 512
                            && let Some(entry) = &self.stashes.selected
                        {
                            self.stashes
                                .lists
                                .put(entry_key(entry), self.stashes.files.clone());
                        }
                        if let Some(file) = self.stashes.selected_file.clone() {
                            if self.stashes.files.contains(&file)
                                && let Some(entry) = self.stashes.selected.clone()
                            {
                                self.open_stash_file(entry, file);
                            } else {
                                self.close_stash_diff();
                            }
                        }
                    }
                    Err(err) => {
                        self.close_stash_diff();
                        self.stashes.files = Arc::default();
                        self.stashes.error = Some(err);
                    }
                }
            }
            StashEvent::Diff(serial, result) if serial == self.stashes.diff_request => {
                self.stashes.diff_loading = false;
                let pending = self.stashes.pending.take();
                match result {
                    Ok(diff) => {
                        if self.stashes.diff.as_deref() != Some(&diff) {
                            self.stashes.diff = Some(diff.into());
                        }
                        if let (Some(key), Some(diff)) = (pending, &self.stashes.diff)
                            && diff.retained_bytes() <= 256 * 1024
                        {
                            self.stashes.patches.put(key, diff.clone());
                        }
                    }
                    Err(err) => {
                        if let Some(key) = pending {
                            self.stashes.patches.take(&key);
                        }
                        self.stashes.diff = None;
                        self.stashes.error = Some(err);
                    }
                }
            }
            _ => {}
        }
    }
}

fn short_oid(oid: &str) -> &str {
    oid.get(..8).unwrap_or(oid)
}
