//! Read-only file finder. The directory tree is not an index: it only contains
//! expanded folders. Keep original Git path bytes separate from the search keys.
use super::{git_paths, ignored::MAX_PATH};
use crate::git::{os_string, read_command};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const QUERY_LIMIT: usize = 256;
const MAX_FILES: usize = 300_000;
const MAX_OUTPUT: usize = 32 * 1024 * 1024;
const MAX_TEXT: usize = 16 * 1024 * 1024;
const INDEX_TIMEOUT: Duration = Duration::from_secs(8);
const MATCH_TIMEOUT: Duration = Duration::from_secs(1);
const IGNORED: u32 = 1 << 31;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchError {
    Unavailable,
    Timeout,
}

// Flat buffers allow sharing a snapshot with pending matches. Replacing it on
// the UI thread does not drop a PathBuf and a String per file.
struct Entry {
    raw: u32,
    folded: u32,
    len: u16,
    key_len: u16,
    basename: u16,
    untracked: bool,
}

#[derive(Default)]
pub(crate) struct FileIndex {
    paths: Vec<u8>,
    keys: String,
    entries: Vec<Entry>,
    limited: bool,
}

pub struct FileHit {
    pub path: PathBuf,
    pub ignored: bool,
    pub untracked: bool,
}

pub struct SearchResults {
    files: Arc<FileIndex>,
    ignored: Option<Arc<FileIndex>>,
    order: Vec<u32>,
    query: String,
    path_query: Option<PathQuery>,
}

impl SearchResults {
    pub fn len(&self) -> usize {
        self.order.len()
    }
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
    pub fn limited(&self) -> bool {
        self.files.limited || self.ignored.as_ref().is_some_and(|idx| idx.limited)
    }

    // Reconstruct highlights only for visible rows. Offsets in the folded
    // index are not necessarily valid byte offsets in the original UTF-8.
    pub fn highlights(&self, i: usize) -> FileHighlights {
        let mut hits = FileHighlights::default();
        let Some((index, entry)) = self.entry(i) else {
            return hits;
        };
        let raw = index.raw(entry);
        let (parent, name) = entry.split_key(entry.key(&index.keys));
        let leaf = if let Some(query) = &self.path_query {
            query.rank(parent, name, Some(&mut hits.parent));
            original_offsets(raw, &mut hits.parent);
            query.leaf.as_str()
        } else if !name.contains(&self.query) && parent.contains(&self.query) {
            hits.parent.extend(
                parent
                    .match_indices(&self.query)
                    .take(8)
                    .map(|(i, m)| i..i + m.len()),
            );
            original_offsets(raw, &mut hits.parent);
            return hits;
        } else {
            &self.query
        };
        if !leaf.is_empty() {
            hits.name.extend(
                name.match_indices(leaf)
                    .take(8)
                    .map(|(i, m)| i..i + m.len()),
            );
            if hits.name.is_empty()
                && leaf.chars().nth(2).is_some()
                && !subsequence(name, leaf, Some(&mut hits.name))
            {
                hits.name.clear();
            }
            let basename = raw.rsplit(|&b| b == b'/').next().unwrap_or_default();
            original_offsets(basename, &mut hits.name);
        }
        hits
    }
    // Run on the match worker, never on the UI. Only an explicit user
    // selection needs to be located after an index refresh.
    pub(crate) fn position(&self, path: &Path) -> Option<usize> {
        let path = crate::platform::git_path(path);
        self.order.iter().position(|&id| {
            let idx = if id & IGNORED != 0 {
                self.ignored.as_ref().unwrap()
            } else {
                &self.files
            };
            idx.raw(&idx.entries[(id & !IGNORED) as usize]) == path.as_encoded_bytes()
        })
    }

    fn entry(&self, i: usize) -> Option<(&FileIndex, &Entry)> {
        let &id = self.order.get(i)?;
        let ignored = id & IGNORED != 0;
        let index = if ignored {
            self.ignored.as_ref()?
        } else {
            &self.files
        };
        let entry = index.entries.get((id & !IGNORED) as usize)?;
        Some((index, entry))
    }

    // Materialize only rows in the viewport. Never use a lossy label for opening.
    pub fn get(&self, i: usize) -> Option<FileHit> {
        let (index, entry) = self.entry(i)?;
        let ignored = self.order[i] & IGNORED != 0;
        Some(FileHit {
            path: PathBuf::from(os_string(index.raw(entry)).ok()?),
            ignored,
            untracked: entry.untracked && !ignored,
        })
    }
}

