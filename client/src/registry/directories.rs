//! Presentation only. Derive a bounded directory outline from the registered
//! paths on the registry worker, without walking the filesystem.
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
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Entry {
    folder: Option<usize>,
    flat_label: Option<Arc<str>>,
    tree_label: Option<Arc<str>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryView {
    pub enabled: bool,
    // A stored flat choice must override an existing parent's directory view.
    pub(crate) explicit: bool,
    pub collapsed: BTreeSet<String>,
    pub nodes: Vec<DirectoryNode>,
    entries: BTreeMap<WorktreeId, Entry>,
}

impl DirectoryView {
    pub fn folder(&self, id: WorktreeId) -> Option<usize> {
        self.entries.get(&id)?.folder
    }

    pub fn label(&self, id: WorktreeId) -> Option<&str> {
        self.label_for(id, self.enabled)
    }

    pub fn label_for(&self, id: WorktreeId, by_folder: bool) -> Option<&str> {
        let e = self.entries.get(&id)?;
        if by_folder {
            e.tree_label.as_deref()
        } else {
            e.flat_label.as_deref()
        }
    }

    pub fn contains(&self, folder: usize, id: WorktreeId) -> bool {
        self.folder(id)
            .is_some_and(|i| i == folder || self.nodes[i].parent == Some(folder))
    }

    pub(crate) fn members_in(&self, folder: usize) -> Vec<WorktreeId> {
        self.entries
            .keys()
            .copied()
            .filter(|&id| self.contains(folder, id))
            .collect()
    }

    pub fn path_visible(&self, id: WorktreeId) -> bool {
        !self.enabled
            || self.folder(id).is_none_or(|i| {
                let visible = |at: usize| !self.collapsed.contains(self.nodes[at].key.as_ref());
                visible(i) && self.nodes[i].parent.is_none_or(visible)
            })
    }
}

type MemberModes = BTreeMap<Option<GroupId>, BTreeMap<WorktreeId, bool>>;
type Nested = BTreeMap<WorktreeId, RegistryNested>;
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DirectoryIndex {
    pub views: BTreeMap<DirectoryScope, DirectoryView>,
    members: MemberModes,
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
                if !view.nodes.is_empty()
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

fn layout(members: &[(WorktreeId, &Path)], base: Option<&Path>, bound: bool) -> DirectoryView {
    let mut view = DirectoryView::default();
    let common = common_parent(members);
    // Never trim the explicitly bound root of a refreshable group. In a parent
    // repo, omit a shared wrapper (e.g. originSource) only if there is a split.
    let root = if bound {
        base
    } else {
        common
            .filter(|path| {
                base.is_none_or(|b| path.starts_with(b))
                    && members.iter().any(|(_, p)| p.parent() != Some(*path))
            })
            .or(base)
            .or(common)
    };
    let mut names = BTreeMap::new();
    let mut suffixes = BTreeMap::new();
    let mut buckets = BTreeMap::<PathBuf, Vec<(WorktreeId, &Path)>>::new();
    for &(id, path) in members {
        let Some(name) = path.file_name() else {
            continue;
        };
        *names
            .entry(name.to_string_lossy().to_lowercase())
            .or_insert(0usize) += 1;
        let short = path
            .parent()
            .and_then(Path::parent)
            .and_then(|b| path.strip_prefix(b).ok())
            .unwrap_or(path);
        *suffixes
            .entry(display(short).to_lowercase())
            .or_insert(0usize) += 1;
        if let Some(relative) = root.and_then(|r| path.strip_prefix(r).ok())
            && let Some(parent) = relative.parent()
            && let Some(first) = parent.iter().next()
        {
            buckets
                .entry(first.into())
                .or_default()
                .push((id, relative));
        }
    }
    for &(id, path) in members {
        let Some(name) = path.file_name() else {
            continue;
        };
        // If a repository is itself the top folder of other checkouts, keep
        // its actionable row inside that heading, not as a separate sibling.
        if let Some(relative) = root.and_then(|r| path.strip_prefix(r).ok())
            && let Some(items) = buckets.get_mut(relative)
        {
            items.push((id, relative));
        }
        if names[&name.to_string_lossy().to_lowercase()] < 2 {
            continue;
        }
        let short = path
            .parent()
            .and_then(Path::parent)
            .and_then(|b| path.strip_prefix(b).ok())
            .unwrap_or(path);
        let label = if suffixes[&display(short).to_lowercase()] > 1 {
            display(
                base.or(common)
                    .and_then(|r| path.strip_prefix(r).ok())
                    .unwrap_or(path),
            )
        } else {
            display(short)
        };
        let label: Arc<str> = Arc::from(label);
        view.entries.insert(
            id,
            Entry {
                flat_label: Some(label.clone()),
                tree_label: Some(label),
                folder: None,
            },
        );
    }
    for (first, items) in buckets {
        // Compress chains with no choices, but keep a stable first-level heading
        // for a single repository. One additional branching level is enough.
        let folder = if items.len() > 1 {
            common_parent(&items)
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(&first)
        } else {
            &first
        };
        let first_index = view.nodes.len();
        let name: Arc<str> = Arc::from(display(folder));
        view.nodes.push(DirectoryNode {
            key: if bound {
                Arc::from(display(&first))
            } else {
                name.clone()
            },
            name,
            parent: None,
        });
        let mut sub = BTreeMap::<PathBuf, Vec<(WorktreeId, &Path)>>::new();
        for &(id, path) in &items {
            let Ok(tail) = path.strip_prefix(folder) else {
                continue;
            };
            if let Some(next) = tail.parent().and_then(|p| p.iter().next()) {
                sub.entry(next.into()).or_default().push((id, tail));
            } else {
                view.place(id, first_index, tail);
            }
        }
        for (_, leaves) in sub {
            if leaves.len() == 1 {
                view.place(leaves[0].0, first_index, leaves[0].1);
                continue;
            }
            let prefix = common_parent(&leaves).unwrap();
            let second = view.nodes.len();
            view.nodes.push(DirectoryNode {
                key: Arc::from(display(&folder.join(prefix))),
                name: Arc::from(display(prefix)),
                parent: Some(first_index),
            });
            for (id, path) in leaves {
                view.place(id, second, path.strip_prefix(prefix).unwrap());
            }
        }
    }
    view
}

impl DirectoryView {
    fn place(&mut self, id: WorktreeId, index: usize, tail: &Path) {
        let entry = self.entries.entry(id).or_default();
        entry.folder = Some(index);
        entry.tree_label = tail.iter().nth(1).map(|_| Arc::from(display(tail)));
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
        layout(&members, Some(Path::new("owner")), false)
    }

    #[test]
    fn skips_only_the_shared_wrapper_and_keeps_singleton_categories() {
        let v = plan(&[
            "source/common/one",
            "source/common/two",
            "source/app/main",
            "source/services/api",
        ]);
        assert_eq!(
            v.nodes.iter().map(|n| &*n.name).collect::<Vec<_>>(),
            ["app", "common", "services"]
        );
        assert_eq!(v.folder(id(1)), v.folder(id(2)));
        assert_ne!(v.folder(id(1)), v.folder(id(3)));
        assert!(!v.enabled);
    }

    #[test]
    fn two_headings_bound_indentation_without_losing_deeper_context() {
        let mut v = plan(&[
            "app/account/web",
            "app/cart/web",
            "service/payment/api",
            "service/order/entry",
            "service/order/one/a/b/c/d/lib/sdk",
            "service/order/two/a/b/c/d/lib/sdk",
        ]);
        assert_eq!(v.label(id(1)), Some("account/web"));
        assert_eq!(v.label(id(5)), Some("service/order/one/a/b/c/d/lib/sdk"));
        v.enabled = true;
        assert_eq!(v.label(id(1)), Some("account/web"));
        assert_eq!(v.label(id(2)), Some("cart/web"));
        assert_eq!(v.label(id(5)), Some("one/a/b/c/d/lib/sdk"));
        assert_eq!(v.label(id(6)), Some("two/a/b/c/d/lib/sdk"));
        let second = v.folder(id(6)).unwrap();
        let first = v.nodes[second].parent.unwrap();
        assert_eq!(&*v.nodes[first].key, "service");
        assert_eq!(&*v.nodes[second].key, "service/order");
        assert!(v.nodes[first].parent.is_none());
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
        let platform = v.folder(id(1)).unwrap();
        let tools = v.folder(id(4)).unwrap();
        assert_eq!(&*v.nodes[platform].name, "platform");
        assert_eq!(v.members_in(platform), [id(1), id(2), id(3)]);
        assert_eq!(v.members_in(tools), [id(4), id(5)]);
    }

    #[test]
    fn compresses_shared_chains_and_keeps_bound_paths_stable() {
        let v = plan(&[
            "app/internal/modules/one",
            "app/internal/modules/two",
            "docs/site",
        ]);
        assert_eq!(&*v.nodes[0].name, "app/internal/modules");
        let mut v = layout(
            &[
                (id(1), Path::new("bound/task/web")),
                (id(2), Path::new("outside/task/web")),
            ],
            Some(Path::new("bound")),
            true,
        );
        v.enabled = true;
        assert_eq!(v.folder(id(1)), Some(0));
        assert_eq!(v.folder(id(2)), None);
        assert_eq!(v.label(id(2)), Some("outside/task/web"));
    }
}
