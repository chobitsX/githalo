//! Collapsible directory tree projection for read-only comparison file lists.
//! Built with `Arc` storage so large diffs can construct the tree off the UI thread.

use githalo::history::ChangedFile;
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path};
use std::sync::Arc;

const MAX_DIR_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::ui) enum CompareFileRow {
    Directory {
        path: String,
        label: String,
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
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<usize>,
    file_count: usize,
}

impl DirNode {
    fn insert(&mut self, parts: &[String], source_index: usize) {
        let mut node = self;
        for part in parts {
            node.file_count += 1;
            node = node.dirs.entry(part.clone()).or_default();
        }
        node.file_count += 1;
        node.files.push(source_index);
    }

    fn collect_dir_keys(&self, prefix: &str, out: &mut Vec<String>) {
        for (name, child) in &self.dirs {
            let (label, current) = compact_dir(name, child);
            let full_path = join_dir(prefix, &label);
            out.push(full_path.clone());
            current.collect_dir_keys(&full_path, out);
        }
    }

    fn flatten(
        &self,
        prefix: &str,
        depth: usize,
        collapsed: &HashSet<String>,
        rows: &mut Vec<CompareFileRow>,
    ) {
        for (name, child) in &self.dirs {
            let (label, current) = compact_dir(name, child);
            let full_path = join_dir(prefix, &label);
            let expanded = !collapsed.contains(&full_path);
            rows.push(CompareFileRow::Directory {
                path: full_path.clone(),
                label,
                depth,
                expanded,
                file_count: current.file_count,
            });
            if expanded {
                current.flatten(&full_path, depth + 1, collapsed, rows);
            }
        }
        for &source_index in &self.files {
            rows.push(CompareFileRow::File {
                source_index,
                depth,
            });
        }
    }

    fn first_file_index(&self) -> Option<usize> {
        for child in self.dirs.values() {
            if let Some(index) = child.first_file_index() {
                return Some(index);
            }
        }
        self.files.first().copied()
    }

    fn ancestor_keys_for(&self, parts: &[String]) -> Vec<String> {
        let mut ancestors = Vec::new();
        let mut current = self;
        let mut prefix = String::new();
        let mut idx = 0;
        while idx < parts.len() {
            let Some(child) = current.dirs.get(&parts[idx]) else {
                break;
            };
            let mut label = parts[idx].clone();
            let mut node = child;
            idx += 1;
            while node.files.is_empty() && node.dirs.len() == 1 {
                let Some((sub_name, sub_node)) = node.dirs.iter().next() else {
                    break;
                };
                if parts.get(idx).map(String::as_str) != Some(sub_name.as_str()) {
                    break;
                }
                label.push('/');
                label.push_str(sub_name);
                node = sub_node;
                idx += 1;
            }
            let full_path = join_dir(&prefix, &label);
            ancestors.push(full_path.clone());
            prefix = full_path;
            current = node;
        }
        ancestors
    }
}

fn compact_dir<'a>(name: &str, child: &'a DirNode) -> (String, &'a DirNode) {
    let mut label = name.to_owned();
    let mut current = child;
    while current.files.is_empty() && current.dirs.len() == 1 {
        let Some((sub_name, sub_node)) = current.dirs.iter().next() else {
            break;
        };
        label.push('/');
        label.push_str(sub_name);
        current = sub_node;
    }
    (label, current)
}

fn join_dir(prefix: &str, label: &str) -> String {
    if prefix.is_empty() {
        label.to_owned()
    } else {
        format!("{prefix}/{label}")
    }
}

fn parent_components(path: &Path) -> Vec<String> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let mut raw: Vec<String> = parent
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                (!s.is_empty()).then(|| s.into_owned())
            }
            _ => None,
        })
        .collect();
    // Bound recursion on deeply nested paths by compressing any tail beyond the cap.
    if raw.len() > MAX_DIR_DEPTH {
        let tail = raw.split_off(MAX_DIR_DEPTH).join("/");
        raw.push(tail);
    }
    raw
}

#[derive(Clone, Default)]
pub(in crate::ui) struct CompareFileTree {
    root: Arc<DirNode>,
    all_dirs: Arc<[String]>,
    file_count: usize,
    grouped: bool,
    collapsed: HashSet<String>,
    rows: Arc<[CompareFileRow]>,
}