impl Entry {
    fn key<'a>(&self, keys: &'a str) -> &'a str {
        let start = self.folded as usize;
        &keys[start..start + self.key_len as usize]
    }

    fn split_key<'a>(&self, key: &'a str) -> (&'a str, &'a str) {
        let (dirs, name) = key.split_at(self.basename as usize);
        (dirs.strip_suffix('/').unwrap_or(dirs), name)
    }
}

impl FileIndex {
    pub(crate) fn read(
        root: &Path,
        ignored: bool,
        current: impl Fn() -> bool + Sync,
    ) -> Result<Self, SearchError> {
        let start = Instant::now();
        let live = || current() && start.elapsed() < INDEX_TIMEOUT;
        let mut cmd = read_command(root);
        cmd.args(["ls-files", "-z", "-t", "--others", "--exclude-standard"]);
        if ignored {
            cmd.arg("--ignored");
        } else {
            // Stage metadata identifies gitlinks. A deleted tracked path appears
            // as an adjacent H/R pair. No stat calls on the UI or per keystroke.
            cmd.args(["--cached", "--stage", "--deleted"]);
        }
        let cap = if ignored { MAX_OUTPUT / 4 } else { MAX_OUTPUT };
        let output = git_paths::read(cmd, None, cap, &live).ok_or_else(|| {
            if live() {
                SearchError::Unavailable
            } else {
                SearchError::Timeout
            }
        })?;
        Self::parse(&output, cap, ignored, live)
    }

    fn raw(&self, entry: &Entry) -> &[u8] {
        let start = entry.raw as usize;
        &self.paths[start..start + entry.len as usize]
    }

    fn parse(
        bytes: &[u8],
        cap: usize,
        ignored: bool,
        live: impl Fn() -> bool,
    ) -> Result<Self, SearchError> {
        let mut index = Self {
            limited: bytes.len() > cap,
            ..Default::default()
        };
        let max_files = if ignored { MAX_FILES / 4 } else { MAX_FILES };
        let max_text = if ignored { MAX_TEXT / 2 } else { MAX_TEXT };
        let mut key = String::new();
        for (i, record) in bytes[..bytes.len().min(cap)]
            .split_inclusive(|&c| c == 0)
            .enumerate()
        {
            if i % 512 == 0 && !live() {
                return Err(SearchError::Timeout);
            }
            let Some(record) = record.strip_suffix(&[0]) else {
                if index.limited {
                    break;
                }
                return Err(SearchError::Unavailable);
            };
            let [tag, b' ', body @ ..] = record else {
                return Err(SearchError::Unavailable);
            };
            let untracked = *tag == b'?';
            let name = if untracked {
                body
            } else {
                let Some(tab) = body.iter().position(|&b| b == b'\t') else {
                    return Err(SearchError::Unavailable);
                };
                if body.starts_with(b"160000 ") || *tag == b'S' {
                    continue;
                }
                &body[tab + 1..]
            };
            // Git reports nested repositories as directories, and a conflict
            // can have multiple stages for the same file.
            if name.ends_with(b"/") {
                continue;
            }
            let duplicate = index
                .entries
                .last()
                .is_some_and(|entry| index.raw(entry) == name);
            if *tag == b'R' {
                if let Some(prior) = index.entries.pop_if(|_| duplicate) {
                    index.paths.truncate(prior.raw as usize);
                    index.keys.truncate(prior.folded as usize);
                }
                continue;
            }
            if duplicate {
                continue;
            }
            if name.len() > MAX_PATH || !safe_path(name) {
                index.limited = true;
                continue;
            }
            key.clear();
            if name.is_ascii() {
                key.push_str(std::str::from_utf8(name).unwrap());
                key.make_ascii_lowercase();
            } else {
                key.push_str(&String::from_utf8_lossy(name).to_lowercase());
            }
            if index.entries.len() >= max_files
                || index.paths.len() + name.len() > max_text
                || index.keys.len() + key.len() > max_text
            {
                index.limited = true;
                break;
            }
            index.entries.push(Entry {
                raw: index.paths.len() as u32,
                folded: index.keys.len() as u32,
                len: name.len() as u16,
                key_len: key.len() as u16,
                basename: key.rfind('/').map_or(0, |n| n + 1) as u16,
                untracked,
            });
            index.paths.extend_from_slice(name);
            index.keys.push_str(&key);
        }
        Ok(index)
    }

