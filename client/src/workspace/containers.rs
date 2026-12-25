//! A folder refresh proposes membership changes. Scanning never mutates the registry.
use super::*;
use crate::nested::{ScanMode, scan_for_import};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FolderChanges {
    group: GroupId,
    root: PathBuf,
    members: Arc<[WorktreeTarget]>,
    additions: BTreeSet<PathBuf>,
    missing: BTreeMap<PathBuf, WorktreeId>,
}

impl FolderChanges {
    pub fn is_missing(&self, path: &Path) -> bool {
        self.missing.contains_key(path)
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.additions.len(), self.missing.len())
    }

    fn current(&self, ws: &Workspace) -> bool {
        ws.group_containers
            .get(&self.group)
            .is_some_and(|c| c.root == self.root && Arc::ptr_eq(&self.members, &c.members))
    }
}

// git discovery can walk up to an enclosing repository after a directory
// changes. Never silently substitute that parent for the selected path.
pub(super) fn verified_roots(root: &Path, paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    let expected: BTreeSet<_> = paths.iter().cloned().collect();
    if paths.len() != expected.len() || expected.iter().any(|p| p == root || !p.starts_with(root)) {
        return Err(tr!(NESTED_RESCAN_CHANGED).into());
    }
    let resolved = discover_unique_roots(&paths);
    if resolved.len() != expected.len() || resolved.iter().any(|p| !expected.contains(p)) {
        return Err(tr!(NESTED_RESCAN_CHANGED).into());
    }
    Ok(resolved)
}