impl CompareFileTree {
    pub(in crate::ui) fn new(files: &[ChangedFile], grouped: bool) -> Self {
        let mut root = DirNode::default();
        for (index, file) in files.iter().enumerate() {
            let parts = parent_components(&file.path);
            root.insert(&parts, index);
        }
        let mut all_dirs = Vec::new();
        root.collect_dir_keys("", &mut all_dirs);
        let mut tree = Self {
            root: Arc::new(root),
            all_dirs: Arc::from(all_dirs),
            file_count: files.len(),
            grouped,
            collapsed: HashSet::new(),
            rows: Arc::from([]),
        };
        tree.rebuild_rows();
        tree
    }

    #[cfg(test)]
    fn rows(&self) -> &[CompareFileRow] {
        &self.rows
    }

    pub(in crate::ui) fn rows_arc(&self) -> Arc<[CompareFileRow]> {
        self.rows.clone()
    }

    pub(in crate::ui) fn is_grouped(&self) -> bool {
        self.grouped
    }

    pub(in crate::ui) fn has_directories(&self) -> bool {
        !self.all_dirs.is_empty()
    }

    pub(in crate::ui) fn can_expand_all(&self) -> bool {
        self.grouped && !self.collapsed.is_empty()
    }

    pub(in crate::ui) fn can_collapse_all(&self) -> bool {
        self.grouped
            && self
                .all_dirs
                .iter()
                .any(|dir| !self.collapsed.contains(dir))
    }

    pub(in crate::ui) fn first_file_index(&self) -> Option<usize> {
        if self.file_count == 0 {
            return None;
        }
        if self.grouped {
            self.root.first_file_index()
        } else {
            Some(0)
        }
    }

    pub(in crate::ui) fn row_for_file(&self, source_index: usize) -> Option<usize> {
        self.rows.iter().position(|row| {
            matches!(
                row,
                CompareFileRow::File {
                    source_index: idx,
                    ..
                } if *idx == source_index
            )
        })
    }

    pub(in crate::ui) fn set_grouped(&mut self, grouped: bool) -> bool {
        if self.grouped == grouped {
            return false;
        }
        self.grouped = grouped;
        self.rebuild_rows();
        true
    }

