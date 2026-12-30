//! Presentation only. Derive an on-demand tree from registered paths, without disk scans.
use super::{GroupContainer, GroupId, Registry, RegistryGroup, RegistryNested, Result};
use crate::worktree::{WorktreeId, WorktreeTarget};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum DirectoryScope {
    Group(Option<GroupId>),
    Parent(WorktreeId),
}

// Apply outstanding group defaults before newer per-repository choices.
// A whole-group change drops older exceptions for that group.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum DirectoryPreference {
    Mode(DirectoryScope),
    Member(Option<GroupId>, WorktreeId),
    Folder(DirectoryScope, String),
}

impl DirectoryScope {
    // Registry IDs are positive, persistent and never reused. Zero represents Ungrouped.
    fn key(self) -> i64 {
        match self {
            Self::Group(id) => id.map_or(0, GroupId::get),
            Self::Parent(id) => -id.get(),
        }
    }
}

// An empty path stores the view mode. Named groups continue to use the
// existing collapsed_group_folders table for compatibility with earlier builds.
pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sidebar_directory_state (
        owner INTEGER NOT NULL,
        path TEXT NOT NULL,
        enabled INTEGER NOT NULL CHECK (enabled IN (0,1)),
        PRIMARY KEY(owner,path)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS sidebar_member_modes (
        group_id INTEGER NOT NULL CHECK (group_id >= 0),
        parent_id INTEGER NOT NULL REFERENCES worktrees(id) ON DELETE CASCADE,
        enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
        PRIMARY KEY(group_id,parent_id)
    ) STRICT, WITHOUT ROWID;
    CREATE TRIGGER IF NOT EXISTS sidebar_member_removed AFTER DELETE ON group_members
    BEGIN DELETE FROM sidebar_member_modes WHERE group_id=OLD.group_id AND parent_id=OLD.worktree_id; END;
    CREATE TRIGGER IF NOT EXISTS sidebar_member_grouped AFTER INSERT ON group_members
    BEGIN DELETE FROM sidebar_member_modes WHERE group_id=0 AND parent_id=NEW.worktree_id; END;
    CREATE TRIGGER IF NOT EXISTS directory_group_deleted AFTER DELETE ON groups
    BEGIN DELETE FROM sidebar_directory_state WHERE owner = OLD.id; END;
    CREATE TRIGGER IF NOT EXISTS directory_parent_deleted AFTER DELETE ON worktrees
    BEGIN DELETE FROM sidebar_directory_state WHERE owner = -OLD.id; END;
";

impl Registry {
    pub(crate) fn save_directory_preference(
        &mut self,
        edit: &DirectoryPreference,
        enabled: bool,
    ) -> Result<()> {
        match edit {
            DirectoryPreference::Mode(scope @ DirectoryScope::Group(_)) => {
                let tx = self.connection.transaction()?;
                save_state(&tx, *scope, "", enabled)?;
                tx.execute(
                    "DELETE FROM sidebar_member_modes WHERE group_id=?1",
                    [scope.key()],
                )?;
                tx.commit()?;
            }
            DirectoryPreference::Member(group, parent) => {
                self.connection.execute(
                    "INSERT INTO sidebar_member_modes (group_id,parent_id,enabled)
                     SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM worktrees WHERE id=?2)
                       AND (CASE WHEN ?1=0 THEN NOT EXISTS(SELECT 1 FROM group_members WHERE worktree_id=?2)
                            ELSE EXISTS(SELECT 1 FROM group_members WHERE group_id=?1 AND worktree_id=?2) END)
                     ON CONFLICT(group_id,parent_id) DO UPDATE SET enabled=excluded.enabled",
                    params![DirectoryScope::Group(*group).key(),parent.get(),enabled])?;
            }
            DirectoryPreference::Mode(scope) => save_state(&self.connection, *scope, "", enabled)?,
            DirectoryPreference::Folder(scope, path) => {
                self.set_directory_state(*scope, path, enabled)?
            }
        }
        Ok(())
    }

    fn set_directory_state(
        &mut self,
        scope: DirectoryScope,
        path: &str,
        enabled: bool,
    ) -> Result<()> {
        if !path.is_empty() {
            if let DirectoryScope::Group(Some(group)) = scope {
                return self.set_group_folder_expanded(group, path, enabled);
            }
            if enabled {
                self.connection.execute(
                    "DELETE FROM sidebar_directory_state WHERE owner=?1 AND path=?2",
                    params![scope.key(), path],
                )?;
                return Ok(());
            }
        }
        save_state(&self.connection, scope, path, enabled)
    }
}

