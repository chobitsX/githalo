//! Directory-first navigation over an immutable comparison. Built beside the Git read.
//! The UI changes only sibling counts on the path to the root, never a flattened list.
use super::ChangedFile;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::ops::Range;
use std::path::{Component, Path};

const MAX_DEPTH: usize = 64;
// A long chain per file must not amplify the bounded Git output into millions of nodes.
// If we exhaust either budget the original files remain accessible in flat mode.
const MAX_NODES: usize = 320_000;
const MAX_LABEL_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum CompareFileRow<'a> {
    Directory {
        id: usize,
        path: &'a str,
        label: &'a str,
        depth: usize,
        expanded: bool,
        file_count: usize,
    },
    File {
        source_index: usize,
        depth: usize,
    },
}

#[derive(Default)]
struct Pending<'a> {
    dirs: BTreeMap<&'a OsStr, Box<Pending<'a>>>,
    files: Vec<usize>,
}
impl<'a> Pending<'a> {
    fn insert(&mut self, path: &'a Path, source: usize, remaining: &mut usize) -> Option<()> {
        let mut node = self;
        let mut components = path.parent()?.components();
        for depth in 0..=MAX_DEPTH {
            let part = if depth == MAX_DEPTH {
                let tail = components.as_path().as_os_str();
                if tail.is_empty() {
                    break;
                }
                tail
            } else {
                let Some(Component::Normal(part)) = components.next() else {
                    break;
                };
                part
            };
            if *remaining == 0 {
                return None;
            }
            node = node.dirs.entry(part).or_insert_with(|| {
                *remaining -= 1;
                Box::default()
            });
        }
        node.files.push(source);
        Some(())
    }
}

// The direct children of a folder occupy one contiguous range. Within that
// range a Fenwick tree indexes each child's visible size, including its header.
// Files follow directories and are addressed by simple offsets.
#[derive(Default, Debug, Clone)]
struct Folder {
    parent: usize,
    children: Range<usize>,
    files: Range<usize>,
    file_count: usize,
    depth: usize,
    path: Range<usize>,
    label_start: usize,
    expanded_size: usize,
    expanded_weight: usize,
    state: Counts,
}

#[derive(Default, Debug, Clone, Copy)]
struct Counts {
    epoch: u64,
    collapsed: bool,
    // Descendants when this folder is open, regardless of its own collapsed flag.
    descendants: usize,
    // Sum of visible sizes for the Fenwick interval ending at this folder.
    weight: usize,
}

#[derive(Default, Debug, Clone)]
pub struct CompareFileTree {
    folders: Vec<Folder>,
    labels: String,
    order: Vec<usize>,
    // Source index -> (parent directory, position in directory-first order).
    positions: Vec<(usize, usize)>,
    file_count: usize,
    grouped: bool,
    epoch: u64,
    default_collapsed: bool,
    collapsed_count: usize,
}

fn low_bit(n: usize) -> usize {
    n.isolate_lowest_one()
}

fn append_part(out: &mut String, name: &OsStr) {
    if !out.is_empty() {
        out.push('/');
    }
    if let Some(part) = name.to_str() {
        out.push_str(part);
    } else {
        // Matching uses raw OsStr components. Escape undecodable bytes only for display.
        let escaped = format!("{name:?}");
        out.push_str(escaped.trim_matches('"'));
    }
}

impl CompareFileTree {
    pub fn new(files: &[ChangedFile], grouped: bool) -> Self {
        Self::new_while(files, grouped, &|| true)
    }

    /// Work that has already lost its owner uses the same cheap flat fallback
    /// as an over-budget tree. The caller discards the superseded response.
    pub fn new_while(files: &[ChangedFile], grouped: bool, current: &impl Fn() -> bool) -> Self {
        Self::build(files, grouped, MAX_NODES, true, current).unwrap_or_else(|| Self {
            file_count: files.len(),
            ..Self::default()
        })
    }

    /// History has an independent fold control and context menu for each path component.
    pub fn for_history(files: &[ChangedFile], current: &impl Fn() -> bool) -> Self {
        Self::build(files, true, MAX_NODES, false, current).unwrap_or_else(|| Self {
            file_count: files.len(),
            ..Self::default()
        })
    }

