//! Bounded in-memory snapshots. Only immutable commit data is reused directly.
//! A restored HEAD page is always followed by a fresh read of the same worktree.
use super::*;
use std::collections::HashMap;

pub(super) type CommitIndex = HashMap<String, usize>;

#[derive(Clone)]
pub(super) struct Page {
    pub commits: Arc<Vec<Commit>>,
    pub index: Arc<CommitIndex>,
    pub selected: Option<String>,
    // One-shot selection guidance. Never cache the user's temporary switch.
    pub replacement: Option<(String, String)>,
    cacheable: bool,
}

impl Page {
    // Computed on the history worker, never on a repaint or navigation event.
    pub fn new(commits: Vec<Commit>) -> Self {
        let index = commits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.oid.clone(), i))
            .collect();
        let cacheable = !commits.is_empty()
            && commits.len() <= 1000
            && commits
                .iter()
                .map(|c| {
                    size_of::<Commit>()
                        + c.oid.len() * 2
                        + c.subject.len()
                        + c.author.len()
                        + c.author_email.len()
                        + c.date.len()
                        + c.parents
                            .iter()
                            .map(|p| p.len() + size_of::<String>())
                            .sum::<usize>()
                        + c.refs
                            .iter()
                            .map(|r| r.name.len() + size_of::<CommitRef>())
                            .sum::<usize>()
                })
                .sum::<usize>()
                <= 1024 * 1024;
        Self {
            commits: Arc::new(commits),
            index: Arc::new(index),
            selected: None,
            replacement: None,
            cacheable,
        }
    }
}

#[derive(Clone)]
pub(super) struct Details {
    pub files: Arc<Vec<ChangedFile>>,
    pub bodies: Arc<BTreeMap<String, String>>,
    pub parents: Arc<Vec<ParentChangesGroup>>,
    pub contiguous: bool,
    cacheable: bool,
}

impl From<CommitChangesBundle> for Details {
    fn from(bundle: CommitChangesBundle) -> Self {
        let mut bytes = bundle.bodies.values().map(String::len).sum::<usize>();
        let cacheable = bundle.parent_groups.len() <= 8
            && bundle
                .files
                .iter()
                .chain(bundle.parent_groups.iter().flat_map(|g| &g.files))
                .all(|file| {
                    bytes += size_of::<ChangedFile>()
                        + file.path.as_os_str().len()
                        + file
                            .previous_path
                            .as_ref()
                            .map_or(0, |p| p.as_os_str().len())
                        + file.status.len();
                    bytes <= 256 * 1024
                })
            && bytes <= 256 * 1024;
        Self {
            files: Arc::new(bundle.files),
            bodies: Arc::new(bundle.bodies),
            parents: Arc::new(bundle.parent_groups),
            contiguous: bundle.contiguous,
            cacheable,
        }
    }
}

// The lists have fixed small caps. Promotion moves Arc handles only.
pub(super) struct Recent<K, V, const N: usize>(VecDeque<(K, V)>);

impl<K, V, const N: usize> Default for Recent<K, V, N> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<K: PartialEq, V, const N: usize> Recent<K, V, N> {
    pub(super) fn take(&mut self, key: &K) -> Option<(K, V)> {
        let pos = self.0.iter().position(|(k, _)| k == key)?;
        self.0.remove(pos)
    }

    pub(super) fn get(&mut self, key: &K) -> Option<&mut V> {
        let entry = self.take(key)?;
        self.0.push_front(entry);
        Some(&mut self.0.front_mut()?.1)
    }

    /// Read without changing the order, for example while rendering.
    pub(super) fn peek(&self, key: &K) -> Option<&V> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub(super) fn put(&mut self, key: K, value: V) {
        self.take(&key);
        if self.0.len() == N {
            self.0.pop_back();
        }
        self.0.push_front((key, value));
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct DetailKey {
    pub target: WorktreeTarget,
    pub oid: String,
    pub parents: bool,
}

/// File previews are immutable only for a fully specified revision pair.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PatchKey {
    pub target: WorktreeTarget,
    pub revisions: Vec<String>,
    pub parent: Option<String>,
    pub file: ChangedFile,
    pub options: crate::history::DiffQueryOptions,
}

#[derive(Default)]
pub(super) struct PatchCache(Recent<PatchKey, Arc<str>, 24>);

impl PatchCache {
    pub fn get(&mut self, key: &PatchKey) -> Option<Arc<str>> {
        self.0.get(key).cloned()
    }
    pub fn put(&mut self, key: PatchKey, diff: &Arc<str>) {
        if diff.len() <= 256 * 1024 && key.revisions.len() <= 32 {
            self.0.put(key, diff.clone());
        }
    }
}

#[derive(Default)]
pub(super) struct BrowseCache {
    pub indicators: super::indicators::IndicatorCache,
    pages: Recent<(WorktreeTarget, Option<String>, bool), Page, 8>,
    pub wanted: Option<String>,
    /// Side-branch commit and the mainline row chosen in its place.
    pub walk_return: Option<(String, String)>,
    pub walk_request: Option<u64>,
    pub linear: bool,
    /// A direct lookup keeps the previously displayed page and its scope
    /// together until the requested revision has actually been resolved.
    pub locating: Option<String>,
    pub explicit_empty: bool,
    pub working: Recent<WorktreeTarget, super::daily::WorkingDisplay, 6>,
    details: Recent<DetailKey, Details, 64>,
    refs: Recent<(WorktreeTarget, String), Arc<Vec<CommitRef>>, 64>,
    pub patches: PatchCache,
    pub pending_patch: Option<PatchKey>,
    pub prefetching: bool,
    pub restored_tip: Option<String>,
}

impl BrowseCache {
    pub fn page(
        &mut self,
        target: &WorktreeTarget,
        filter: &Option<String>,
        first_parent: bool,
    ) -> Option<Page> {
        self.pages
            .get(&(target.clone(), filter.clone(), first_parent))
            .cloned()
    }