fn scan(
    group: GroupId,
    root: PathBuf,
    members: Arc<[WorktreeTarget]>,
    token: std::sync::Weak<()>,
) -> Result<Box<ContainerDiscovery>, String> {
    // Review folder scan
    let live = || token.strong_count() != 0;
    if !live() || std::fs::canonicalize(&root).as_ref().ok() != Some(&root) {
        return Err(tr!(NESTED_RESCAN_CHANGED).into());
    }
    let started = Instant::now();
    let mut found = scan_for_import(&root, ScanMode::Quick, &BTreeSet::new(), |_| live())
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let known: BTreeSet<_> = members.iter().map(|t| t.root.as_path()).collect();
    let mut observed = BTreeSet::new();
    found.repos.retain(|r| {
        if known.contains(r.root.as_path()) {
            observed.insert(r.root.clone());
            return false;
        }
        // Don't promote a surviving nested repository when its parent goes offline.
        !r.root
            .ancestors()
            .skip(1)
            .take_while(|p| *p != root)
            .any(|p| known.contains(p))
    });
    let additions = found.repos.iter().map(|r| r.root.clone()).collect();
    let mut missing = BTreeMap::new();
    if !found.truncated && !found.incomplete {
        for t in members.iter() {
            if !live() {
                return Err(tr!(NESTED_RESCAN_CHANGED).into());
            }
            if !t.root.starts_with(&root) || observed.contains(&t.root) {
                continue;
            }
            if started.elapsed().as_secs() >= 20 || missing.len() >= DEFAULT_MAX_DIRS {
                found.truncated = true;
                break;
            }
            match t.root.join(".git").try_exists() {
                Ok(false) => {
                    missing.insert(t.root.clone(), t.id);
                }
                Err(_) => {
                    found.incomplete = true;
                    break;
                }
                Ok(true) => {}
            }
        }
    }
    // Partial scans must not offer removals, even if a prefix looked complete.
    if found.truncated || found.incomplete {
        missing.clear();
    }
    for path in missing.keys() {
        found.repos.push(DiscoveredNestedRepo {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            relative_path: path
                .strip_prefix(&root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/"),
            root: path.clone(),
        });
    }
    Ok(Box::new(ContainerDiscovery {
        enclosing: None,
        folder_name: container_name(&root),
        container: root.clone(),
        group: Some(group),
        refresh: Some(Arc::new(FolderChanges {
            group,
            root,
            members,
            additions,
            missing,
        })),
        repos: found.repos,
        truncated: found.truncated,
        incomplete: found.incomplete,
    }))
}

impl Workspace {
    pub fn scanning_folder(&self, group: GroupId) -> bool {
        self.folder_scan
            .as_ref()
            .is_some_and(|(id, _, _)| *id == group)
    }

    pub fn folder_visible(&self, group: GroupId, member: WorktreeId) -> bool {
        self.item_visible(DirectoryScope::Group(Some(group)), member)
    }

    pub fn directory_open(&self, scope: DirectoryScope, index: usize, active: bool) -> bool {
        let Some(view) = self.directory_view(scope) else {
            return true;
        };
        let Some(node) = view.nodes.get(index) else {
            return true;
        };
        !view.collapsed.contains(node.key.as_ref())
            || (active
                && !self
                    .hidden_folders
                    .get(&scope)
                    .is_some_and(|keys| keys.contains(node.key.as_ref())))
    }

    pub(super) fn item_visible(&self, scope: DirectoryScope, id: WorktreeId) -> bool {
        if !self.directory_mode(scope) {
            return true;
        }
        self.path_is_open(scope, id)
    }

    pub(super) fn item_visible_in(
        &self,
        group: Option<GroupId>,
        scope: DirectoryScope,
        id: WorktreeId,
    ) -> bool {
        !self.directory_mode_in(group, scope) || self.path_is_open(scope, id)
    }

    fn path_is_open(&self, scope: DirectoryScope, id: WorktreeId) -> bool {
        let Some(v) = self.directory_view(scope) else {
            return true;
        };
        let open = |idx| {
            self.directory_open(
                scope,
                idx,
                self.selected
                    .is_some_and(|selected| v.contains(idx, selected)),
            )
        };
        v.folder(id)
            .is_none_or(|i| open(i) && v.nodes[i].parent.is_none_or(open))
    }

    fn persist_directory(&mut self, edit: DirectoryPreference, enabled: bool) {
        let serial = self.next_id();
        self.directories.apply(&edit, enabled);
        self.pending_directories
            .insert(edit.clone(), (serial, enabled));
        self.runtime.store(move |db| {
            let error = db
                .save_directory_preference(&edit, enabled)
                .err()
                .map(|e| e.to_string());
            Ok(Event::DirectorySaved {
                edit,
                serial,
                error,
            })
        });
    }

    pub(super) fn set_member_directory_mode(
        &mut self,
        group: Option<GroupId>,
        parent: WorktreeId,
        enabled: bool,
    ) {
        let scope = DirectoryScope::Parent(parent);
        if !self
            .groups
            .iter()
            .any(|g| g.id == group && g.members.contains(&parent))
            || self.directory_mode_in(group, scope) == enabled
        {
            return;
        }
        self.persist_directory(DirectoryPreference::Member(group, parent), enabled);
        self.hidden_folders.remove(&scope);
        self.directory_revision = self.directory_revision.wrapping_add(1);
        self.bump_board_version();
    }

    pub(super) fn set_directory_mode(&mut self, scope: DirectoryScope, enabled: bool) {
        if let DirectoryScope::Group(group) = scope {
            if !self.groups.iter().any(|g| g.id == group) {
                return;
            }
            // The group choice also replaces previous exceptions, even if
            // the group itself already used this format.
            self.pending_directories
                .retain(|key, _| !matches!(key,DirectoryPreference::Member(g,_) if *g==group));
        } else if self.directory_mode(scope) == enabled {
            return;
        }
        self.persist_directory(DirectoryPreference::Mode(scope), enabled);
        self.hidden_folders.remove(&scope);
        self.directory_revision = self.directory_revision.wrapping_add(1);
        self.bump_board_version();
        if matches!(scope, DirectoryScope::Group(_))
            && self.auto_fetch.scope == crate::i18n::AutoFetchScope::ActiveAndVisibleTopLevel
        {
            self.rebuild_auto_fetch_scope();
        }
    }

    pub(super) fn set_directory_expanded(
        &mut self,
        scope: DirectoryScope,
        key: String,
        expand: bool,
    ) {
        let Some(v) = self.directories.views.get(&scope) else {
            return;
        };
        let Some(i) = v.nodes.iter().position(|n| n.key.as_ref() == key) else {
            return;
        };
        if expand {
            if let Some(hidden) = self.hidden_folders.get_mut(&scope) {
                hidden.remove(&key);
            }
        } else {
            self.hidden_folders
                .entry(scope)
                .or_default()
                .insert(key.clone());
        }
        let refresh = if expand { v.members_in(i) } else { Vec::new() };
        self.persist_directory(DirectoryPreference::Folder(scope, key), expand);
        if matches!(scope, DirectoryScope::Group(_)) {
            self.rebuild_auto_fetch_scope();
        }
        for id in refresh {
            if !self.path_is_open(scope, id) {
                continue;
            }
            if self.repo(id).is_some_and(|r| r.stale || !r.has_status()) {
                self.start_status_if_changed(id);
            }
            if self.selected != Some(id)
                && self
                    .repo(id)
                    .is_some_and(|r| r.dirty_stale || r.local_changes.is_none())
            {
                self.start_dirty_check(id);
            }
        }
        self.bump_board_version();
    }

    pub(super) fn scan_folder(&mut self, group: GroupId) {
        if self.scanning_folder(group) || self.container_discovery.is_some() {
            return;
        }
        let Some(c) = self.group_containers.get(&group) else {
            return;
        };
        let (root, members) = (c.root.clone(), c.members.clone());
        let serial = self.next_id();
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        self.folder_scan = Some((group, serial, owner));
        self.message = Some(tr!(WORKSPACE_SCANNING_FOLDER_GIT_REPOSITORIES_ACTION).into());
        self.runtime.scan.run(move || {
            let result = scan(group, root, members, token.clone());
            if token.strong_count() == 0 {
                Event::Noop
            } else {
                Event::FolderScanned { serial, result }
            }
        });
    }

    pub(super) fn finish_folder_scan(
        &mut self,
        serial: u64,
        result: Result<Box<ContainerDiscovery>, String>,
    ) {
        if self.folder_scan.as_ref().map(|(_, s, _)| *s) != Some(serial) {
            return;
        }
        self.folder_scan = None;
        self.message = match result {
            Err(e) => Some(e),
            Ok(d) if !d.refresh.as_ref().is_some_and(|r| r.current(self)) => {
                Some(tr!(NESTED_RESCAN_CHANGED).into())
            }
            Ok(d) if d.repos.is_empty() => Some(
                if d.truncated {
                    tr!(UI_NESTED_SCAN_REACHED_DIRECTORY_SAFETY_LIMIT_DEEPER_DIRECTORIES)
                } else if d.incomplete {
                    tr!(NESTED_UNREADABLE)
                } else {
                    tr!(WORKSPACE_CONTAINER_UP_TO_DATE)
                }
                .into(),
            ),
            Ok(d) => {
                self.container_discovery = Some(*d);
                None
            }
        };
    }

    pub(super) fn apply_folder_changes(&mut self, review: Arc<FolderChanges>, paths: Vec<PathBuf>) {
        self.container_discovery = None;
        if paths.is_empty() {
            return;
        }
        if !review.current(self)
            || paths
                .iter()
                .any(|p| review.missing.get(p).is_some_and(|&id| self.writing(id)))
        {
            self.message = Some(tr!(NESTED_RESCAN_CHANGED).into());
            return;
        }
        let store = self.runtime.store_handle();
        self.runtime.scan.execute(move || {
            let validate = || -> Result<_, String> {
                if std::fs::canonicalize(&review.root).as_ref().ok() != Some(&review.root)
                    || std::fs::read_dir(&review.root).is_err()
                {
                    return Err(tr!(NESTED_RESCAN_CHANGED).into());
                }
                let mut add = Vec::new();
                let mut remove = BTreeMap::new();
                for p in paths {
                    if review.additions.contains(&p) {
                        add.push(p);
                    } else if let Some(&id) = review.missing.get(&p) {
                        remove.insert(id, p);
                    } else {
                        return Err(tr!(NESTED_RESCAN_CHANGED).into());
                    }
                }
                let roots = verified_roots(&review.root, add)?;
                if remove
                    .values()
                    .any(|p| !matches!(p.join(".git").try_exists(), Ok(false)))
                {
                    return Err(tr!(NESTED_RESCAN_CHANGED).into());
                }
                Ok((roots, remove.into_keys().collect::<Vec<_>>()))
            };
            let checked = validate();
            store.run(move |db| {
                let (roots, detach) = checked?;
                db.apply_folder_changes(
                    review.group,
                    &review.root,
                    &review.members,
                    &roots,
                    &detach,
                )
                .map_err(|e| e.to_string())?;
                Ok(Event::Board {
                    board: db.board().map_err(|e| e.to_string())?,
                    reload: false,
                    notice: Some(tr_format!(
                        WorkspaceContainerSynced,
                        added = roots.len(),
                        removed = detach.len()
                    )),
                })
            });
        });
    }
}