pub(super) fn save_state(
    db: &Connection,
    scope: DirectoryScope,
    path: &str,
    enabled: bool,
) -> Result<()> {
    db.execute(
        "INSERT INTO sidebar_directory_state (owner,path,enabled) VALUES (?1,?2,?3)
             ON CONFLICT(owner,path) DO UPDATE SET enabled=excluded.enabled",
        params![scope.key(), path, enabled],
    )?;
    Ok(())
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Settings {
    modes: BTreeMap<i64, bool>,
    folds: BTreeMap<i64, BTreeSet<String>>,
    members: MemberModes,
}

impl Settings {
    pub(super) fn read(db: &Connection) -> Result<Self> {
        let mut state = Self::default();
        let mut stmt = db.prepare(
            "SELECT owner,path,enabled FROM sidebar_directory_state
            UNION ALL SELECT group_id,folder,0 FROM collapsed_group_folders",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let owner = row.get(0)?;
            let path: String = row.get(1)?;
            if path.is_empty() {
                state.modes.insert(owner, row.get(2)?);
            } else {
                state.folds.entry(owner).or_default().insert(path);
            }
        }
        let mut stmt = db.prepare("SELECT group_id,parent_id,enabled FROM sidebar_member_modes")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let group = (id != 0).then_some(GroupId(id));
            let parent = super::read_worktree_id(row, 1)?;
            state
                .members
                .entry(group)
                .or_default()
                .insert(parent, row.get(2)?);
        }
        Ok(state)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryNode {
    pub key: Arc<str>,
    pub name: Arc<str>,
    pub parent: Option<usize>,
    pub depth: usize,
    /// Only true between two unbranched, repository-free transit folders.
    /// Computed before filtering so a hidden sibling cannot change the path.
    pub join_next: bool,
    /// A repository that occupies this directory's own row.
    pub repo: Option<WorktreeId>,
    /// Exclusive end of this subtree in preorder.
    pub end: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Entry {
    flat_label: Option<Arc<str>>,
    outside: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryView {
    pub enabled: bool,
    pub shared: bool,
    pub(crate) explicit: bool,
    pub collapsed: BTreeSet<String>,
    pub nodes: Vec<DirectoryNode>,
    owners: BTreeMap<WorktreeId, usize>,
    folders: BTreeMap<WorktreeId, usize>,
    aliases: BTreeMap<Arc<str>, usize>,
    by_key: BTreeMap<Arc<str>, usize>,
    entries: BTreeMap<WorktreeId, Entry>,
    // Shared only while a worker is materializing the tree.
    pub(crate) pending: Option<Arc<DirectoryPlan>>,
    pub(crate) building: bool,
}

impl DirectoryView {
    pub fn has_folders(&self) -> bool {
        self.pending.is_some() || !self.nodes.is_empty()
    }

    pub fn branch(&self, id: WorktreeId) -> Option<usize> {
        self.owners.get(&id).copied()
    }

    pub fn folder(&self, id: WorktreeId) -> Option<usize> {
        self.folders.get(&id).copied()
    }

    pub fn index(&self, key: &str) -> Option<usize> {
        self.by_key.get(key).copied()
    }

    pub fn ancestors(&self, id: WorktreeId) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.folder(id), |&i| self.nodes[i].parent)
    }

    pub fn label(&self, id: WorktreeId) -> Option<&str> {
        self.label_for(id, self.enabled)
    }

    pub fn label_for(&self, id: WorktreeId, by_folder: bool) -> Option<&str> {
        let entry = self.entries.get(&id)?;
        if by_folder && !entry.outside {
            None
        } else {
            entry.flat_label.as_deref()
        }
    }

    pub fn contains(&self, folder: usize, id: WorktreeId) -> bool {
        self.nodes.get(folder).is_some_and(|n| {
            self.folder(id)
                .is_some_and(|i| (folder..n.end).contains(&i))
        })
    }

    pub fn path_visible(&self, id: WorktreeId) -> bool {
        !self.enabled
            || self
                .ancestors(id)
                .all(|i| !self.collapsed.contains(self.nodes[i].key.as_ref()))
    }
}

type MemberModes = BTreeMap<Option<GroupId>, BTreeMap<WorktreeId, bool>>;
type Nested = BTreeMap<WorktreeId, RegistryNested>;
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryIndex {
    pub views: BTreeMap<DirectoryScope, DirectoryView>,
    members: MemberModes,
    // Members explicitly listed alongside their own nested parent. Keep
    // both memberships in storage and give the tree one navigation target.
    pub(crate) overlaps: BTreeMap<(Option<GroupId>, WorktreeId), WorktreeId>,
    // The original associations stay intact for detach and removal.
    pub(crate) projected: Option<Nested>,
    pub(crate) source: BTreeMap<(WorktreeId, WorktreeId), WorktreeId>,
}

impl DirectoryIndex {
    pub(crate) fn mode_in(&self, group: Option<GroupId>, scope: DirectoryScope) -> bool {
        if let DirectoryScope::Parent(id) = scope {
            if let Some(&value) = self.members.get(&group).and_then(|map| map.get(&id)) {
                return value;
            }
            if let Some(v) = self
                .views
                .get(&DirectoryScope::Group(group))
                .filter(|v| v.explicit)
            {
                return v.enabled;
            }
        }
        self.views.get(&scope).is_some_and(|v| v.enabled)
    }

    pub(crate) fn apply(&mut self, edit: &DirectoryPreference, enabled: bool) {
        match edit {
            DirectoryPreference::Mode(scope) => {
                let view = self.views.entry(*scope).or_default();
                view.enabled = enabled;
                view.explicit = true;
                if let DirectoryScope::Group(group) = scope {
                    self.members.remove(group);
                }
            }
            DirectoryPreference::Member(group, parent) => {
                self.members
                    .entry(*group)
                    .or_default()
                    .insert(*parent, enabled);
            }
            DirectoryPreference::Folder(scope, key) => {
                if let Some(v) = self.views.get_mut(scope) {
                    if enabled {
                        v.collapsed.remove(key);
                    } else {
                        v.collapsed.insert(key.clone());
                    }
                }
            }
        }
    }

    pub(super) fn build(
        worktrees: &[WorktreeTarget],
        groups: &BTreeMap<GroupId, RegistryGroup>,
        containers: &BTreeMap<GroupId, GroupContainer>,
        nested: &Nested,
        mut state: Settings,
    ) -> Self {
        let paths: BTreeMap<_, _> = worktrees.iter().map(|t| (t.id, t.root.as_path())).collect();
        let assigned: BTreeSet<_> = groups
            .values()
            .flat_map(|g| g.members.iter().copied())
            .collect();
        let children: BTreeSet<_> = nested
            .values()
            .flat_map(|n| n.children.iter().copied())
            .collect();
        let mut index = Self::project(nested, &children, &assigned);
        index.members = state.members;
        let mut add =
            |scope: DirectoryScope, ids: &[WorktreeId], base: Option<&Path>, bound: bool| {
                let members: Vec<_> = ids
                    .iter()
                    .filter_map(|id| Some((*id, *paths.get(id)?)))
                    .collect();
                let mut view = layout(&members, base, bound);
                view.explicit = state.modes.contains_key(&scope.key());
                view.enabled = state.modes.get(&scope.key()).copied().unwrap_or(bound);
                view.collapsed = state.folds.remove(&scope.key()).unwrap_or_default();
                if view.has_folders()
                    || !view.entries.is_empty()
                    || view.explicit
                    || view.enabled
                    || !view.collapsed.is_empty()
                {
                    index.views.insert(scope, view);
                }
            };
        for (&id, group) in groups {
            let root = containers.get(&id).map(|c| c.root.as_path());
            add(
                DirectoryScope::Group(Some(id)),
                &group.members,
                root,
                root.is_some(),
            );
        }
        let loose: Vec<_> = paths
            .keys()
            .filter(|id| !assigned.contains(id) && !children.contains(id))
            .copied()
            .collect();
        add(DirectoryScope::Group(None), &loose, None, false);
        for (&parent, entry) in index.projected.as_ref().unwrap_or(nested) {
            add(
                DirectoryScope::Parent(parent),
                &entry.children,
                paths.get(&parent).copied(),
                false,
            );
        }
        // A group may opt in to the tree while its parent repositories still
        // have a flat default. Resolve exceptions before preparing any paths.
        let mut required = BTreeSet::new();
        let mut assigned_parents = BTreeSet::new();
        for (group, members) in groups
            .iter()
            .map(|(id, g)| (Some(*id), g.members.as_slice()))
            .chain(std::iter::once((None, loose.as_slice())))
        {
            let scope = DirectoryScope::Group(group);
            if index.mode_in(group, scope) {
                required.insert(scope);
            }
            let mut direct = None;
            for &id in members {
                let scope = DirectoryScope::Parent(id);
                if !nested.contains_key(&id) {
                    continue;
                }
                if members.len() > 1
                    && let Some(entry) = index.projected.as_ref().unwrap_or(nested).get(&id)
                {
                    let set = direct
                        .get_or_insert_with(|| members.iter().copied().collect::<BTreeSet<_>>());
                    for &child in &entry.children {
                        if set.contains(&child) && !nested.contains_key(&child) {
                            index.overlaps.insert((group, child), id);
                        }
                    }
                }
                if !assigned_parents.insert(id)
                    && let Some(v) = index.views.get_mut(&scope)
                {
                    v.shared = true;
                }
                if index.mode_in(group, scope) {
                    required.insert(scope);
                }
            }
        }
        for scope in required {
            if let Some(view) = index.views.get_mut(&scope)
                && let Some(plan) = view.pending.take()
            {
                view.install(plan.materialize());
            }
        }
        index
    }

    fn project(
        original: &Nested,
        nested: &BTreeSet<WorktreeId>,
        grouped: &BTreeSet<WorktreeId>,
    ) -> Self {
        let mut index = Self::default();
        let visible = |id: &WorktreeId| !nested.contains(id) || grouped.contains(id);
        if original.keys().all(visible) {
            return index;
        }
        let mut projected = Nested::new();
        let mut queue = VecDeque::new();
        let mut visited = BTreeSet::new();
        for (&root, entry) in original.iter().filter(|(id, _)| visible(id)) {
            projected.insert(root, entry.clone());
            queue.push_back((root, root));
        }
        while let Some((root, parent)) = queue.pop_front() {
            if !visited.insert(parent) {
                continue;
            }
            for &child in &original[&parent].children {
                if !visible(&child) && original.contains_key(&child) {
                    queue.push_back((root, child));
                }
                if parent != root
                    && child != root
                    && original[&root].children.binary_search(&child).is_err()
                    && !index.source.contains_key(&(root, child))
                {
                    projected.get_mut(&root).unwrap().children.push(child);
                    index.source.insert((root, child), parent);
                }
            }
        }
        index.projected = Some(projected);
        index
    }
}

fn display(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

fn common_parent<'a>(members: &[(WorktreeId, &'a Path)]) -> Option<&'a Path> {
    let mut root = members.first()?.1.parent()?;
    for (_, path) in &members[1..] {
        let parent = path.parent()?;
        while !parent.starts_with(root) {
            root = root.parent()?;
        }
    }
    Some(root)
}

