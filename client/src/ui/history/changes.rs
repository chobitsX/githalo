//! One index for the history preview and its fullscreen reader. Directory changes
//! update only the ancestors. Merge-parent sections are already in Git order.
use super::*;
use githalo::history::compare_tree::{CompareFileRow, CompareFileTree};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Folder(usize),
    Parent(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct FileIndex {
    pub group: Option<usize>,
    pub source: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChangeRow {
    Directory {
        id: usize,
        depth: usize,
        expanded: bool,
    },
    File {
        source_index: usize,
        depth: usize,
    },
    ParentHeader {
        group_index: usize,
        expanded: bool,
    },
    ParentFile {
        group_index: usize,
        file_index: usize,
    },
}

impl ChangeRow {
    pub fn file(self) -> Option<FileIndex> {
        match self {
            Self::File { source_index, .. } => Some(FileIndex {
                group: None,
                source: source_index,
            }),
            Self::ParentFile {
                group_index,
                file_index,
            } => Some(FileIndex {
                group: Some(group_index),
                source: file_index,
            }),
            _ => None,
        }
    }
    pub fn section(self) -> Option<(Section, bool)> {
        match self {
            Self::Directory { id, expanded, .. } => Some((Section::Folder(id), expanded)),
            Self::ParentHeader {
                group_index,
                expanded,
            } => Some((Section::Parent(group_index), expanded)),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct FileOrder {
    pub positions: HashMap<PathBuf, usize>,
    tree: CompareFileTree,
}

impl FileOrder {
    fn new(
        files: &[ChangedFile],
        tree: CompareFileTree,
        current: &impl Fn() -> bool,
    ) -> Option<Self> {
        let mut positions = HashMap::with_capacity(files.len());
        for pos in 0..files.len() {
            if pos.is_multiple_of(256) && !current() {
                return None;
            }
            let i = tree.file_order().get(pos).copied().unwrap_or(pos);
            positions.insert(files[i].path.clone(), pos);
        }
        Some(Self { positions, tree })
    }

    pub fn source(&self, pos: usize) -> usize {
        self.tree.file_order().get(pos).copied().unwrap_or(pos)
    }
    pub fn at<'a>(&self, files: &'a [ChangedFile], pos: usize) -> Option<&'a ChangedFile> {
        files.get(self.source(pos))
    }
}

struct Parent {
    order: FileOrder,
    count: usize,
    start: usize,
    expanded: bool,
}

#[derive(Default)]
pub(super) struct ChangeTree {
    pub order: FileOrder,
    parents: Vec<Parent>,
    parent_ids: HashMap<String, usize>,
    parent_rows: usize,
    expanded_parents: usize,
    pub total: usize,
}

impl ChangeTree {
    pub fn build(
        files: &[ChangedFile],
        groups: &[ParentChangesGroup],
        current: &impl Fn() -> bool,
    ) -> Option<Self> {
        let tree = CompareFileTree::for_history(files, current);
        if !current() {
            return None;
        }
        let mut out = Self {
            order: FileOrder::new(files, tree, current)?,
            total: files.len(),
            ..Self::default()
        };
        for (i, g) in groups.iter().enumerate() {
            out.parent_ids.insert(g.parent_oid.clone(), i);
            out.total += g.files.len();
            out.parents.push(Parent {
                order: FileOrder::new(&g.files, CompareFileTree::default(), current)?,
                count: g.files.len(),
                start: 0,
                expanded: true,
            });
        }
        out.update_parents();
        Some(out)
    }
    pub fn replace_files(&mut self, files: &[ChangedFile], groups: &[ParentChangesGroup]) {
        *self = Self::build(files, groups, &|| true).expect("unconditional change tree");
    }
    fn update_parents(&mut self) {
        let mut end = 0;
        self.expanded_parents = 0;
        for g in &mut self.parents {
            g.start = end;
            if g.count > 0 {
                end += 1 + if g.expanded {
                    self.expanded_parents += 1;
                    g.count
                } else {
                    0
                };
            }
        }
        self.parent_rows = end;
    }
    pub fn len(&self) -> usize {
        self.order.tree.len() + self.parent_rows
    }
    pub fn group(&self, w: &Workspace) -> Option<usize> {
        self.parent_ids
            .get(w.selected_file_parent.as_ref()?)
            .copied()
    }
    pub fn file_order<'a>(&self, w: &'a Workspace) -> (&FileOrder, &'a [ChangedFile]) {
        if let Some(i) = self.group(w)
            && let Some(g) = w.parent_changes.get(i)
        {
            return (&self.parents[i].order, &g.files);
        }
        (&self.order, &w.changes)
    }
    pub fn selected(&self, w: &Workspace) -> Option<FileIndex> {
        let group = self.group(w);
        if group.is_none() && w.selected_file_parent.is_some() {
            return None;
        }
        let (order, _) = self.file_order(w);
        Some(FileIndex {
            group,
            source: order.source(*order.positions.get(w.selected_file.as_ref()?)?),
        })
    }
    pub fn directory(&self, id: usize, files: &[ChangedFile]) -> Option<PathBuf> {
        self.order.tree.directory_path(id, files)
    }
    pub fn row(&self, row: usize) -> Option<ChangeRow> {
        let tree = &self.order.tree;
        if row < tree.len() {
            return Some(match tree.row(row)? {
                CompareFileRow::Directory {
                    id,
                    depth,
                    expanded,
                    ..
                } => ChangeRow::Directory {
                    id,
                    depth,
                    expanded,
                },
                CompareFileRow::File {
                    source_index,
                    depth,
                } => ChangeRow::File {
                    source_index,
                    depth,
                },
            });
        }
        let offset = row - tree.len();
        if offset >= self.parent_rows {
            return None;
        }
        let group_index = self
            .parents
            .partition_point(|g| g.start <= offset)
            .checked_sub(1)?;
        let g = &self.parents[group_index];
        Some(if offset == g.start {
            ChangeRow::ParentHeader {
                group_index,
                expanded: g.expanded,
            }
        } else {
            ChangeRow::ParentFile {
                group_index,
                file_index: offset - g.start - 1,
            }
        })
    }
    pub fn visible(&self, index: FileIndex) -> Option<usize> {
        if let Some(i) = index.group {
            let g = self.parents.get(i)?;
            return (g.expanded && index.source < g.count)
                .then(|| self.order.tree.len() + g.start + 1 + index.source);
        }
        self.order.tree.row_for_file(index.source)
    }
    pub fn enclosing(&self, row: usize) -> Option<usize> {
        match self.row(row)? {
            ChangeRow::ParentFile { group_index, .. } => {
                Some(self.order.tree.len() + self.parents[group_index].start)
            }
            _ => self.order.tree.parent_of(row),
        }
    }
    pub fn location(&self, index: FileIndex) -> Option<usize> {
        self.visible(index).or_else(|| {
            let tree = &self.order.tree;
            if let Some(i) = index.group {
                return Some(tree.len() + self.parents.get(i)?.start);
            }
            tree.folder_row(tree.hidden_in(index.source)?)
        })
    }
    pub fn reveal_index(
        &mut self,
        index: FileIndex,
        mut opened: impl FnMut(Section),
    ) -> Option<usize> {
        if let Some(i) = index.group {
            let g = self.parents.get_mut(i)?;
            if !g.expanded && index.source < g.count {
                g.expanded = true;
                opened(Section::Parent(i));
                self.update_parents();
            }
            return self.visible(index);
        }
        self.order
            .tree
            .reveal_with(index.source, |id| opened(Section::Folder(id)))
    }
    pub fn reveal(&mut self, path: &Path) -> Option<(usize, usize)> {
        let source = self.order.source(*self.order.positions.get(path)?);
        Some((source, self.order.tree.reveal(source)?))
    }
    pub fn toggle(&mut self, section: Section) {
        match section {
            Section::Folder(id) => self.order.tree.toggle_dir(id),
            Section::Parent(i) => {
                if let Some(g) = self.parents.get_mut(i) {
                    g.expanded = !g.expanded;
                    self.update_parents();
                }
            }
        }
    }
    pub fn has_folders(&self) -> bool {
        self.order.tree.has_directories() || self.parent_rows > 0
    }
    pub fn can_collapse(&self) -> bool {
        self.order.tree.can_collapse_all() || self.expanded_parents != 0
    }
    pub fn set_expanded(&mut self, on: bool) {
        self.order.tree.set_all_expanded(on);
        for g in &mut self.parents {
            g.expanded = on;
        }
        self.update_parents();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(name: &str) -> ChangedFile {
        ChangedFile {
            path: name.into(),
            previous_path: None,
            status: "M".into(),
        }
    }

    #[test]
    fn reader_tracks_parent_ranges_with_duplicate_paths_and_empty_groups() {
        let groups: Vec<_> = [0, 2, 0, 1, 0]
            .into_iter()
            .enumerate()
            .map(|(i, n)| ParentChangesGroup {
                parent_oid: format!("parent-{i}"),
                parent_index: i + 1,
                files: (0..n).map(|j| file(&format!("src/{j}.rs"))).collect(),
            })
            .collect();
        let mut tree = ChangeTree::build(&[file("src/0.rs")], &groups, &|| true).unwrap();
        let a = FileIndex {
            group: Some(1),
            source: 0,
        };
        let b = FileIndex {
            group: Some(3),
            source: 0,
        };
        assert_eq!(tree.total, 4);
        assert_eq!(tree.len(), 7);
        assert_eq!(tree.row(3).and_then(ChangeRow::file), Some(a));
        assert_eq!(tree.row(6).and_then(ChangeRow::file), Some(b));
        assert_eq!(tree.enclosing(6), Some(5));
        tree.toggle(Section::Parent(1));
        assert_eq!(tree.visible(a), None);
        assert_eq!(tree.location(a), Some(2));
        assert_eq!(tree.visible(b), Some(4));
        tree.set_expanded(false);
        assert_eq!(tree.len(), 3);
        assert!(!tree.can_collapse());
        let mut opened = Vec::new();
        assert_eq!(tree.reveal_index(b, |s| opened.push(s)), Some(3));
        assert_eq!(opened, [Section::Parent(3)]);
        assert_eq!(tree.visible(a), None);
        assert!(tree.can_collapse());
        tree.set_expanded(true);
        assert_eq!(tree.visible(a), Some(3));
        assert_eq!(tree.visible(b), Some(6));
        assert_eq!(tree.row(7), None);
    }

    #[test]
    fn reader_restores_only_the_folders_it_auto_opened() {
        let files = [file("a/b/c.txt"), file("a/d/e.txt"), file("root.txt")];
        let mut tree = ChangeTree::build(&files, &[], &|| true).unwrap();
        let index = FileIndex {
            source: 0,
            group: None,
        };
        tree.set_expanded(false);
        assert_eq!(tree.location(index), Some(0));
        let mut changed = Vec::new();
        assert_eq!(tree.reveal_index(index, |s| changed.push(s)), Some(2));
        assert_eq!(
            tree.visible(FileIndex {
                source: 1,
                group: None
            }),
            None
        );
        assert_eq!(tree.enclosing(2), Some(1));
        assert_eq!(tree.enclosing(1), Some(0));
        assert_eq!(tree.directory(2, &files).unwrap(), Path::new("a/b"));
        for s in changed.into_iter().rev() {
            tree.toggle(s)
        }
        assert_eq!(tree.len(), 2);
        assert_eq!(tree.location(index), Some(0));
    }

    #[test]
    fn reader_cancels_large_indexes_and_does_not_reallocate_rows_on_fold() {
        let files: Vec<_> = (0..10000)
            .map(|i| file(&format!("app/{i:05}/src/a.rs")))
            .collect();
        let polls = Cell::new(0);
        assert!(
            ChangeTree::build(&files, &[], &|| {
                polls.set(polls.get() + 1);
                polls.get() < 4
            })
            .is_none()
        );
        let mut tree = ChangeTree::build(&files, &[], &|| true).unwrap();
        let index = FileIndex {
            group: None,
            source: 9999,
        };
        let source = tree.order.tree.file_order().as_ptr();
        assert_eq!(tree.len(), 30001);
        for i in 0..40 {
            tree.toggle(Section::Folder(1));
            assert_eq!(tree.len(), if i % 2 == 0 { 1 } else { 30001 });
            assert_eq!(tree.order.tree.file_order().as_ptr(), source);
        }
        assert_eq!(tree.visible(index), Some(30000));
        assert_eq!(tree.row(30000).and_then(ChangeRow::file), Some(index));
    }

    #[test]
    fn obsolete_parse_and_highlights_stop_between_batches() {
        let text = format!("@@ -1,4000 +1,4000 @@\n{}", " fn old() {}\n".repeat(4000));
        let polls = Cell::new(0);
        assert!(
            PatchData::parse_while(&text, Some(Path::new("sample.rs")), 4, &|| {
                polls.set(polls.get() + 1);
                polls.get() < 4
            })
            .is_none()
        );
        assert!((4..=6).contains(&polls.get()));
        let (_, job) =
            PatchData::parse("@@ -1 +1 @@\n-old\n+new\n", Some(Path::new("sample.rs")), 4).finish();
        assert!(job.unwrap().run_while(&|| false).is_none());
    }
}
