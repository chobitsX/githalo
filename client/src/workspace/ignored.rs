//! Display-only ignore state. The UI supplies indices in viewport order.
//! Only one batch is in flight. A refreshed tree may keep its old decorations
//! until the next result, but a different worktree starts with an empty cache.
use super::{Event, FileGitStatus, Path, PathBuf, Workspace, runtime::LatestRead};
use crate::project_files::ignored::{MAX_BATCH, MAX_PATH, Tracked, query};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const MAX_CACHE: usize = 4096;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum PathMark {
    Ignored,
    // Only a non-ignored path with a verified worktree boundary can
    // inherit an untracked directory summary.
    CanInherit,
    Plain,
}

#[derive(Default)]
pub(super) struct IgnoreCache {
    entries: HashMap<Arc<Path>, (u64, PathMark)>,
    fifo: VecDeque<Arc<Path>>,
    tracked: Option<Tracked>,
    viewport: Vec<usize>,
    // A viewport can move without needing a Git batch (e.g. scrolling back
    // into cached rows). Keep just the endpoints until the next refresh.
    visible: std::cell::Cell<Option<(usize, usize)>>,
    read: LatestRead,
    busy: bool,
    failed: bool,
}

pub(super) struct Batch {
    paths: Vec<PathBuf>,
    marks: Option<Vec<PathMark>>,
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

    fn insert(&mut self, path: PathBuf, generation: u64, mark: PathMark) {
        if let Some(slot) = self.entries.get_mut(path.as_path()) {
            *slot = (generation, mark);
            return;
        }
        if self.entries.len() >= MAX_CACHE
            && let Some(old) = self.fifo.pop_front()
        {
            self.entries.remove(&old);
        }
        let key: Arc<Path> = path.into();
        self.fifo.push_back(key.clone());
        self.entries.insert(key, (generation, mark));
    }
}

// A file opened directly (e.g. from search) may have no directory rows.
// Only that one path can require additional I/O, never a batch of tree rows.
fn can_inherit(root: &Path, path: &Path, current: &impl Fn() -> bool) -> bool {
    for (depth, dir) in path
        .ancestors()
        .skip(1)
        .take_while(|p| !p.as_os_str().is_empty())
        .enumerate()
    {
        if depth >= MAX_BATCH || !current() {
            return false;
        }
        let marker = root.join(dir).join(".git");
        if !matches!(std::fs::symlink_metadata(marker), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return false;
        }
    }
    true
}

impl Workspace {
    fn path_mark(&self, path: &Path) -> Option<PathMark> {
        let cache = &self.project_ignores;
        let &(tag, mark) = cache.entries.get(path)?;
        (tag == self.project_status_request || !cache.failed).then_some(mark)
    }

    // Git collapses an entirely untracked directory to "?? dir/". There
    // cannot be a more specific status in that subtree. In path order the
    // last entry <= path is therefore either the exact match or the only
    // possible directory summary, with no second tree walk.
    fn file_status(&self, path: &Path, mark: Option<PathMark>) -> Option<FileGitStatus> {
        use std::ops::Bound::{Included, Unbounded};
        if mark != Some(PathMark::CanInherit) {
            return self.project_git_status.get(path).copied();
        }
        let (key, status) = self
            .project_git_status
            .range::<Path, _>((Unbounded, Included(path)))
            .next_back()?;
        (key == path
            || (*status == FileGitStatus::Untracked
                && key.as_os_str().as_encoded_bytes().ends_with(b"/")
                && path.starts_with(key)))
        .then_some(*status)
    }

    /// Only for display. Do not infer Git write permissions from these values.
    pub fn project_file_status(&self, path: &Path) -> Option<FileGitStatus> {
        self.file_status(path, self.path_mark(path))
    }

    pub fn project_file_decoration(&self, path: &Path) -> (Option<FileGitStatus>, bool) {
        let mark = self.path_mark(path);
        let status = self.file_status(path, mark);
        (status, status.is_none() && mark == Some(PathMark::Ignored))
    }

