use super::*;
use githalo::history::ChangedFile;
use std::ops::Range;

pub(super) struct Index {
    pub ids: Vec<usize>,
    pub excluded: Vec<usize>,
    order: Vec<usize>,
    spans: Vec<Range<usize>>,
}

pub(super) struct Selection {
    pub marks: Arc<Vec<bool>>,
    pub count: usize,
    pub visible: usize,
    pub folders: Vec<usize>,
}

pub(super) struct List {
    pub manifest: Arc<Manifest>,
    pub tree: CompareFileTree,
    pub index: Arc<Index>,
    pub selection: Selection,
    pub query: String,
}
#[derive(Clone, Copy)]
pub(super) enum Bulk {
    All,
    Clear,
    Only,
    Folder(usize),
}

impl List {
    pub fn build(
        manifest: Arc<Manifest>,
        selected: Option<Arc<Vec<bool>>>,
        query: String,
        grouped: bool,
        cancel: &AtomicBool,
    ) -> Option<Self> {
        let current = || !cancel.load(Ordering::Relaxed);
        let mut ids = vec![];
        let mut excluded = vec![];
        let mut files = vec![];
        let needle = query.to_lowercase();
        for (i, f) in manifest.files.iter().enumerate() {
            if i.is_multiple_of(256) && !current() {
                return None;
            }
            if !needle.is_empty() && !f.path.to_lowercase().contains(&needle) {
                continue;
            }
            if i >= manifest.selectable {
                excluded.push(i);
                continue;
            }
            ids.push(i);
            files.push(ChangedFile {
                path: f.path.clone().into(),
                previous_path: None,
                status: String::new(),
            });
        }
        let mut tree = CompareFileTree::new_while(&files, grouped, &current);
        if !current() {
            return None;
        }
        if grouped && query.is_empty() {
            tree.set_all_expanded(false)
        }
        let index = Arc::new(Index {
            order: tree.file_order().iter().map(|&i| ids[i]).collect(),
            spans: tree.directory_spans().collect(),
            ids,
            excluded,
        });
        let marks = selected.unwrap_or_else(|| Arc::new(vec![true; manifest.selectable]));
        let selection = index.summarize(marks);
        Some(Self {
            manifest,
            tree,
            index,
            selection,
            query,
        })
    }

    pub fn toggle(&mut self, local: usize) {
        let Some(&id) = self.index.ids.get(local) else {
            return;
        };
        let s = &mut self.selection;
        let marks = Arc::make_mut(&mut s.marks);
        marks[id] = !marks[id];
        let delta = if marks[id] { 1 } else { -1 };
        s.count = s.count.saturating_add_signed(delta);
        s.visible = s.visible.saturating_add_signed(delta);
        for dir in self.tree.ancestors_of_file(local) {
            s.folders[dir] = s.folders[dir].saturating_add_signed(delta);
        }
    }
}
impl Index {
    fn summarize(&self, marks: Arc<Vec<bool>>) -> Selection {
        let mut prefix = Vec::with_capacity(self.order.len() + 1);
        prefix.push(0usize);
        let mut n = 0;
        for &i in &self.order {
            n += usize::from(marks[i]);
            prefix.push(n);
        }
        let folders = self
            .spans
            .iter()
            .map(|s| prefix[s.end] - prefix[s.start])
            .collect();
        let count = marks.iter().filter(|&&b| b).count();
        let visible = if self.order.is_empty() {
            self.ids.iter().filter(|&&i| marks[i]).count()
        } else {
            n
        };
        Selection {
            marks,
            count,
            visible,
            folders,
        }
    }

    pub fn apply(&self, mut marks: Arc<Vec<bool>>, action: Bulk) -> Selection {
        let values = Arc::make_mut(&mut marks);
        let mut ids = self.ids.as_slice();
        if let Bulk::Folder(dir) = action {
            ids = &self.order[self.spans[dir].clone()];
        }
        if matches!(action, Bulk::Only) {
            values.fill(false);
        }
        let value = match action {
            Bulk::Folder(_) => ids.iter().any(|&i| !values[i]),
            Bulk::Clear => false,
            _ => true,
        };
        for &i in ids {
            values[i] = value;
        }
        self.summarize(marks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Arc<Manifest> {
        let paths = [
            "src/api/mod.rs",
            "src/api/new.rs",
            "src/ui.rs",
            "README.md",
            "old.rs",
        ];
        Arc::new(Manifest {
            base: None,
            oid: "0".repeat(40),
            files: paths
                .iter()
                .enumerate()
                .map(|(i, path)| archive::Entry {
                    path: path.to_string(),
                    change: if i == 4 {
                        Change::Deleted
                    } else {
                        Change::Modified
                    },
                    previous: None,
                })
                .collect(),
            selectable: 4,
            added: 0,
            renamed: 0,
            deleted: 1,
        })
    }

    #[test]
    fn folder_counts_and_filter_only_are_independent_of_tree_visibility() {
        let stop = AtomicBool::new(false);
        let mut l = List::build(sample(), None, String::new(), true, &stop).unwrap();
        let Some(CompareFileRow::Directory {
            id: src,
            file_count: 3,
            ..
        }) = l.tree.row(0)
        else {
            panic!()
        };
        assert_eq!(l.selection.folders[src], 3);
        l.tree.toggle_dir(src);
        let Some(CompareFileRow::Directory { id: api, .. }) = l.tree.row(1) else {
            panic!()
        };
        l.selection = l.index.apply(l.selection.marks.clone(), Bulk::Folder(api));
        assert_eq!(l.selection.count, 2);
        assert_eq!(l.selection.folders[src], 1);
        assert_eq!(l.selection.folders[api], 0);
        l.tree.set_grouped(false, None);
        l.toggle(0);
        assert_eq!(l.selection.folders[src], 2);
        assert_eq!(l.selection.folders[api], 1);
        let mut filtered = List::build(
            l.manifest.clone(),
            Some(l.selection.marks.clone()),
            "API/".into(),
            true,
            &stop,
        )
        .unwrap();
        assert_eq!(filtered.selection.visible, 1);
        assert_eq!(filtered.selection.count, 3);
        filtered.selection = filtered
            .index
            .apply(filtered.selection.marks.clone(), Bulk::Only);
        assert_eq!(*filtered.selection.marks, [true, true, false, false]);
        assert_eq!(l.selection.count, 3);
        assert_eq!(l.index.excluded, [4]);
        stop.store(true, Ordering::Release);
        assert!(List::build(l.manifest.clone(), None, String::new(), false, &stop).is_none());
    }
}
