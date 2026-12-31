//! Bounded in-memory snapshots. Only immutable commit data is reused directly.
//! A restored HEAD page is always followed by a fresh read of the same worktree.
use super::*;
use std::collections::HashMap;

pub(super) type CommitIndex = HashMap<String, usize>;

// Keep the former eight 1 MiB pages' budget, but let small repositories
// share it. Weigh a page on the worker, never during a tab switch.
const MAX_PAGE_BYTES: usize = 1024 * 1024;
const HISTORY_CACHE_BYTES: usize = 8 * MAX_PAGE_BYTES;

#[derive(Clone)]
pub struct HistoryWindow {
    pub filter: Option<String>,
    pub offset: usize,
    pub limit: usize,
}

impl Default for HistoryWindow {
    fn default() -> Self {
        Self {
            filter: Some("HEAD".into()),
            limit: crate::history::RECENT_LIMIT,
            offset: 0,
        }
    }
}

impl HistoryWindow {
    pub(super) fn read(&self, root: &std::path::Path, first_parent: bool) -> Result<Page, String> {
        let mut page = Page::new(crate::history::history_window(
            root,
            self.limit,
            self.filter.as_deref(),
            first_parent,
            self.offset,
        )?);
        page.window = Some(self.clone());
        Ok(page)
    }

    fn around(filter: Option<String>, index: usize) -> Self {
        const SIZE: usize = crate::history::RECENT_LIMIT;
        // Near the tip, keep a complete prefix. Farther away, only materialize
        // one page with the hit in the middle, plus an affordance to page up.
        if index < SIZE + SIZE / 2 {
            Self {
                filter,
                offset: 0,
                limit: (index + SIZE / 2 + 1).div_ceil(SIZE) * SIZE,
            }
        } else {
            Self {
                filter,
                offset: index - SIZE / 2,
                limit: SIZE,
            }
        }
    }

    pub(super) fn load(
        self,
        root: &std::path::Path,
        first_parent: bool,
        search: Option<&str>,
        live: impl Fn() -> bool,
    ) -> Result<Page, String> {
        let page = self.read(root, first_parent)?;
        let Some(oid) = search.filter(|id| !page.index.contains_key(*id)) else {
            return Ok(page);
        };
        // Reuse the tab's branch whenever possible. Look in the all-branches
        // walk next. Read IDs only, with exactly the same topological ordering.
        for scope in
            std::iter::once(self.filter.as_deref()).chain(self.filter.is_some().then_some(None))
        {
            if !live() {
                return Ok(page);
            }
            if scope == self.filter.as_deref()
                && self.offset == 0
                && page.commits.len() < self.limit
            {
                continue;
            }
            if let Some(index) = crate::history::history_position(root, oid, scope, first_parent)? {
                if !live() {
                    return Ok(page);
                }
                let candidate =
                    Self::around(scope.map(str::to_owned), index).read(root, first_parent)?;
                if candidate.index.contains_key(oid) {
                    return Ok(candidate);
                }
            }
        }
        // Preserve access to objects outside the bounded walk, including local
        // commits without a ref and those excluded by first-parent traversal.
        if !live() {
            return Ok(page);
        }
        Self::around(Some(oid.to_owned()), 0).read(root, first_parent)
    }
}

#[derive(Clone)]
pub(super) struct Page {
    pub window: Option<HistoryWindow>,
    pub commits: Arc<Vec<Commit>>,
    pub index: Arc<CommitIndex>,
    pub selected: Option<String>,
    // One-shot selection guidance. Never cache the user's temporary switch.
    pub replacement: Option<(String, String)>,
    bytes: usize,
}