/// Source paths are already normalized by the registry. A flat view keeps
/// only the input for a possible future request and the duplicate labels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DirectoryPlan {
    paths: Vec<(WorktreeId, PathBuf)>,
    legacy_root: Option<PathBuf>,
}

fn layout(members: &[(WorktreeId, &Path)], base: Option<&Path>, bound: bool) -> DirectoryView {
    let mut view = DirectoryView::default();
    let common = common_parent(members);
    let root = base.or(common);
    let mut paths = Vec::new();
    let mut names = BTreeMap::<String, Vec<(WorktreeId, &Path)>>::new();
    let mut has_folders = false;
    for &(id, path) in members {
        let Some(name) = path.file_name() else {
            continue;
        };
        let relative = root
            .and_then(|r| path.strip_prefix(r).ok())
            .filter(|p| !p.as_os_str().is_empty());
        names
            .entry(name.to_string_lossy().to_lowercase())
            .or_default()
            .push((id, path));
        if let Some(p) = relative {
            has_folders |= p.parent().is_some_and(|p| !p.as_os_str().is_empty());
            paths.push((id, p.to_owned()));
        } else {
            view.entries.entry(id).or_default().outside = true;
        }
    }
    // Adjacent names in reversed component order bound the shortest
    // distinguishing suffix. Avoid constructing every suffix of a long path.
    for duplicates in names.values().filter(|v| v.len() > 1) {
        let mut labels: Vec<_> = duplicates
            .iter()
            .map(|&(id, path)| {
                let parts = path
                    .iter()
                    .rev()
                    .map(|p| p.to_string_lossy().to_lowercase())
                    .collect::<Vec<_>>();
                (parts, id, path)
            })
            .collect();
        labels.sort_unstable();
        for (i, (parts, id, path)) in labels.iter().enumerate() {
            let shared = [i.wrapping_sub(1), i + 1]
                .into_iter()
                .filter_map(|j| labels.get(j))
                .map(|(other, _, _)| parts.iter().zip(other).take_while(|(a, b)| a == b).count())
                .max()
                .unwrap_or(0);
            let keep = parts.len().saturating_sub(shared + 1);
            let suffix = path.iter().skip(keep).collect::<PathBuf>();
            view.entries.entry(*id).or_default().flat_label = Some(Arc::from(display(&suffix)));
        }
    }
    if has_folders {
        let legacy_root = common
            .filter(|_| !bound)
            .and_then(|c| c.strip_prefix(root?).ok())
            .filter(|r| !r.as_os_str().is_empty())
            .map(Path::to_owned);
        view.pending = Some(Arc::new(DirectoryPlan { paths, legacy_root }));
    }
    view
}

