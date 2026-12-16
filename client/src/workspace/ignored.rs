//! Display-only ignore state. The UI supplies indices in viewport order.
//! Only one batch is in flight. A refreshed tree may keep its old decorations
//! until the next result, but a different worktree starts with an empty cache.
use super::{Event, Path, PathBuf, Update, Workspace, runtime::LatestRead};
use crate::project_files::ignored::{MAX_BATCH, MAX_PATH, Tracked, query};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_CACHE: usize = 4096;

#[derive(Default)]
pub(super) struct IgnoreCache {
    entries: HashMap<Arc<Path>, (u64, bool)>,
    fifo: VecDeque<Arc<Path>>,
    tracked: Option<Tracked>,
    viewport: Vec<usize>,
    read: LatestRead,
    busy: bool,
    failed: bool,
}

pub(super) struct Batch {
    paths: Vec<PathBuf>,
    ignored: Option<Vec<bool>>,
    tracked: Option<Tracked>,
}

impl IgnoreCache {
    pub(super) fn refresh(&mut self) {
        self.read.cancel();
        self.tracked = None;
        self.busy = false;
        if self.failed {
            // Never resurrect obsolete labels while retrying a failed generation.
            self.entries.clear();
            self.fifo.clear();
            self.failed = false;
        }
    }

    fn insert(&mut self, path: PathBuf, generation: u64, ignored: bool) {
        if let Some(mark) = self.entries.get_mut(path.as_path()) {
            *mark = (generation, ignored);
            return;
        }
        if self.entries.len() >= MAX_CACHE
            && let Some(old) = self.fifo.pop_front()
        {
            self.entries.remove(&old);
        }
        let key: Arc<Path> = path.into();
        self.fifo.push_back(key.clone());
        self.entries.insert(key, (generation, ignored));
    }
}

impl Update {
    /// A decoration must not trigger editor synchronization, history parsing,
    /// or branch loading on every scroll.
    pub fn is_project_decoration(&self) -> bool {
        matches!(self.0, Event::ProjectIgnores(..))
    }
}

impl Workspace {
    pub fn project_path_ignored(&self, path: &Path) -> bool {
        self.project_ignores
            .entries
            .get(path)
            .is_some_and(|(tag, ignored)| {
                *ignored && (*tag == self.project_status_request || !self.project_ignores.failed)
            })
            && !self.project_git_status.contains_key(path)
    }

    pub fn needs_project_ignore(&self, path: &Path) -> bool {
        let cache = &self.project_ignores;
        !cache.busy
            && !cache.failed
            && path.as_os_str().len() <= MAX_PATH
            && cache
                .entries
                .get(path)
                .is_none_or(|(tag, _)| *tag != self.project_status_request)
    }

    pub(super) fn refresh_project_ignores(&mut self) {
        self.project_ignores.refresh();
        // The current tree is still visible. Recheck its last viewport and the
        // open file together instead of making the editor and tree wait in turn.
        let viewport = std::mem::take(&mut self.project_ignores.viewport);
        self.request_project_ignores(&viewport);
    }

    /// The active editor takes precedence, even when its directory is collapsed.
    pub fn request_project_ignores(&mut self, indices: &[usize]) {
        if self.project_ignores.busy || self.project_ignores.failed {
            return;
        }
        if !indices.is_empty() {
            self.project_ignores.viewport.clear();
            self.project_ignores
                .viewport
                .extend(indices.iter().take(MAX_BATCH));
        }
        let active = self.active_project_file.as_deref();
        let candidates = indices
            .iter()
            .take(MAX_BATCH)
            .filter_map(|&i| self.tree.get(i))
            .map(|entry| entry.path.as_path())
            .filter(|&p| Some(p) != active);
        let paths: Vec<_> = active
            .into_iter()
            .chain(candidates)
            .filter(|path| self.needs_project_ignore(path))
            .take(MAX_BATCH)
            .map(Path::to_path_buf)
            .collect();
        if paths.is_empty() {
            return;
        }
        let Some(target) = self.current_target() else {
            return;
        };
        let tag = self.project_status_request;
        let cache = &mut self.project_ignores;
        cache.busy = true;
        let mut tracked = cache.tracked.take();
        let current = cache.read.start();
        self.runtime.prefetch.run(move || {
            if !current() {
                return Event::Noop;
            }
            let ignored = query(&target.root, &paths, &mut tracked, &current);
            if !current() {
                return Event::Noop;
            }
            Event::ProjectIgnores(
                tag,
                Box::new(Batch {
                    paths,
                    ignored,
                    tracked,
                }),
            )
        });
    }

    pub(super) fn apply_project_ignores(&mut self, tag: u64, batch: Batch) {
        if tag != self.project_status_request {
            return;
        }
        let cache = &mut self.project_ignores;
        cache.busy = false;
        let Some(ignored) = batch.ignored else {
            // A truncated index cannot prove that a file is untracked. Do not
            // retry a failed process on every frame. Refresh enables retries.
            cache.failed = true;
            return;
        };
        cache.tracked = batch.tracked;
        for (path, ignored) in batch.paths.into_iter().zip(ignored) {
            cache.insert(path, tag, ignored);
        }
        // The active file may have changed while the previous batch was running.
        self.request_project_ignores(&[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::FileGitStatus;

    #[test]
    fn ignore_late_results_cannot_touch_a_new_worktree_or_failed_generation() {
        let (_dir, (mut workspace, _updates)) = {
            let dir = tempfile::tempdir().unwrap();
            let workspace = Workspace::new(dir.path().join("db"));
            (dir, workspace)
        };
        let path = PathBuf::from(".env");
        let batch = |ignored| Batch {
            paths: vec![path.clone()],
            ignored,
            tracked: None,
        };
        workspace.project_status_request = 12;
        workspace.apply_project_ignores(11, batch(Some(vec![true])));
        assert!(!workspace.project_path_ignored(&path));
        workspace.apply_project_ignores(12, batch(Some(vec![true])));
        assert!(workspace.project_path_ignored(&path));
        for status in [
            FileGitStatus::Modified,
            FileGitStatus::Added,
            FileGitStatus::Untracked,
            FileGitStatus::Conflicted,
        ] {
            workspace.project_git_status.insert(path.clone(), status);
            assert!(!workspace.project_path_ignored(&path));
        }
        workspace.project_git_status.clear();
        workspace.project_status_request += 1;
        workspace.project_ignores.refresh();
        assert!(workspace.project_path_ignored(&path));
        assert!(workspace.needs_project_ignore(&path));
        workspace.apply_project_ignores(13, batch(None));
        assert!(!workspace.project_path_ignored(&path));
        assert!(!workspace.needs_project_ignore(&path));
        workspace.project_ignores.refresh();
        assert!(workspace.needs_project_ignore(&path));
    }

    #[test]
    fn ignore_cache_has_a_fixed_budget_for_long_scrolls() {
        let mut cache = IgnoreCache::default();
        for i in 0..MAX_CACHE * 2 {
            let path = PathBuf::from(i.to_string());
            cache.insert(path.clone(), 1, true);
            cache.insert(path, 2, false);
        }
        assert_eq!(cache.entries.len(), MAX_CACHE);
        assert_eq!(cache.fifo.len(), MAX_CACHE);
        assert!(!cache.entries.contains_key(Path::new("0")));
        assert_eq!(cache.entries.get(Path::new("8000")), Some(&(2, false)));
    }
}