impl Page {
    // Computed on the history worker, never on a repaint or navigation event.
    pub fn new(commits: Vec<Commit>) -> Self {
        let index = commits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.oid.clone(), i))
            .collect();
        let bytes = if commits.is_empty() || commits.len() > 1000 {
            0
        } else {
            commits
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
        };
        Self {
            window: None,
            commits: Arc::new(commits),
            index: Arc::new(index),
            selected: None,
            replacement: None,
            bytes,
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

// Keep the original worst-case payload budget. A few larger immutable
// full-file comparisons can share the space of many small patches.
const PATCH_SLOTS: usize = 24;
const SMALL_PATCH: usize = 256 * 1024;
const PATCH_BYTES: usize = PATCH_SLOTS * SMALL_PATCH;

#[derive(Default)]
pub(super) struct PatchCache(Recent<PatchKey, Arc<crate::diff_encoding::DiffText>, PATCH_SLOTS>);

impl PatchCache {
    pub fn get(&mut self, key: &PatchKey) -> Option<Arc<crate::diff_encoding::DiffText>> {
        self.0.get(key).cloned()
    }
    pub fn put(&mut self, key: PatchKey, diff: &Arc<crate::diff_encoding::DiffText>) {
        let limit = if key.options.full_context {
            PATCH_BYTES / 3
        } else {
            SMALL_PATCH
        };
        if diff.retained_bytes() > limit || key.revisions.len() > 32 {
            return;
        }
        self.0.put(key, diff.clone());
        // At most 24 lengths. Only on insertion, never on a cache hit or paint.
        let mut remaining = PATCH_BYTES;
        for (i, (_, text)) in self.0.0.iter().enumerate() {
            if text.retained_bytes() > remaining {
                self.0.0.truncate(i);
                break;
            }
            remaining -= text.retained_bytes();
        }
    }
}

pub(super) enum Location {
    Direct(String),
    Search(String),
}
impl Location {
    pub fn oid(&self) -> &str {
        match self {
            Self::Direct(oid) | Self::Search(oid) => oid,
        }
    }
}

// A primary press can start the first HEAD read before the click is delivered.
// It cannot change the visible tab. The click must claim the exact request.
pub(super) struct HistoryPress {
    pub target: WorktreeTarget,
    pub first_parent: bool,
    pub started: Instant,
    pub request: u64,
    pub latest: Arc<AtomicU64>,
    pub ready: Option<Page>,
}

#[derive(Default)]
pub(super) struct BrowseCache {
    pub indicators: super::indicators::IndicatorCache,
    pages: Recent<(WorktreeTarget, Option<String>, bool), Page, 128>,
    pub press: Option<HistoryPress>,
    // A read started while the root is being verified. Never a display cache.
    pub recovery: Option<HistoryPress>,
    pub alternate_press: bool,
    pub wanted: Option<String>,
    /// Side-branch commit and the mainline row chosen in its place.
    pub walk_return: Option<(String, String)>,
    pub walk_request: Option<u64>,
    pub linear: bool,
    /// A direct lookup keeps the previously displayed page and its scope
    /// together until the requested revision has actually been resolved.
    pub locating: Option<Location>,
    pub offset: usize,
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
    pub fn has_head_page(&self, target: &WorktreeTarget, first_parent: bool) -> bool {
        self.pages
            .peek(&(target.clone(), Some("HEAD".into()), first_parent))
            .is_some()
    }

    pub fn finish_press(&mut self, tag: u64, result: Result<Page, String>) {
        if let Some(press) = &mut self.press
            && press.request == tag
        {
            // Never keep an error, an unborn branch or an oversized result
            // from a press that might turn into a drag.
            if let Ok(page) = result
                && (1..=MAX_PAGE_BYTES).contains(&page.bytes)
            {
                press.ready = Some(page);
            } else {
                self.press = None;
            }
        }
    }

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
        if !(1..=MAX_PAGE_BYTES).contains(&page.bytes) {
            self.pages.take(&target);
            return;
        }
        self.pages.put(target, page.clone());
        // Bounded by the page count, independent of the registry and log sizes.
        let mut bytes = 0;
        if let Some(cut) = self.pages.0.iter().position(|(_, page)| {
            bytes += page.bytes;
            bytes > HISTORY_CACHE_BYTES
        }) {
            self.pages.0.truncate(cut);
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

    // A new checkout may reuse the registered path without a catalog edit.
    // Commit contents are keyed by OID, but these views follow mutable refs.
    pub fn invalidate_checkout(&mut self, target: &WorktreeTarget) {
        self.pages.0.retain(|((t, _, _), _)| t != target);
        self.invalidate_refs(target);
        self.working.take(target);
        self.indicators.recent.take(target);
        if self.press.as_ref().is_some_and(|p| p.target == *target)
            && let Some(press) = self.press.take()
        {
            press.latest.store(0, Ordering::Relaxed);
        }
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
    fn large_history_patches_share_the_original_budget_and_preserve_recent_hits() {
        let key = |n: u8, full_context| PatchKey {
            target: WorktreeTarget {
                id: WorktreeId::new(1).unwrap(),
                root: "checkout".into(),
                path_revision: 1,
            },
            revisions: vec![format!("{n:040x}")],
            parent: None,
            file: ChangedFile {
                path: "src/main.rs".into(),
                status: "M".into(),
                previous_path: None,
            },
            options: crate::history::DiffQueryOptions {
                full_context,
                ignore_whitespace: false,
            },
        };
        let mut cache = PatchCache::default();
        let text: Arc<crate::diff_encoding::DiffText> =
            Arc::new("x".repeat(PATCH_BYTES / 3).into());
        for n in 0..3 {
            cache.put(key(n, true), &text);
        }
        assert!(Arc::ptr_eq(&cache.get(&key(0, true)).unwrap(), &text));
        cache.put(key(3, true), &text);
        assert!(cache.get(&key(1, true)).is_none());
        assert!(cache.get(&key(0, true)).is_some());
        cache.put(key(3, false), &text);
        assert!(cache.get(&key(3, false)).is_none());
        cache.put(
            key(4, true),
            &Arc::new("x".repeat(PATCH_BYTES / 3 + 1).into()),
        );
        assert!(cache.get(&key(4, true)).is_none());
        let mut other = key(3, true);
        other.target.path_revision += 1;
        assert!(cache.get(&other).is_none());
        let small: Arc<crate::diff_encoding::DiffText> = Arc::new("abc".into());
        cache.put(key(2, true), &small);
        assert!(Arc::ptr_eq(&cache.get(&key(2, true)).unwrap(), &small));
        for n in 5..60 {
            cache.put(key(n, true), &small);
        }
        assert_eq!(cache.0.0.len(), PATCH_SLOTS);
    }

    #[test]
    fn deep_location_has_bounded_context_on_both_sides() {
        let near = HistoryWindow::around(None, 201);
        assert_eq!((near.offset, near.limit), (0, 400));
        let deep = HistoryWindow::around(Some("HEAD".into()), 20_000);
        assert_eq!((deep.offset, deep.limit), (19_900, 200));
    }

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
    fn small_history_pages_share_the_budget_and_eviction_respects_recency() {
        let mut cache = BrowseCache::default();
        let repo = |id| WorktreeTarget {
            id: WorktreeId::new(id).unwrap(),
            root: id.to_string().into(),
            path_revision: 1,
        };
        let head = Some("HEAD".to_owned());
        let mut page = Page::new(Vec::new());
        // Model sixteen half-size pages without allocating the payloads.
        page.bytes = MAX_PAGE_BYTES / 2;
        for id in 1..=16 {
            cache.store_page(repo(id), head.clone(), false, &page);
        }
        assert!(cache.page(&repo(1), &head, false).is_some());
        page.bytes = MAX_PAGE_BYTES;
        cache.store_page(repo(17), head.clone(), false, &page);
        assert!(cache.has_head_page(&repo(1), false));
        assert!(!cache.has_head_page(&repo(2), false));
        assert!(!cache.has_head_page(&repo(3), false));
        assert!(cache.has_head_page(&repo(4), false));
        page.bytes += 1;
        cache.store_page(repo(17), head, false, &page);
        assert!(!cache.has_head_page(&repo(17), false));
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