    /// Resolve through a source path, never the escaped display label.
    pub fn directory_path(&self, id: usize, files: &[ChangedFile]) -> Option<std::path::PathBuf> {
        let dir = self.folders.get(id)?;
        let first = *self.order.get(dir.files.end.checked_sub(dir.file_count)?)?;
        let parent = files.get(first)?.path.parent()?;
        Some(if dir.depth > MAX_DEPTH {
            parent.to_owned()
        } else {
            parent.components().take(dir.depth).collect()
        })
    }

    fn build(
        files: &[ChangedFile],
        grouped: bool,
        mut budget: usize,
        compact: bool,
        current: &impl Fn() -> bool,
    ) -> Option<Self> {
        let mut root = Pending::default();
        for (i, file) in files.iter().enumerate() {
            if i.is_multiple_of(256) && !current() {
                return None;
            }
            root.insert(&file.path, i, &mut budget)?;
        }
        let mut tree = Self {
            file_count: files.len(),
            grouped: grouped && !root.dirs.is_empty(),
            positions: vec![(0, 0); files.len()],
            order: Vec::with_capacity(files.len()),
            epoch: 1,
            ..Self::default()
        };
        tree.folders.push(Folder::default());
        tree.index(0, &root, &mut String::new(), compact, current)?;
        Some(tree)
    }

    fn index(
        &mut self,
        id: usize,
        node: &Pending<'_>,
        path: &mut String,
        compact: bool,
        is_current: &impl Fn() -> bool,
    ) -> Option<()> {
        if id.is_multiple_of(256) && !is_current() {
            return None;
        }
        let start = self.folders.len();
        let end = start + node.dirs.len();
        self.folders.resize_with(end, Folder::default);
        self.folders[id].children = start..end;
        let first = self.order.len();
        let depth = self.folders[id].depth + 1;
        let mut total = node.files.len();
        for (child, (name, entry)) in (start..end).zip(&node.dirs) {
            let prefix = path.len();
            append_part(path, name);
            let mut current = entry.as_ref();
            while compact && current.files.is_empty() && current.dirs.len() == 1 {
                let (name, sub) = current.dirs.first_key_value()?;
                append_part(path, name);
                current = sub;
            }
            let offset = self.labels.len();
            if offset + path.len() > MAX_LABEL_BYTES {
                return None;
            }
            self.labels.push_str(path);
            self.folders[child] = Folder {
                parent: id,
                depth,
                path: offset..self.labels.len(),
                label_start: offset + prefix + usize::from(prefix != 0),
                ..Folder::default()
            };
            self.index(child, current, path, compact, is_current)?;
            path.truncate(prefix);
            let size = self.folders[child].expanded_size + 1;
            self.folders[child].expanded_weight = size;
            total += size;
        }
        // Linear Fenwick construction. Use one-based indices within each sibling group.
        for i in 1..=end - start {
            let next = i + low_bit(i);
            if next <= end - start {
                self.folders[start + next - 1].expanded_weight +=
                    self.folders[start + i - 1].expanded_weight;
            }
        }
        let begin = self.order.len();
        for &file in &node.files {
            self.positions[file] = (id, self.order.len());
            self.order.push(file);
        }
        let folder = &mut self.folders[id];
        folder.files = begin..self.order.len();
        folder.file_count = self.order.len() - first;
        folder.expanded_size = total;
        Some(())
    }

    // Reset the entire projection by changing epoch. Unvisited entries use the
    // precomputed expanded weights, or one row per direct child when folded.
    fn counts(&self, id: usize) -> Counts {
        let dir = &self.folders[id];
        if dir.state.epoch == self.epoch {
            return dir.state;
        }
        let (descendants, weight) = if self.default_collapsed {
            let index = if id == 0 {
                0
            } else {
                id - self.folders[dir.parent].children.start + 1
            };
            (dir.files.len() + dir.children.len(), low_bit(index))
        } else {
            (dir.expanded_size, dir.expanded_weight)
        };
        Counts {
            epoch: self.epoch,
            collapsed: id != 0 && self.default_collapsed,
            descendants,
            weight,
        }
    }