    pub(crate) fn matches(
        self: Arc<Self>,
        ignored: Option<Arc<Self>>,
        query: &str,
        current: impl Fn() -> bool,
    ) -> Result<SearchResults, SearchError> {
        let start = Instant::now();
        let query = query.trim().to_lowercase().replace('\\', "/");
        let path_query = PathQuery::parse(&query);
        let fuzzy = query.len() >= 3 && query.chars().nth(2).is_some();
        let mut groups = [const { Vec::<u32>::new() }; 4 * (PathQuery::LAST_RANK + 1)];
        for (source, index) in
            std::iter::once((0, &self)).chain(ignored.as_ref().map(|idx| (IGNORED, idx)))
        {
            for (i, entry) in index.entries.iter().enumerate() {
                if i % 512 == 0 && (!current() || start.elapsed() > MATCH_TIMEOUT) {
                    return Err(SearchError::Timeout);
                }
                let key = entry.key(&index.keys);
                let score = match &path_query {
                    Some(_) if key == query => Some(0),
                    Some(q) => {
                        let (parent, name) = entry.split_key(key);
                        q.rank(parent, name, None)
                    }
                    None => rank(&key[entry.basename as usize..], key, &query, fuzzy),
                };
                if let Some(rank) = score {
                    // At equal relevance keep regular files ahead of ignored ones
                    // and prefer a root-level file to one buried in a subtree.
                    let bucket = rank * 4
                        + usize::from(source == IGNORED) * 2
                        + usize::from(entry.basename != 0);
                    groups[bucket].push(source | i as u32);
                }
            }
        }
        // Stable relevance buckets, normal paths before ignored at equal rank.
        let mut order = Vec::with_capacity(groups.iter().map(Vec::len).sum());
        for group in groups {
            order.extend(group);
        }
        Ok(SearchResults {
            files: self,
            ignored,
            order,
            query,
            path_query,
        })
    }
}

fn safe_path(name: &[u8]) -> bool {
    #[cfg(windows)]
    if name.contains(&b'\\') || name.contains(&b':') || std::str::from_utf8(name).is_err() {
        return false;
    }
    if name.iter().filter(|&&c| c == b'/').nth(128).is_some() {
        return false;
    }
    name.split(|&c| c == b'/')
        .all(|part| !matches!(part, b"" | b"." | b"..") && !part.eq_ignore_ascii_case(b".git"))
}

fn name_rank(name: &str, q: &str) -> Option<usize> {
    if name == q {
        Some(0)
    } else if name.strip_suffix(q).is_some_and(|stem| stem.ends_with('.')) {
        Some(1)
    } else if name.starts_with(q) {
        Some(2)
    } else if name.contains(q) {
        Some(3)
    } else {
        None
    }
}

fn rank(name: &str, path: &str, q: &str, fuzzy: bool) -> Option<usize> {
    if let Some(rank) = name_rank(name, q) {
        Some(rank)
    } else if path.contains(q) {
        Some(4)
    } else {
        (fuzzy && subsequence(name, q, None)).then_some(5)
    }
}

// Linear, ordered fallback for abbreviations. Only the viewport requests
// offsets. Never build a query × path score matrix or a vector per candidate.
fn subsequence(text: &str, term: &str, mut marks: Option<&mut Vec<Range<usize>>>) -> bool {
    if text.len() < term.len() {
        return false;
    }
    let mut chars = text.char_indices();
    for wanted in term.chars() {
        let Some((i, ch)) = chars.find(|&(_, c)| c == wanted) else {
            return false;
        };
        if let Some(ref mut ranges) = marks
            && ranges.len() < 8
            && ch != '/'
        {
            ranges.push(i..i + ch.len_utf8());
        }
    }
    true
}

/// Split once per query. A slash requires a directory boundary but the
/// user can omit intervening folders, as in "src/login/ts".
struct PathQuery {
    dirs: Vec<String>,
    prefix: String,
    leaf: String,
    fuzzy_leaf: bool,
}

