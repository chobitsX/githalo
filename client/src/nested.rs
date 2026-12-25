//! Fast, bounded asynchronous discovery of nested Git repositories under a directory.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

/// Maximum directory depth below the scanned root (depth 1 = immediate child).
pub const DEFAULT_MAX_DEPTH: usize = 4;
/// Maximum number of directories visited during one scan to stay responsive on huge trees.
pub const DEFAULT_MAX_DIRS: usize = 4_000;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    "vendor",
    "Pods",
    "venv",
    ".venv",
    "__pycache__",
    ".gradle",
    ".idea",
    ".vscode",
    ".cache",
    ".cargo",
    ".turbo",
    ".parcel-cache",
    "coverage",
    "DerivedData",
    "tmp",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveredNestedRepo {
    pub root: PathBuf,
    pub name: String,
    pub relative_path: String,
}

impl DiscoveredNestedRepo {
    /// First-level folder holding this repository, or `None` when the repository itself is
    /// an immediate child of the scanned root.
    pub fn top_folder(&self) -> Option<&str> {
        self.relative_path.split_once('/').map(|(folder, _)| folder)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct NestedScanOutcome {
    pub repos: Vec<DiscoveredNestedRepo>,
    pub truncated: bool,
    pub incomplete: bool,
}

/// A manual deep scan has one budget across the whole tree, including
/// directories below repositories that were already added to the sidebar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScanMode {
    Quick,
    Deep,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScanProgress {
    pub directories: usize,
    pub found: usize,
}

#[derive(Debug)]
pub enum ScanUpdate {
    Progress(ScanProgress),
    Finished(Result<NestedScanOutcome, String>),
}

struct Limits {
    depth: usize,
    dirs: usize,
    entries: usize,
    results: usize,
    deep: bool,
}

impl Limits {
    fn quick(depth: usize, dirs: usize) -> Self {
        Self {
            depth,
            dirs,
            entries: 250_000,
            results: dirs,
            deep: false,
        }
    }
}

pub fn scan_nested_repos(root: &Path, max_depth: usize, max_dirs: usize) -> NestedScanOutcome {
    walk(
        root,
        Limits::quick(max_depth, max_dirs),
        &BTreeSet::new(),
        |_| true,
    )
    .unwrap_or_default()
}

pub(crate) fn scan_for_import(
    root: &Path,
    mode: ScanMode,
    attached: &BTreeSet<PathBuf>,
    progress: impl FnMut(ScanProgress) -> bool,
) -> Result<NestedScanOutcome, String> {
    let limits = match mode {
        ScanMode::Quick => Limits::quick(DEFAULT_MAX_DEPTH, DEFAULT_MAX_DIRS),
        ScanMode::Deep => Limits {
            depth: 16,
            dirs: 16_000,
            entries: 500_000,
            results: 2_000,
            deep: true,
        },
    };
    walk(root, limits, attached, progress).map_err(|err| err.to_string())
}

// Breadth first, without following links or entering dependency/build trees.
// Check cancellation even in a single directory with hundreds of thousands
// of ordinary files. The callback throttles notifications independently.
fn walk(
    root: &Path,
    limits: Limits,
    attached: &BTreeSet<PathBuf>,
    mut keep_going: impl FnMut(ScanProgress) -> bool,
) -> std::io::Result<NestedScanOutcome> {
    let canonical_root = fs::canonicalize(root)?;
    let mut seen_roots = BTreeSet::from([canonical_root.clone()]);
    let mut outcome = NestedScanOutcome::default();
    if limits.depth == 0 || limits.dirs == 0 {
        return Ok(outcome);
    }
    let start = std::time::Instant::now();
    let mut queue = VecDeque::from([(canonical_root.clone(), 0usize)]);
    let mut progress = ScanProgress::default();
    let mut remaining = limits.entries;
    'scan: while let Some((dir, depth)) = queue.pop_front() {
        if !keep_going(progress) {
            return Ok(NestedScanOutcome::default());
        }
        if start.elapsed().as_secs() >= 20 {
            outcome.truncated = true;
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if depth == 0 => return Err(err),
            Err(_) => {
                outcome.incomplete = true;
                continue;
            }
        };
        let mut children = Vec::new();
        for entry in entries {
            if remaining == 0 {
                outcome.truncated = true;
                break;
            }
            remaining -= 1;
            if remaining.is_multiple_of(64) {
                if !keep_going(progress) {
                    return Ok(NestedScanOutcome::default());
                }
                if start.elapsed().as_secs() >= 20 {
                    outcome.truncated = true;
                    break 'scan;
                }
            }
            let Ok(entry) = entry else {
                outcome.incomplete = true;
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                outcome.incomplete = true;
                continue;
            };
            if !crate::platform::can_descend(&entry, ft)
                || should_skip_dir(&entry.file_name().to_string_lossy())
            {
                continue;
            }
            if children.len() == limits.dirs - progress.directories {
                outcome.truncated = true;
                break;
            }
            children.push(entry.path());
        }
        children.sort_unstable();
        for path in children {
            if !keep_going(progress) {
                return Ok(NestedScanOutcome::default());
            }
            if start.elapsed().as_secs() >= 20 {
                outcome.truncated = true;
                break 'scan;
            }
            progress.directories += 1;
            let is_repo = match path.join(".git").try_exists() {
                Ok(found) => found,
                Err(_) => {
                    outcome.incomplete = true;
                    continue;
                }
            };
            if is_repo {
                let Ok(canonical) = fs::canonicalize(&path) else {
                    outcome.incomplete = true;
                    continue;
                };
                if !canonical.starts_with(&canonical_root) || !seen_roots.insert(canonical.clone())
                {
                    continue;
                }
                if !attached.contains(&canonical) {
                    let relative_path = canonical
                        .strip_prefix(&canonical_root)
                        .unwrap_or(&canonical)
                        .to_string_lossy()
                        .replace('\\', "/");
                    outcome.repos.push(DiscoveredNestedRepo {
                        name: canonical
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        root: canonical,
                        relative_path,
                    });
                    progress.found += 1;
                    if progress.found >= limits.results && limits.deep {
                        outcome.truncated = true;
                        break 'scan;
                    }
                }
                if !limits.deep {
                    continue;
                }
            }
            if depth + 1 < limits.depth {
                queue.push_back((path, depth + 1));
            } else if limits.deep {
                outcome.truncated = true;
            }
        }
        if outcome.truncated && (remaining == 0 || progress.directories == limits.dirs) {
            break;
        }
    }
    outcome
        .repos
        .sort_unstable_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(outcome)
}

fn should_skip_dir(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    SKIP_DIRS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_fake_repo(path: &Path, git_file: bool) {
        fs::create_dir_all(path).unwrap();
        if git_file {
            fs::write(path.join(".git"), "gitdir: /tmp/fake\n").unwrap();
        } else {
            fs::create_dir_all(path.join(".git")).unwrap();
        }
    }

    #[test]
    fn discovers_nested_git_dirs_and_files_while_pruning_ignored_trees() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        make_fake_repo(&root, false);

        // Depth 3 nested repos (matches fuxing-octo/项目代码/fosunpharma-octo/octo-*)
        let web = root.join("code/team/octo-web");
        let server = root.join("code/team/octo-server");
        make_fake_repo(&web, false);
        make_fake_repo(&server, true);

        // Nested repo inside a repo's source tree should be skipped (stop-at-repo-root)
        make_fake_repo(&web.join("inner-fixture"), false);

        // Repos inside pruned dirs or hidden dirs should be skipped
        make_fake_repo(&root.join("node_modules/some-pkg"), false);
        make_fake_repo(&root.join("target/debug/subrepo"), false);
        make_fake_repo(&root.join(".hidden/secret-repo"), false);

        // Too deep (depth 5 when max_depth = 4) should not be visited
        make_fake_repo(&root.join("a/b/c/d/too-deep"), false);

        let outcome = scan_nested_repos(&root, DEFAULT_MAX_DEPTH, DEFAULT_MAX_DIRS);
        assert!(!outcome.truncated);
        let names: Vec<_> = outcome.repos.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["octo-server", "octo-web"]);
        assert_eq!(outcome.repos[0].relative_path, "code/team/octo-server");
        assert_eq!(outcome.repos[1].relative_path, "code/team/octo-web");
    }

    #[test]
    fn respects_max_dirs_budget_and_reports_truncation() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for i in 0..10 {
            make_fake_repo(&root.join(format!("repo-{i:02}")), false);
        }

        let outcome = scan_nested_repos(&root, DEFAULT_MAX_DEPTH, 4);
        assert!(outcome.truncated);
        assert_eq!(outcome.repos.len(), 4);
    }

    #[test]
    fn deep_discovery_crosses_registered_boundaries_and_prunes_dependency_trees() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let first = root.join("platform");
        make_fake_repo(&first, false);
        make_fake_repo(&first.join("service"), true);
        make_fake_repo(&first.join("service/packages/internal/sdk"), false);
        make_fake_repo(&first.join("target/ignored"), false);
        make_fake_repo(&first.join(".hidden/ignored"), false);
        make_fake_repo(&root.join("plain/tree/sdk"), false);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, first.join("loop")).unwrap();
        let known = BTreeSet::from([first]);
        let quick = scan_for_import(&root, ScanMode::Quick, &known, |_| true).unwrap();
        assert_eq!(quick.repos.len(), 1);
        assert_eq!(quick.repos[0].relative_path, "plain/tree/sdk");
        let deep = scan_for_import(&root, ScanMode::Deep, &known, |_| true).unwrap();
        assert!(!deep.truncated && !deep.incomplete);
        assert_eq!(
            deep.repos
                .iter()
                .map(|r| r.relative_path.as_str())
                .collect::<Vec<_>>(),
            [
                "plain/tree/sdk",
                "platform/service",
                "platform/service/packages/internal/sdk"
            ]
        );
    }

    #[test]
    fn scan_limits_cover_the_whole_tree_and_cancellation_discards_partial_results() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        for i in 0..8 {
            make_fake_repo(&root.join(format!("r{i}/inner/leaf")), false);
        }
        let limits = || Limits {
            depth: 8,
            dirs: 100,
            entries: 200,
            results: 100,
            deep: true,
        };
        for bound in [
            Limits {
                depth: 2,
                ..limits()
            },
            Limits {
                dirs: 4,
                ..limits()
            },
            Limits {
                entries: 2,
                ..limits()
            },
            Limits {
                results: 3,
                ..limits()
            },
        ] {
            let result = walk(root, bound, &BTreeSet::new(), |_| true).unwrap();
            assert!(result.truncated);
            assert!(result.repos.len() <= 3);
        }
        let mut stopped = false;
        let cancelled = walk(root, limits(), &BTreeSet::new(), |p| {
            stopped = p.found >= 1;
            !stopped
        })
        .unwrap();
        assert!(stopped);
        assert!(cancelled.repos.is_empty());
        assert!(
            scan_for_import(
                &root.join("missing"),
                ScanMode::Deep,
                &BTreeSet::new(),
                |_| true
            )
            .is_err()
        );
    }
}