    /// File order and subtree spans do not change when a directory folds.
    /// This lets callers aggregate selections without walking visible rows.
    pub fn file_order(&self) -> &[usize] {
        &self.order
    }

    pub fn directory_spans(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        self.folders
            .iter()
            .map(|folder| folder.files.end - folder.file_count..folder.files.end)
    }

    pub fn ancestors_of_file(&self, source: usize) -> impl Iterator<Item = usize> + '_ {
        let mut current = self.positions.get(source).map_or(0, |p| p.0);
        std::iter::from_fn(move || {
            if current == 0 {
                return None;
            }
            let id = current;
            current = self.folders[id].parent;
            Some(id)
        })
    }

    pub fn is_grouped(&self) -> bool {
        self.grouped
    }
    pub fn has_directories(&self) -> bool {
        self.folders.len() > 1
    }
    pub fn can_expand_all(&self) -> bool {
        self.grouped && self.collapsed_count != 0
    }
    pub fn can_collapse_all(&self) -> bool {
        self.grouped && self.collapsed_count + 1 < self.folders.len()
    }
    pub fn first_file_index(&self) -> Option<usize> {
        if self.grouped {
            self.order.first().copied()
        } else {
            (self.file_count > 0).then_some(0)
        }
    }
    pub fn len(&self) -> usize {
        if self.grouped {
            self.counts(0).descendants
        } else {
            self.file_count
        }
    }
    pub fn is_empty(&self) -> bool {
        self.file_count == 0
    }

    pub fn row(&self, mut row: usize) -> Option<CompareFileRow<'_>> {
        if row >= self.len() {
            return None;
        }
        if !self.grouped {
            return Some(CompareFileRow::File {
                source_index: row,
                depth: 0,
            });
        }
        let mut parent = 0;
        loop {
            let dir = &self.folders[parent];
            let files_at = self.counts(parent).descendants - dir.files.len();
            if row >= files_at {
                return Some(CompareFileRow::File {
                    source_index: self.order[dir.files.start + (row - files_at)],
                    depth: dir.depth,
                });
            }
            // Find the child containing the requested visible row by prefix sum.
            let mut skipped = 0;
            let mut step = 1usize << dir.children.len().ilog2();
            while step > 0 {
                let next = skipped + step;
                if next <= dir.children.len() {
                    let weight = self.counts(dir.children.start + next - 1).weight;
                    if weight <= row {
                        row -= weight;
                        skipped = next;
                    }
                }
                step >>= 1;
            }
            let id = dir.children.start + skipped;
            let child = &self.folders[id];
            if row == 0 {
                return Some(CompareFileRow::Directory {
                    id,
                    path: &self.labels[child.path.clone()],
                    label: &self.labels[child.label_start..child.path.end],
                    depth: dir.depth,
                    expanded: !self.counts(id).collapsed,
                    file_count: child.file_count,
                });
            }
            row -= 1;
            parent = id;
        }
    }

    pub fn folder_row(&self, mut id: usize) -> Option<usize> {
        if !self.grouped || id == 0 || id >= self.folders.len() {
            return None;
        }
        let mut row = 0;
        while id != 0 {
            let parent = self.folders[id].parent;
            if self.counts(parent).collapsed {
                return None;
            }
            let start = self.folders[parent].children.start;
            let mut before = id - start;
            while before > 0 {
                row += self.counts(start + before - 1).weight;
                before -= low_bit(before);
            }
            row += usize::from(parent != 0);
            id = parent;
        }
        Some(row)
    }

    pub fn parent_of(&self, row: usize) -> Option<usize> {
        if !self.grouped {
            return None;
        }
        let parent = match self.row(row)? {
            CompareFileRow::Directory { id, .. } => self.folders[id].parent,
            CompareFileRow::File { source_index, .. } => self.positions[source_index].0,
        };
        self.folder_row(parent)
    }

    pub fn row_for_file(&self, source: usize) -> Option<usize> {
        if !self.grouped {
            return (source < self.file_count).then_some(source);
        }
        let &(id, position) = self.positions.get(source)?;
        let c = self.counts(id);
        if c.collapsed {
            return None;
        }
        let start = if id == 0 { 0 } else { self.folder_row(id)? + 1 };
        Some(start + c.descendants - (self.folders[id].files.end - position))
    }

    pub fn hidden_in(&self, source: usize) -> Option<usize> {
        if !self.can_expand_all() {
            return None;
        }
        let mut id = self.positions.get(source)?.0;
        let mut hidden = None;
        while id != 0 {
            if self.counts(id).collapsed {
                hidden = Some(id);
            }
            id = self.folders[id].parent;
        }
        hidden
    }

    pub fn toggle_dir(&mut self, mut id: usize) {
        if !self.grouped || id == 0 || id >= self.folders.len() {
            return;
        }
        let mut counts = self.counts(id);
        counts.collapsed = !counts.collapsed;
        self.folders[id].state = counts;
        let delta = if counts.collapsed {
            self.collapsed_count += 1;
            -(counts.descendants as isize)
        } else {
            self.collapsed_count -= 1;
            counts.descendants as isize
        };
        // A collapsed ancestor stores the new size for later expansion but
        // contributes just its own header to its parent until then.
        while id != 0 {
            let parent = self.folders[id].parent;
            let children = self.folders[parent].children.clone();
            let mut index = id - children.start + 1;
            while index <= children.len() {
                let slot = children.start + index - 1;
                let mut current = self.counts(slot);
                current.weight = current
                    .weight
                    .checked_add_signed(delta)
                    .expect("valid sibling weight");
                self.folders[slot].state = current;
                index += low_bit(index);
            }
            let mut current = self.counts(parent);
            current.descendants = current
                .descendants
                .checked_add_signed(delta)
                .expect("valid subtree size");
            self.folders[parent].state = current;
            if current.collapsed {
                break;
            }
            id = parent;
        }
    }

    pub fn set_grouped(&mut self, grouped: bool, selected: Option<usize>) {
        self.grouped = grouped && self.has_directories();
        if self.grouped
            && let Some(file) = selected
        {
            self.reveal(file);
        }
    }
    pub fn set_all_expanded(&mut self, expanded: bool) {
        if !self.grouped {
            return;
        }
        self.epoch += 1;
        self.default_collapsed = !expanded;
        self.collapsed_count = if expanded { 0 } else { self.folders.len() - 1 };
    }
    pub fn reveal(&mut self, source: usize) -> Option<usize> {
        self.reveal_with(source, |_| {})
    }

    /// Report just the ancestors opened by this reveal so a temporary view
    /// can restore them without copying the whole directory index.
    pub fn reveal_with(&mut self, source: usize, mut opened: impl FnMut(usize)) -> Option<usize> {
        if self.grouped {
            let mut id = self.positions.get(source)?.0;
            while id != 0 {
                if self.counts(id).collapsed {
                    opened(id);
                    self.toggle_dir(id);
                }
                id = self.folders[id].parent;
            }
        }
        self.row_for_file(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    fn file(path: impl Into<PathBuf>) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            status: "M".into(),
            previous_path: None,
        }
    }
    fn dir(tree: &CompareFileTree, path: &str) -> usize {
        tree.folders
            .iter()
            .position(|d| &tree.labels[d.path.clone()] == path)
            .unwrap()
    }
    fn check(tree: &CompareFileTree) {
        // Independent walk: no prefix sums, row lookups or incremental counters.
        fn visit(t: &CompareFileTree, parent: usize, out: &mut Vec<Result<usize, usize>>) {
            for i in t.folders[parent].children.clone() {
                out.push(Ok(i));
                if !t.counts(i).collapsed {
                    visit(t, i, out)
                }
            }
            for j in t.folders[parent].files.clone() {
                out.push(Err(t.order[j]));
            }
        }
        let mut rows = Vec::new();
        visit(tree, 0, &mut rows);
        assert_eq!(tree.len(), rows.len());
        assert!(tree.row(rows.len()).is_none());
        for (idx, item) in rows.into_iter().enumerate() {
            match (item, tree.row(idx).unwrap()) {
                (Ok(i), CompareFileRow::Directory { id, .. }) => {
                    assert_eq!(i, id);
                    assert_eq!(tree.folder_row(id), Some(idx));
                }
                (Err(source), CompareFileRow::File { source_index, .. }) => {
                    assert_eq!(source, source_index);
                    assert_eq!(tree.row_for_file(source), Some(idx));
                }
                pair => panic!("wrong row: {pair:?}"),
            }
        }
    }

    #[test]
    fn groups_compacts_single_child_dirs_and_places_dirs_before_root_files() {
        let files = [
            ".gitignore",
            "devices/stmmac/enh_desc.c",
            "devices/stmmac/hwif.h",
            "crates/core/engine/frame.rs",
            "README.md",
        ]
        .map(file);
        let tree = CompareFileTree::new(&files, true);
        assert_eq!(tree.first_file_index(), Some(3));
        assert!(matches!(
            tree.row(0),
            Some(CompareFileRow::Directory {
                label: "crates/core/engine",
                depth: 0,
                file_count: 1,
                ..
            })
        ));
        assert!(matches!(
            tree.row(2),
            Some(CompareFileRow::Directory {
                label: "devices/stmmac",
                file_count: 2,
                ..
            })
        ));
        assert_eq!(tree.order, [3, 1, 2, 0, 4]);
        assert_eq!(tree.parent_of(3), Some(2));
        check(&tree);
    }

    #[test]
    fn flat_selection_reveals_only_its_ancestors_and_preserves_other_folds() {
        let files = [
            "devices/igb/main.c",
            "devices/stmmac/a.c",
            "devices/stmmac/b.c",
            "README.md",
        ]
        .map(file);
        let mut tree = CompareFileTree::new(&files, true);
        tree.toggle_dir(dir(&tree, "devices/stmmac"));
        assert_eq!(tree.len(), 5);
        assert_eq!(tree.row_for_file(1), None);
        tree.set_grouped(false, Some(0));
        assert_eq!(tree.first_file_index(), Some(0));
        assert_eq!(tree.row_for_file(1), Some(1));
        tree.set_grouped(true, Some(0));
        assert_eq!(tree.len(), 5);
        tree.set_all_expanded(false);
        assert_eq!(tree.len(), 2);
        assert!(!tree.can_collapse_all());
        assert_eq!(tree.hidden_in(2), Some(dir(&tree, "devices")));
        tree.set_grouped(false, None);
        tree.set_grouped(true, Some(2));
        assert_eq!(tree.row_for_file(2), Some(4));
        assert_eq!(tree.row_for_file(0), None);
        assert_eq!(tree.hidden_in(0), Some(dir(&tree, "devices/igb")));
        check(&tree);
        tree.set_all_expanded(true);
        assert!(!tree.can_expand_all());
        assert_eq!(tree.len(), 7);
        check(&tree);
    }

    #[test]
    fn empty_root_only_and_over_budget_inputs_have_flat_navigation() {
        for files in [vec![], vec![file("Cargo.toml"), file(".gitignore")]] {
            let mut tree = CompareFileTree::new(&files, true);
            assert_eq!(tree.len(), files.len());
            assert!(!tree.has_directories());
            assert!(!tree.can_collapse_all());
            assert_eq!(tree.reveal(files.len()), None);
        }
        assert!(CompareFileTree::build(&[file("src/a/b.rs")], true, 1, true, &|| true).is_none());
    }

    #[test]
    fn obsolete_or_excessive_tree_preserves_flat_indices() {
        let files = [file("src/a/a.rs"), file("src/b/b.rs")];
        let mut tree = CompareFileTree::new_while(&files, true, &|| false);
        tree.set_grouped(true, Some(1));
        assert!(!tree.is_grouped());
        assert_eq!(tree.len(), 2);
        assert_eq!(tree.row_for_file(1), Some(1));
        assert_eq!(
            tree.row(1),
            Some(CompareFileRow::File {
                source_index: 1,
                depth: 0
            })
        );
    }

    #[test]
    fn handles_deeply_nested_paths_beyond_depth_cap() {
        let prefix = "dir/".repeat(80);
        let mut tree = CompareFileTree::new(
            &[
                file(format!("{prefix}a/one.rs")),
                file(format!("{prefix}a/b/two.rs")),
            ],
            true,
        );
        tree.set_all_expanded(false);
        assert_eq!(tree.len(), 1);
        assert!(tree.reveal(1).is_some());
        assert_eq!(tree.row_for_file(0), None);
        check(&tree);
    }

    #[cfg(unix)]
    #[test]
    fn opaque_git_directories_keep_their_identity() {
        use std::os::unix::ffi::OsStrExt;
        let mut tree = CompareFileTree::new(
            &[
                file(OsStr::from_bytes(b"do\xfe/a.rs")),
                file(OsStr::from_bytes(b"do\xff/a.rs")),
            ],
            true,
        );
        assert_eq!(tree.len(), 4);
        tree.toggle_dir(1);
        assert_eq!(tree.row_for_file(0), None);
        assert_eq!(tree.row_for_file(1), Some(2));
        check(&tree);
    }

    #[test]
    fn prefix_index_agrees_with_recursive_walk_after_interleaved_actions() {
        let files: Vec<_> = (0..173)
            .map(|n| file(format!("group{}/lib{}/file-{n}", n % 13, n % 7)))
            .chain([file("root.txt"), file("group1/config")])
            .collect();
        let mut tree = CompareFileTree::new(&files, true);
        let mut seed = 7384u32;
        for i in 0..400 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let j = seed as usize;
            match i % 79 {
                0 => tree.set_all_expanded(false),
                44 => tree.set_all_expanded(true),
                _ if i % 5 == 0 => {
                    tree.reveal(j % files.len());
                }
                _ => tree.toggle_dir(1 + j % (tree.folders.len() - 1)),
            }
            check(&tree);
        }
    }

    #[test]
    fn fullscreen_reveal_can_restore_exactly_the_folders_it_opened() {
        let files = [
            "src/app/main.rs",
            "src/app/ui/row.rs",
            "src/tools/a.rs",
            "doc/en.md",
        ]
        .map(file);
        let mut tree = CompareFileTree::new(&files, true);
        tree.set_all_expanded(false);
        tree.toggle_dir(dir(&tree, "doc"));
        let before = tree.len();
        let mut opened = Vec::new();
        assert!(tree.reveal_with(1, |id| opened.push(id)).is_some());
        assert_eq!(opened.len(), 3);
        assert!(tree.row_for_file(2).is_none());
        for id in opened.into_iter().rev() {
            tree.toggle_dir(id);
        }
        assert_eq!(tree.len(), before);
        assert_eq!(tree.hidden_in(1), Some(dir(&tree, "src")));
        assert!(tree.row_for_file(3).is_some());
        tree.toggle_dir(dir(&tree, "src"));
        assert_eq!(tree.hidden_in(1), Some(dir(&tree, "src/app")));
        check(&tree);
    }

    #[test]
    fn large_comparisons_do_not_rebuild_or_scan_the_directory_list_on_toggle() {
        let files: Vec<_> = (0..10_000)
            .map(|i| file(format!("app/{i:05}/src/a.rs")))
            .collect();
        let mut tree = CompareFileTree::new(&files, true);
        let allocation = tree.folders.as_ptr();
        assert_eq!(tree.len(), 20001);
        tree.set_all_expanded(false);
        assert_eq!(tree.len(), 1);
        assert_eq!(tree.reveal(9999), Some(10001));
        assert_eq!(tree.row_for_file(9980), None);
        tree.set_all_expanded(true);
        tree.toggle_dir(2);
        assert_eq!(tree.row_for_file(9999), Some(19999));
        assert_eq!(tree.folders.as_ptr(), allocation);
        assert!(
            tree.folders
                .iter()
                .filter(|d| d.state.epoch == tree.epoch)
                .count()
                < 32
        );
    }
}