impl PathQuery {
    // Bucket 0 is reserved for an exact relative path. Four directory
    // qualities × four file-name qualities precede abbreviation matches.
    const FUZZY_NAME: usize = 1 + 4 * 4;
    const FUZZY_PATH: usize = Self::FUZZY_NAME + 2;
    const DIRECTORY_ONLY: usize = Self::FUZZY_PATH + 1;
    const LAST_RANK: usize = Self::DIRECTORY_ONLY + 3;

    fn parse(query: &str) -> Option<Self> {
        let (parent, leaf) = query.rsplit_once('/')?;
        let dirs: Vec<_> = parent
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .map(str::to_owned)
            .collect();
        Some(Self {
            prefix: dirs.join("/"),
            dirs,
            leaf: leaf.into(),
            fuzzy_leaf: leaf.chars().nth(2).is_some(),
        })
    }

    fn rank(
        &self,
        parent: &str,
        name: &str,
        mut marks: Option<&mut Vec<Range<usize>>>,
    ) -> Option<usize> {
        let file_rank = if self.leaf.is_empty() {
            None
        } else {
            name_rank(name, &self.leaf)
                .or_else(|| (self.fuzzy_leaf && subsequence(name, &self.leaf, None)).then_some(4))
        };
        // A final fragment can also name a folder ("src/pages"). Require
        // its prefix so "login/ts" doesn't match "Login/components/view.js".
        let last_dir = (file_rank.is_none() && !self.leaf.is_empty()).then_some(&self.leaf);
        if self.dirs.is_empty() && self.leaf.is_empty() {
            return None;
        }
        let quality = self.directory_rank(parent, last_dir, marks.as_deref_mut());
        match (quality, file_rank) {
            // Full relative paths take bucket 0. Prefer exact folders,
            // then descendants, prefixes, substrings and abbreviations.
            (Some(q), Some(r)) if r < 4 => Some(1 + q * 4 + r),
            (Some(q), Some(_)) => Some(Self::FUZZY_NAME + q.min(1)),
            (Some(q), None) => Some(Self::DIRECTORY_ONLY + q),
            (None, Some(_)) => {
                if let Some(ref mut ranges) = marks {
                    ranges.clear();
                }
                subsequence(parent, &self.prefix, marks).then_some(Self::FUZZY_PATH)
            }
            _ => None,
        }
    }

    fn directory_rank(
        &self,
        parent: &str,
        last_dir: Option<&String>,
        mut marks: Option<&mut Vec<Range<usize>>>,
    ) -> Option<usize> {
        let mut remaining = parent;
        let mut quality = 0;
        for term in last_dir.into_iter().chain(self.dirs.iter().rev()) {
            // Walk towards the root, consuming each directory at most once.
            let start = remaining.rfind(term.as_str())?;
            let end = start + term.len();
            let segment = remaining[..start].rfind('/').map_or(0, |i| i + 1);
            if start != segment {
                if last_dir.is_some() && remaining.len() == parent.len() {
                    return None;
                }
                quality = 3;
            } else if end != remaining.len() {
                quality = quality.max(if remaining.as_bytes()[end] == b'/' {
                    1
                } else {
                    2
                });
            }
            if let Some(ref mut ranges) = marks
                && ranges.len() < 8
            {
                ranges.push(start..end);
            }
            remaining = &remaining[..segment.saturating_sub(1)];
        }
        if let Some(ranges) = marks {
            ranges.reverse();
        }
        Some(quality)
    }
}

#[derive(Default)]
pub struct FileHighlights {
    pub name: Vec<Range<usize>>,
    pub parent: Vec<Range<usize>>,
}