// Retain readable keys for existing workspaces. Incrementally digest the
// encoded components for unrepresentable or very long prefixes. Even a
// single deep path must not allocate or hash every full prefix repeatedly.
struct Prefix {
    text: PathBuf,
    long: Option<sha2::Sha256>,
}
impl Prefix {
    fn new(path: &Path) -> Self {
        Self {
            text: PathBuf::new(),
            long: (path.as_os_str().len() > 512 || path.to_str().is_none())
                .then(sha2::Sha256::default),
        }
    }

    fn push(&mut self, part: &std::ffi::OsStr) {
        let from = self.text.as_os_str().len();
        self.text.push(part);
        if let Some(hash) = &mut self.long {
            use sha2::Digest;
            hash.update(&self.text.as_os_str().as_encoded_bytes()[from..]);
        }
    }

    fn key(&self) -> Arc<str> {
        if self.text.as_os_str().len() <= 512
            && let Some(text) = self.text.to_str()
        {
            return Arc::from(text.replace(std::path::MAIN_SEPARATOR, "/"));
        }
        use sha2::Digest;
        let digest = self
            .long
            .as_ref()
            .expect("encoded directory path")
            .clone()
            .finalize();
        Arc::from(format!("/@{digest:x}"))
    }
}

impl DirectoryPlan {
    pub(crate) fn materialize(&self) -> DirectoryView {
        let mut tree = DirectoryView::default();
        let mut ordered: Vec<_> = self
            .paths
            .iter()
            .map(|(id, p)| (p.as_path(), *id))
            .collect();
        ordered.sort_unstable();
        // Only interior nodes need storage. Sorted path components keep every
        // subtree contiguous. Iteration also handles very deep registered paths.
        let mut stack: Vec<usize> = Vec::new();
        let mut previous = Path::new("");
        let legacy_depth = self.legacy_root.as_ref().map(|p| p.iter().count());
        let mut owner = None;
        for (i, &(path, id)) in ordered.iter().enumerate() {
            let parent = path.parent().unwrap_or(Path::new(""));
            let shared = previous
                .iter()
                .zip(parent.iter())
                .take_while(|(a, b)| a == b)
                .count();
            previous = parent;
            for ix in stack.drain(shared..) {
                tree.nodes[ix].end = tree.nodes.len();
            }
            let mut prefix = Prefix::new(parent);
            let mut legacy = legacy_depth.map(|n| (n, Prefix::new(parent)));
            for (depth, part) in parent.iter().enumerate() {
                prefix.push(part);
                if let Some((skip, short)) = &mut legacy
                    && depth >= *skip
                {
                    short.push(part);
                }
                if depth < shared {
                    continue;
                }
                let idx = tree.nodes.len();
                let key = prefix.key();
                // If a path is both checkout and folder, its registration
                // immediately precedes the first descendant in sorted order.
                let repo = owner.filter(|(n, _)| *n == depth + 1).map(|(_, id)| id);
                if let Some(owner) = repo {
                    tree.owners.insert(owner, idx);
                }
                tree.nodes.push(DirectoryNode {
                    key: key.clone(),
                    name: Arc::from(part.to_string_lossy().as_ref()),
                    parent: stack.last().copied(),
                    depth: stack.len(),
                    join_next: false,
                    repo,
                    end: 0,
                });
                tree.by_key.insert(key, idx);
                if let Some((skip, short)) = &legacy
                    && depth >= *skip
                {
                    tree.aliases.insert(short.key(), idx);
                }
                stack.push(idx);
            }
            if let Some(idx) = stack.last() {
                tree.folders.insert(id, *idx);
            }
            owner = ordered
                .get(i + 1)
                .filter(|(next, _)| next.starts_with(path))
                .map(|_| (path.iter().count(), id));
        }
        for ix in stack {
            tree.nodes[ix].end = tree.nodes.len();
        }

        // Preorder makes the only child adjacent and gives it the same
        // subtree end. Leaves are not nodes, so check direct checkouts too.
        let mut transit = vec![false; tree.nodes.len()];
        for (i, pair) in tree.nodes.windows(2).enumerate() {
            transit[i] = pair[0].repo.is_none()
                && pair[1].parent == Some(i)
                && pair[1].repo.is_none()
                && pair[0].end == pair[1].end;
        }
        for &i in tree.folders.values() {
            transit[i] = false;
        }
        for (node, pair) in tree.nodes.iter_mut().zip(transit.windows(2)) {
            node.join_next = pair[0] && pair[1];
        }
        tree
    }
}