    pub fn project_path_ignored(&self, path: &Path) -> bool {
        self.path_mark(path) == Some(PathMark::Ignored)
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

    pub fn remember_project_viewport(&self, range: std::ops::Range<usize>) {
        self.project_ignores
            .visible
            .set(Some((range.start, range.end)));
    }

    pub(super) fn refresh_project_ignores(&mut self) {
        self.project_ignores.refresh();
        // The current tree is still visible. Recheck its last viewport and the
        // open file together instead of making the editor and tree wait in turn.
        let mut viewport = std::mem::take(&mut self.project_ignores.viewport);
        if let Some((start, end)) = self.project_ignores.visible.take() {
            viewport.clear();
            viewport.extend((start..end).take(MAX_BATCH));
        }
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
        let active = self
            .active_project_file
            .as_deref()
            .filter(|p| self.needs_project_ignore(p));
        let size = (indices.len() + usize::from(active.is_some())).min(MAX_BATCH);
        let mut paths = Vec::with_capacity(size);
        let mut hints = Vec::with_capacity(size);
        if let Some(path) = active {
            paths.push(path.to_owned());
            hints.push(None);
        }
        for &i in indices.iter().take(MAX_BATCH) {
            let Some(entry) = self.tree.get(i) else {
                continue;
            };
            let path = entry.path.as_path();
            let inherit = !entry.is_dir && !entry.nested_worktree;
            if Some(path) == active {
                hints[0] = Some(inherit);
            } else if paths.len() < MAX_BATCH && self.needs_project_ignore(path) {
                paths.push(path.to_owned());
                hints.push(Some(inherit));
            }
        }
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
        self.runtime.prefetch.replace_read(
            super::runtime::ReadKey::Ignore,
            current.clone(),
            move |_| {
                Event::ProjectIgnores(
                    tag,
                    Box::new(Batch {
                        paths: vec![],
                        marks: None,
                        tracked: None,
                    }),
                )
            },
            move || {
                if !current() {
                    return Event::Noop;
                }
                let marks = query(&target.root, &paths, &mut tracked, &current).map(|ignored| {
                    paths
                        .iter()
                        .zip(ignored)
                        .zip(hints)
                        .map(|((path, ignored), hint)| {
                            if ignored {
                                PathMark::Ignored
                            } else if hint
                                .unwrap_or_else(|| can_inherit(&target.root, path, &current))
                            {
                                PathMark::CanInherit
                            } else {
                                PathMark::Plain
                            }
                        })
                        .collect()
                });
                if !current() {
                    return Event::Noop;
                }
                Event::ProjectIgnores(
                    tag,
                    Box::new(Batch {
                        paths,
                        marks,
                        tracked,
                    }),
                )
            },
        );
    }

    pub(super) fn apply_project_ignores(&mut self, tag: u64, batch: Batch) {
        if tag != self.project_status_request {
            return;
        }
        let cache = &mut self.project_ignores;
        cache.busy = false;
        let Some(marks) = batch.marks else {
            // A truncated index cannot prove that a file is untracked. Do not
            // retry a failed process on every frame. Refresh enables retries.
            cache.failed = true;
            return;
        };
        cache.tracked = batch.tracked;
        for (path, mark) in batch.paths.into_iter().zip(marks) {
            cache.insert(path, tag, mark);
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
        let batch = |marks| Batch {
            paths: vec![path.clone()],
            marks,
            tracked: None,
        };
        workspace.project_status_request = 12;
        workspace.apply_project_ignores(11, batch(Some(vec![PathMark::Ignored])));
        assert!(!workspace.project_path_ignored(&path));
        workspace.apply_project_ignores(12, batch(Some(vec![PathMark::Ignored])));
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
    fn untracked_summary_waits_for_confirmation_and_does_not_flash_on_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let (mut w, _updates) = Workspace::new(dir.path().join("db"));
        let path = Path::new("src/local/deep/bridge.js");
        let summary = || [(PathBuf::from("src/local/"), FileGitStatus::Untracked)].into();
        w.project_status_request = 1;
        w.project_git_status = summary();
        assert_eq!(w.project_file_status(path), None);
        w.project_ignores
            .insert(path.into(), 1, PathMark::CanInherit);
        let other = Path::new("src/local-copy/bridge.js");
        w.project_ignores
            .insert(other.into(), 1, PathMark::CanInherit);
        assert_eq!(w.project_file_status(other), None);
        assert_eq!(w.project_file_status(path), Some(FileGitStatus::Untracked));
        w.project_status_request = 2;
        w.project_ignores.refresh();
        w.project_git_status = summary();
        assert_eq!(w.project_file_status(path), Some(FileGitStatus::Untracked));
        w.apply_project_ignores(
            2,
            Batch {
                paths: vec![path.into()],
                marks: Some(vec![PathMark::Ignored]),
                tracked: None,
            },
        );
        assert_eq!(w.project_file_status(path), None);
        assert!(w.project_path_ignored(path));
    }

    #[test]
    fn ignore_cache_has_a_fixed_budget_for_long_scrolls() {
        let mut cache = IgnoreCache::default();
        for i in 0..MAX_CACHE * 2 {
            let path = PathBuf::from(i.to_string());
            cache.insert(path.clone(), 1, PathMark::Ignored);
            cache.insert(path, 2, PathMark::Plain);
        }
        assert_eq!(cache.entries.len(), MAX_CACHE);
        assert_eq!(cache.fifo.len(), MAX_CACHE);
        assert!(!cache.entries.contains_key(Path::new("0")));
        assert_eq!(
            cache.entries.get(Path::new("8000")),
            Some(&(2, PathMark::Plain))
        );
    }
}