    pub(in crate::ui) fn toggle_dir(&mut self, path: &str) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_owned());
        }
        if self.grouped {
            self.rebuild_rows();
        }
    }

    pub(in crate::ui) fn expand_all(&mut self) -> bool {
        if self.collapsed.is_empty() {
            return false;
        }
        self.collapsed.clear();
        if self.grouped {
            self.rebuild_rows();
        }
        true
    }

    pub(in crate::ui) fn collapse_all(&mut self) -> bool {
        if !self.can_collapse_all() {
            return false;
        }
        self.collapsed = self.all_dirs.iter().cloned().collect();
        self.rebuild_rows();
        true
    }

    pub(in crate::ui) fn reveal(&mut self, source_index: usize, path: &Path) -> Option<usize> {
        if source_index >= self.file_count {
            return None;
        }
        if !self.grouped {
            return Some(source_index);
        }
        if let Some(row) = self.row_for_file(source_index) {
            return Some(row);
        }
        let parts = parent_components(path);
        let mut changed = false;
        for ancestor in self.root.ancestor_keys_for(&parts) {
            if self.collapsed.remove(&ancestor) {
                changed = true;
            }
        }
        if changed {
            self.rebuild_rows();
        }
        self.row_for_file(source_index)
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::with_capacity(self.file_count + self.all_dirs.len());
        if self.grouped {
            self.root.flatten("", 0, &self.collapsed, &mut rows);
        } else {
            for source_index in 0..self.file_count {
                rows.push(CompareFileRow::File {
                    source_index,
                    depth: 0,
                });
            }
        }
        self.rows = Arc::from(rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn file(path: &str) -> ChangedFile {
        ChangedFile {
            status: "M".into(),
            path: PathBuf::from(path),
            previous_path: None,
        }
    }

    #[test]
    fn groups_compacts_single_child_dirs_and_places_dirs_before_root_files() {
        let files = vec![
            file(".gitignore"),
            file("devices/stmmac/enh_desc.c"),
            file("devices/stmmac/hwif.h"),
            file("crates/core/engine/frame.rs"),
            file("README.md"),
        ];
        let tree = CompareFileTree::new(&files, true);
        assert!(tree.has_directories());
        assert!(!tree.can_expand_all());
        assert!(tree.can_collapse_all());
        assert_eq!(tree.first_file_index(), Some(3));
        assert_eq!(
            tree.rows(),
            &[
                CompareFileRow::Directory {
                    path: "crates/core/engine".into(),
                    label: "crates/core/engine".into(),
                    depth: 0,
                    expanded: true,
                    file_count: 1,
                },
                CompareFileRow::File {
                    source_index: 3,
                    depth: 1,
                },
                CompareFileRow::Directory {
                    path: "devices/stmmac".into(),
                    label: "devices/stmmac".into(),
                    depth: 0,
                    expanded: true,
                    file_count: 2,
                },
                CompareFileRow::File {
                    source_index: 1,
                    depth: 1,
                },
                CompareFileRow::File {
                    source_index: 2,
                    depth: 1,
                },
                CompareFileRow::File {
                    source_index: 0,
                    depth: 0,
                },
                CompareFileRow::File {
                    source_index: 4,
                    depth: 0,
                },
            ]
        );
    }

    #[test]
    fn toggle_collapse_expand_and_flat_switch_preserve_folder_state() {
        let files = vec![
            file("devices/igb/main.c"),
            file("devices/stmmac/a.c"),
            file("devices/stmmac/b.c"),
            file("README.md"),
        ];
        let mut tree = CompareFileTree::new(&files, true);
        assert_eq!(tree.rows().len(), 7);

        tree.toggle_dir("devices/stmmac");
        assert!(tree.can_expand_all());
        assert!(tree.can_collapse_all());
        assert_eq!(tree.rows().len(), 5);
        assert_eq!(tree.row_for_file(1), None);
        assert_eq!(tree.row_for_file(0), Some(2));

        // Flat mode lists all source files at depth 0 and remembers collapsed folders on return.
        assert!(tree.set_grouped(false));
        assert_eq!(tree.first_file_index(), Some(0));
        assert_eq!(tree.rows().len(), 4);
        assert_eq!(tree.row_for_file(1), Some(1));

        assert!(tree.set_grouped(true));
        assert_eq!(tree.rows().len(), 5);
        assert_eq!(tree.row_for_file(1), None);

        assert!(tree.collapse_all());
        assert!(!tree.can_collapse_all());
        assert!(tree.can_expand_all());
        // Only top-level `devices` directory and root `README.md` stay visible.
        assert_eq!(
            tree.rows(),
            &[
                CompareFileRow::Directory {
                    path: "devices".into(),
                    label: "devices".into(),
                    depth: 0,
                    expanded: false,
                    file_count: 3,
                },
                CompareFileRow::File {
                    source_index: 3,
                    depth: 0,
                },
            ]
        );

        // Revealing a file under nested collapsed directories expands every ancestor on its path.
        assert_eq!(tree.reveal(2, Path::new("devices/stmmac/b.c")), Some(4));
        // Unrelated sibling directory stays collapsed.
        assert_eq!(tree.row_for_file(0), None);

        assert!(tree.expand_all());
        assert!(!tree.can_expand_all());
        assert_eq!(tree.rows().len(), 7);
    }

    #[test]
    fn root_only_files_report_no_directories() {
        let files = vec![file(".gitignore"), file("Cargo.toml")];
        let mut tree = CompareFileTree::new(&files, true);
        assert!(!tree.has_directories());
        assert!(!tree.can_expand_all());
        assert!(!tree.can_collapse_all());
        assert!(!tree.collapse_all());
        assert_eq!(tree.rows().len(), 2);
    }

    #[test]
    fn empty_file_list_stays_empty_and_safe() {
        let mut tree = CompareFileTree::new(&[], true);
        assert!(tree.rows().is_empty());
        assert!(!tree.has_directories());
        assert!(!tree.can_expand_all());
        assert!(!tree.can_collapse_all());
        assert!(!tree.collapse_all());
        assert!(!tree.expand_all());
        assert_eq!(tree.first_file_index(), None);
        assert_eq!(tree.row_for_file(0), None);
        assert_eq!(tree.reveal(0, Path::new("a/b.rs")), None);
    }

    #[test]
    fn handles_deeply_nested_paths_beyond_depth_cap() {
        let prefix = (0..65)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let first = format!("{prefix}/a/one.rs");
        let second = format!("{prefix}/a/b/two.rs");
        let files = vec![file(&first), file(&second)];
        let mut tree = CompareFileTree::new(&files, true);
        assert!(tree.has_directories());
        assert!(tree.collapse_all());
        assert_eq!(tree.rows().len(), 1);
        let revealed = tree.reveal(1, Path::new(&second));
        assert!(revealed.is_some());
        assert_eq!(tree.row_for_file(1), revealed);
        assert_eq!(tree.row_for_file(0), None);
    }
}