    pub fn store_page(
        &mut self,
        target: WorktreeTarget,
        filter: Option<String>,
        first_parent: bool,
        page: &Page,
    ) {
        let target = (target, filter, first_parent);
        self.pages.take(&target);
        if page.cacheable {
            self.pages.put(target, page.clone());
        }
    }

    pub fn remember_selection(
        &mut self,
        target: &WorktreeTarget,
        commits: &Arc<Vec<Commit>>,
        oid: Option<&String>,
    ) {
        if let Some((_, page)) = self
            .pages
            .0
            .iter_mut()
            .find(|((t, _, _), p)| t == target && Arc::ptr_eq(&p.commits, commits))
        {
            page.selected = oid.cloned();
        }
    }

    pub fn details(&mut self, key: &DetailKey) -> Option<Details> {
        self.details.get(key).cloned()
    }

    pub fn store_details(&mut self, key: DetailKey, value: &Details) {
        if value.cacheable {
            self.details.put(key, value.clone());
        }
    }

    pub fn refs(&mut self, target: &WorktreeTarget, oid: &str) -> Option<Arc<Vec<CommitRef>>> {
        self.refs.get(&(target.clone(), oid.to_owned())).cloned()
    }

    pub fn store_refs(&mut self, target: WorktreeTarget, oid: String, value: &Arc<Vec<CommitRef>>) {
        if value.len() <= 256 && value.iter().map(|r| r.name.len()).sum::<usize>() <= 32768 {
            self.refs.put((target, oid), value.clone());
        }
    }

    pub fn invalidate_refs(&mut self, target: &WorktreeTarget) {
        self.refs.0.retain(|((t, _), _)| t != target);
    }

    pub fn retain_targets(&mut self, repos: &[RepoRow]) {
        let valid = |t: &WorktreeTarget| {
            repos
                .binary_search_by_key(&t.id, |r| r.target.id)
                .is_ok_and(|i| repos[i].target.path_revision == t.path_revision)
        };
        self.indicators.recent.0.retain(|(target, _)| valid(target));
        self.working.0.retain(|(target, _)| valid(target));
        self.patches.0.0.retain(|(k, _)| valid(&k.target));
        self.pages.0.retain(|((t, _, _), _)| valid(t));
        self.details.0.retain(|(k, _)| valid(&k.target));
        self.refs.0.retain(|((t, _), _)| valid(t));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotion_evicts_the_oldest_and_replaces_duplicate_keys() {
        let mut cache: Recent<_, _, 2> = Recent::default();
        cache.put("a", 1);
        cache.put("b", 2);
        assert_eq!(cache.get(&"a").copied(), Some(1));
        cache.put("c", 3);
        cache.put("a", 4);
        assert!(cache.get(&"b").is_none());
        assert_eq!(cache.get(&"c").copied(), Some(3));
        assert_eq!(cache.get(&"a").copied(), Some(4));
    }

    #[test]
    fn details_never_cross_worktree_revisions_paths_or_parent_modes() {
        let id = WorktreeId::new(1).unwrap();
        let target = WorktreeTarget {
            id,
            root: "first".into(),
            path_revision: 1,
        };
        let key = DetailKey {
            target: target.clone(),
            oid: "ab".repeat(20),
            parents: false,
        };
        let mut cache = BrowseCache::default();
        let empty = Details::from(CommitChangesBundle::default());
        cache.store_details(key.clone(), &empty);
        assert!(
            cache.details(&key).is_some(),
            "empty commits are successful results"
        );
        let mut other = key.clone();
        other.target.root = "other".into();
        assert!(cache.details(&other).is_none());
        let mut related = key.clone();
        related.parents = true;
        assert!(cache.details(&related).is_none());
        let mut fixed = target;
        fixed.path_revision += 1;
        cache.retain_targets(&[RepoRow::test_stub(fixed)]);
        assert!(cache.details(&key).is_none());
        let mut large = CommitChangesBundle::default();
        large
            .bodies
            .insert(key.oid.clone(), "x".repeat(256 * 1024 + 1));
        cache.store_details(key.clone(), &Details::from(large));
        assert!(cache.details(&key).is_none());
    }
}