impl DirectoryView {
    pub(crate) fn install(&mut self, mut tree: DirectoryView) {
        // Only reuse keys actually present in the old preference store. A
        // real path at the new root always wins over a legacy shorthand.
        for old in &self.collapsed {
            if !tree.by_key.contains_key(old.as_str())
                && let Some(&idx) = tree.aliases.get(old.as_str())
                && !self.collapsed.contains(tree.nodes[idx].key.as_ref())
            {
                let key: Arc<str> = Arc::from(old.as_str());
                tree.nodes[idx].key = key.clone();
                tree.by_key.insert(key, idx);
            }
        }
        self.by_key = tree.by_key;
        self.folders = tree.folders;
        self.owners = tree.owners;
        self.nodes = tree.nodes;
        self.pending = None;
        self.building = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn id(n: i64) -> WorktreeId {
        WorktreeId::new(n).unwrap()
    }
    fn plan(paths: &[&str]) -> DirectoryView {
        let roots: Vec<_> = paths
            .iter()
            .map(|path| Path::new("owner").join(path))
            .collect();
        let members: Vec<_> = roots
            .iter()
            .enumerate()
            .map(|(i, p)| (id(i as i64 + 1), p.as_path()))
            .collect();
        let mut v = layout(&members, Some(Path::new("owner")), false);
        let pending = v.pending.take().unwrap();
        assert!(v.nodes.is_empty());
        v.install(pending.materialize());
        v
    }

    #[test]
    fn flat_groups_do_not_build_paths_and_legacy_folds_keep_their_saved_key() {
        let input = [
            (id(1), Path::new("root/source/common/client")),
            (id(2), Path::new("root/source/other/client")),
        ];
        let mut v = layout(&input, Some(Path::new("root")), false);
        assert!(v.has_folders());
        assert!(v.nodes.is_empty() && v.folders.is_empty());
        assert_eq!(v.label(id(1)), Some("common/client"));
        v.enabled = true;
        v.collapsed.insert("common".into());
        v.install(v.pending.clone().unwrap().materialize());
        assert_eq!(v.nodes.len(), 3);
        assert!(!v.path_visible(id(1)));
        assert!(v.path_visible(id(2)));
        assert_eq!(v.index("source/common"), v.index("common"));
        assert_eq!(&*v.nodes[v.folder(id(1)).unwrap()].key, "common");
    }

    #[test]
    fn compact_runs_stop_before_a_repository_a_direct_child_or_a_split() {
        let view = plan(&[
            "platform",
            "platform/api",
            "platform/api/modules/payments/regions/region-api",
            "platform/api/modules/payments/regions/asia/checkout/production/client",
            "platform/api/modules/payments/regions/asia/checkout/staging/client",
            "platform/api/modules/payments/regions/europe/checkout/production/client",
            "tools/cli",
        ]);
        let merged: Vec<_> = view
            .nodes
            .iter()
            .filter(|node| node.join_next)
            .map(|node| node.key.as_ref())
            .collect();
        assert_eq!(
            merged,
            [
                "platform/api/modules",
                "platform/api/modules/payments/regions/europe",
            ]
        );
        // A single path with both a direct checkout and one subfolder must
        // also survive. Counting only subfolders would erroneously hide it.
        let mixed = plan(&["a/b/c/cli", "a/b/c/d/e/lib"]);
        assert!(!mixed.nodes[mixed.index("a/b").unwrap()].join_next);
        assert!(!mixed.nodes[mixed.index("a/b/c").unwrap()].join_next);
    }

    #[test]
    fn very_deep_paths_keep_distinct_bounded_keys_and_independent_folds() {
        let a = "long-parent/".repeat(256);
        let mut v = plan(&[&format!("{a}one/service"), &format!("{a}two/service")]);
        v.enabled = true;
        assert_eq!(v.nodes.len(), 258);
        assert_eq!(v.by_key.len(), 258);
        assert!(v.nodes.iter().all(|n| n.key.len() <= 512));
        assert_eq!(v.ancestors(id(1)).count(), 257);
        let key = |i: usize| v.nodes[i].key.to_string();
        v.collapsed.insert(key(256));
        assert!(!v.path_visible(id(1)) && v.path_visible(id(2)));
        v.collapsed.insert(key(96));
        assert!(!v.path_visible(id(2)));
        v.collapsed.remove(key(96).as_str());
        assert!(!v.path_visible(id(1)) && v.path_visible(id(2)));
    }

    #[test]
    fn preserves_shared_wrapper_and_singleton_categories() {
        let v = plan(&[
            "source/common/one",
            "source/common/two",
            "source/app/main",
            "source/services/api",
        ]);
        assert_eq!(
            v.nodes.iter().map(|n| &*n.name).collect::<Vec<_>>(),
            ["source", "app", "common", "services"]
        );
        assert_eq!(v.folder(id(1)), v.folder(id(2)));
        assert_ne!(v.folder(id(1)), v.folder(id(3)));
        assert!(!v.enabled);
    }

    #[test]
    fn logical_depth_and_flat_duplicate_suffixes_are_independent() {
        let mut v = plan(&[
            "app/account/web",
            "app/cart/web",
            "service/payment/api",
            "service/order/entry",
            "service/order/one/a/b/c/d/lib/sdk",
            "service/order/two/a/b/c/d/lib/sdk",
        ]);
        assert_eq!(v.label(id(1)), Some("account/web"));
        assert_eq!(v.label(id(5)), Some("one/a/b/c/d/lib/sdk"));
        v.enabled = true;
        for k in [1, 2, 5, 6] {
            assert_eq!(v.label(id(k)), None);
        }
        let ancestors = v
            .ancestors(id(6))
            .map(|i| &*v.nodes[i].name)
            .collect::<Vec<_>>();
        assert_eq!(
            ancestors,
            ["lib", "d", "c", "b", "a", "two", "order", "service"]
        );
        v.collapsed.insert("service/order/two/a/b/c".into());
        assert!(!v.path_visible(id(6)));
        assert!(v.path_visible(id(5)));
        v.collapsed.insert("service".into());
        assert!(!v.path_visible(id(6)));
        assert!(v.path_visible(id(2)));
        v.enabled = false;
        assert!(v.path_visible(id(6)));
    }

    #[test]
    fn parent_repository_and_descendants_are_counted_under_the_same_heading() {
        let v = plan(&[
            "platform",
            "platform/service-a",
            "platform/service-a/sdk",
            "tools",
            "tools/cli",
        ]);
        let platform = v.index("platform").unwrap();
        let tools = v.index("tools").unwrap();
        assert_eq!(v.nodes[platform].repo, Some(id(1)));
        assert_eq!(v.nodes[tools].repo, Some(id(4)));
        assert!(v.contains(platform, id(3)));
        assert!(!v.contains(platform, id(4)));
        assert!(v.folder(id(1)).is_none());
        assert_eq!(v.folder(id(2)), Some(platform));
        assert_eq!(v.nodes[v.folder(id(3)).unwrap()].repo, Some(id(2)));
    }

    #[test]
    fn expands_shared_chains_and_keeps_bound_paths_stable() {
        let v = plan(&[
            "app/internal/modules/one",
            "app/internal/modules/two",
            "docs/site",
        ]);
        assert_eq!(&*v.nodes[2].key, "app/internal/modules");
        let mut v = layout(
            &[
                (id(1), Path::new("bound/task/web")),
                (id(2), Path::new("outside/task/web")),
            ],
            Some(Path::new("bound")),
            true,
        );
        v.enabled = true;
        v.install(v.pending.clone().unwrap().materialize());
        assert_eq!(v.folder(id(1)), Some(0));
        assert_eq!(v.folder(id(2)), None);
        assert_eq!(v.label(id(2)), Some("outside/task/web"));
    }
}