fn original_offsets(raw: &[u8], ranges: &mut Vec<Range<usize>>) {
    if ranges.is_empty() || raw.is_ascii() {
        return;
    }
    // Some letters change byte length or expand to multiple codepoints
    // when lowercased. Keep ranges sorted, disjoint and on glyph boundaries.
    let text = String::from_utf8_lossy(raw);
    let mut chars = text.char_indices();
    let mut offset = 0;
    ranges.retain_mut(|range| {
        if range.start < offset {
            return false;
        }
        let mut start = None;
        for (i, ch) in chars.by_ref() {
            offset += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
            if offset > range.start {
                start.get_or_insert(i);
            }
            if offset >= range.end {
                *range = start.unwrap_or(i)..i + ch.len_utf8();
                return true;
            }
        }
        false
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(root)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }
    fn results(data: &[u8], q: &str) -> SearchResults {
        Arc::new(FileIndex::parse(data, MAX_OUTPUT, false, || true).unwrap())
            .matches(None, q, || true)
            .unwrap()
    }
    fn paths(r: &SearchResults) -> Vec<PathBuf> {
        (0..r.len()).map(|i| r.get(i).unwrap().path).collect()
    }

    #[test]
    fn finds_nested_tracked_and_untracked_files_without_expansion() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        git(&root, &["init", "-q"]);
        for dir in [
            "src/pages/订单",
            "src/local",
            "dist",
            "node_modules/pkg",
            "vendor/nested",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(
            root.join(".gitignore"),
            "dist/\nnode_modules/\n*.log\n!important.log\n",
        )
        .unwrap();
        for name in [
            "src/pages/订单/Index.JS",
            "src/local/bridge.js",
            "dist/forced.js",
            "dist/ignored.js",
            "node_modules/pkg/index.js",
            "debug.log",
            "important.log",
            "remove.js",
            "package.json",
            "vendor/nested/index.js",
        ] {
            fs::write(root.join(name), "").unwrap();
        }
        git(&root, &["init", "-q", "vendor/nested"]);
        git(
            &root,
            &[
                "add",
                "-f",
                "--",
                "src/pages/订单/Index.JS",
                "dist/forced.js",
                "remove.js",
            ],
        );
        fs::remove_file(root.join("remove.js")).unwrap();
        let base = Arc::new(FileIndex::read(&root, false, || true).unwrap());
        let hits = base.clone().matches(None, "js", || true).unwrap();
        assert!(!hits.limited());
        let found = paths(&hits);
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.contains(&PathBuf::from("src/pages/订单/Index.JS")));
        assert!(found.contains(&PathBuf::from("dist/forced.js")));
        assert!(found.contains(&PathBuf::from("src/local/bridge.js")));
        assert_eq!(found.last().unwrap(), Path::new("package.json"));
        assert_eq!(
            paths(&base.clone().matches(None, "LOG", || true).unwrap()),
            [PathBuf::from("important.log")]
        );
        let extra = Arc::new(FileIndex::read(&root, true, || true).unwrap());
        let all = base.matches(Some(extra), "js", || true).unwrap();
        assert_eq!(all.len(), 6);
        let ignored = (0..all.len())
            .filter_map(|i| all.get(i))
            .filter(|h| h.ignored)
            .map(|h| h.path)
            .collect::<Vec<_>>();
        assert_eq!(
            ignored,
            [
                PathBuf::from("dist/ignored.js"),
                PathBuf::from("node_modules/pkg/index.js")
            ]
        );
    }

    #[test]
    fn rank_and_path_substrings_are_stable_and_case_insensitive() {
        let bytes=b"? folder/js/test.rs\0? yarn/package.json\0? main.js\0? JSModel.ts\0? JS\0? Code/JavaScriptExample.ts\0";
        assert_eq!(
            paths(&results(bytes, "js")),
            [
                "JS",
                "main.js",
                "JSModel.ts",
                "yarn/package.json",
                "folder/js/test.rs"
            ]
            .map(PathBuf::from)
        );
        assert_eq!(
            paths(&results(bytes, "folder/JS")),
            [PathBuf::from("folder/js/test.rs")]
        );
        assert_eq!(
            paths(&results(bytes, "jvse")),
            [PathBuf::from("Code/JavaScriptExample.ts")]
        );
        assert!(results(bytes, "not-found").is_empty());
        assert_eq!(results("? 目录/文件.js\0".as_bytes(), "目录/文件").len(), 1);
    }

    #[test]
    fn segmented_paths_prefer_direct_hits_then_descendants_and_partial_directories() {
        let data = b"? LoginForm/other.ts\0? src/pages/User/Login/__snapshots__/login.test.tsx.snap\0? src/pages/User/Login/index.tsx\0? src/pages/User/Login/login.test.tsx\0? src/Login/index.js\0? login.ts\0? ts/login/foo.js\0? src/Users/Login/components/view.js\0";
        let expected = [
            "src/pages/User/Login/index.tsx",
            "src/pages/User/Login/login.test.tsx",
            "src/pages/User/Login/__snapshots__/login.test.tsx.snap",
            "LoginForm/other.ts",
        ]
        .map(PathBuf::from);
        for q in ["login/ts", r"LOGIN\ts", "./Login//ts"] {
            let hits = results(data, q);
            assert_eq!(paths(&hits), expected, "{q}");
            let mark = hits.highlights(0);
            assert_eq!(mark.parent, vec![15..20]);
            assert_eq!(mark.name, vec![6..8]);
        }
        let hits = results(data, "src/uSer/log/tsx");
        assert_eq!(paths(&hits), expected[..3]);
        assert_eq!(hits.highlights(2).parent, vec![0..3, 10..14, 15..18]);
        assert!(results(data, "login/user/ts").is_empty());
        assert!(results(data, "log/in/ts").is_empty());
        assert_eq!(results(data, "src/pages/user/login/").len(), 3);
        assert_eq!(results(data, "src/user/login").len(), 4);
        assert!(results(data, "///").is_empty());
    }

    #[test]
    fn complete_relative_paths_win_and_abbreviations_highlight_both_labels() {
        let data = b"? archive/src/Login/index.tsx\0? src/Login/index.tsx\0? src/lgn/idx.ts\0? src/LargeGroupName/Index.tsx\0";
        let exact = results(data, "src/Login/index.tsx");
        assert_eq!(exact.get(0).unwrap().path, Path::new("src/Login/index.tsx"));
        let hits = results(data, "lgn/idx");
        assert_eq!(hits.len(), 4);
        assert_eq!(hits.get(0).unwrap().path, Path::new("src/lgn/idx.ts"));
        let marks = hits.highlights(2);
        assert_eq!(marks.parent, vec![4..5, 6..7, 8..9]);
        assert_eq!(marks.name, vec![0..1, 2..3, 4..5]);
        assert!(results(data, "lgn/xdi").is_empty());
        assert!(results(data, "lgn/idx/tsx").is_empty());
    }

    #[test]
    fn highlights_preserve_original_utf8_offsets_after_case_folding() {
        let hits = results("? İ/产品/登录/İndex.TS\0".as_bytes(), "产品/登录/ts");
        let marks = hits.highlights(0);
        assert_eq!(marks.parent, vec![3..9, 10..16]);
        assert_eq!(marks.name, vec![7..9]);
        assert_eq!(
            results("? İ/İndex.TS\0".as_bytes(), "i/i")
                .highlights(0)
                .name,
            vec![0..2]
        );
    }

    #[test]
    fn search_rejects_metadata_and_unsafe_paths_and_merges_conflicts() {
        let hits=results(b"H 160000 oid 0\tmodule.js\0? nested.js/\0M 100644 oid 1\tconflict.js\0M 100644 oid 2\tconflict.js\0? .git/secret.js\0? ../escape.js\0? a/../../b.js\0? /absolute.js\0S 100644 oid 0\toutside.js\0", "js");
        assert_eq!(paths(&hits), [PathBuf::from("conflict.js")]);
        assert!(hits.limited());
        let index = FileIndex::parse(b"? a.js\0? b.js\0", 10, false, || true).unwrap();
        assert!(index.limited);
        assert_eq!(index.entries.len(), 1);
        assert!(FileIndex::parse(b"? invalid", 100, false, || true).is_err());
        assert!(FileIndex::parse(b"? a\0", 100, false, || false).is_err());
        assert!(Arc::new(index).matches(None, "a", || false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn retains_raw_paths_with_invalid_utf8_and_newlines() {
        use std::os::unix::ffi::OsStrExt;
        let r = results(b"? \xff\t\n-test.rs\0", "test");
        assert_eq!(
            r.get(0).unwrap().path.as_os_str().as_bytes(),
            b"\xff\t\n-test.rs"
        );
    }

    #[test]
    fn virtual_results_allow_random_access_to_the_entire_list() {
        let bytes = (0..10001)
            .map(|i| format!("? dir/{i}.js\0"))
            .collect::<String>();
        let hits = results(bytes.as_bytes(), "js");
        assert_eq!(hits.len(), 10001);
        assert_eq!(hits.get(200).unwrap().path, Path::new("dir/200.js"));
        assert_eq!(hits.get(10000).unwrap().path, Path::new("dir/10000.js"));
        assert!(hits.get(10001).is_none());
    }
}
