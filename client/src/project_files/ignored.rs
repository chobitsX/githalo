//! Bounded, read-only ignore decoration for the project tree. Git interprets
//! the rules. Nothing here is used to authorize a worktree operation.
use crate::git::read_command;
use crate::git::read_process::ReadProcess;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const MAX_BATCH: usize = 256;
pub(crate) const MAX_PATH: usize = 4096;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_TRACKED: usize = 500_000;
const TIMEOUT: Duration = Duration::from_secs(2);

/// One contiguous allocation for path bytes, plus offsets. Dropping a stale
/// snapshot on a worktree switch doesn't free hundreds of thousands of paths.
pub(crate) struct Tracked {
    bytes: Vec<u8>,
    offsets: Vec<(u32, u32)>,
}

impl Tracked {
    fn parse(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() > MAX_INDEX_BYTES || !bytes.is_empty() && !bytes.ends_with(&[0]) {
            return None;
        }
        let mut offsets = Vec::new();
        let mut start = 0;
        for record in bytes.split_inclusive(|b| *b == 0) {
            if offsets.len() == MAX_TRACKED || record.len() <= 1 {
                return None;
            }
            offsets.push((start as u32, (start + record.len() - 1) as u32));
            start += record.len();
        }
        let path = |&(a, b): &(u32, u32)| &bytes[a as usize..b as usize];
        // Normally ls-files is already sorted, including conflict stages.
        if !offsets.is_sorted_by(|a, b| path(a) <= path(b)) {
            offsets.sort_unstable_by(|a, b| path(a).cmp(path(b)));
        }
        Some(Self { bytes, offsets })
    }

    fn lower_bound(&self, key: &[u8]) -> Option<&[u8]> {
        let at = self
            .offsets
            .partition_point(|&(a, b)| &self.bytes[a as usize..b as usize] < key);
        self.offsets
            .get(at)
            .map(|&(a, b)| &self.bytes[a as usize..b as usize])
    }

    fn covers(&self, path: &[u8]) -> bool {
        // Never dim a tracked file, a directory with tracked descendants,
        // or a path underneath a gitlink (owned by another index).
        if self.lower_bound(path) == Some(path) {
            return true;
        }
        let mut prefix = path.to_vec();
        prefix.push(b'/');
        if self
            .lower_bound(&prefix)
            .is_some_and(|p| p.starts_with(&prefix))
        {
            return true;
        }
        path.iter()
            .enumerate()
            .any(|(i, &b)| b == b'/' && self.lower_bound(&path[..i]) == Some(&path[..i]))
    }
}

// Drain stdout while feeding stdin. Either pipe can fill before Git has
// consumed all the input. Check cancellation even if no output has arrived.
fn run(
    mut cmd: Command,
    input: Option<&[u8]>,
    cap: usize,
    live: &(impl Fn() -> bool + Sync),
) -> Option<Vec<u8>> {
    if !live() {
        return None;
    }
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut process = ReadProcess::spawn(cmd.stdout(Stdio::piped()).stderr(Stdio::null())).ok()?;
    let stdout = process.child.stdout.take()?;
    let stdin = process.child.stdin.take();
    let mut output = Vec::new();
    thread::scope(|scope| {
        let writer = input
            .zip(stdin)
            .map(|(data, mut pipe)| scope.spawn(move || pipe.write_all(data)));
        let reader = scope.spawn(|| stdout.take(cap as u64 + 1).read_to_end(&mut output));
        let status = loop {
            if !live() {
                process.stop();
                return None;
            }
            if reader.is_finished() && writer.as_ref().is_none_or(|job| job.is_finished()) {
                match process.child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {}
                    Err(_) => {
                        process.stop();
                        return None;
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        };
        if let Some(writer) = writer {
            writer.join().ok()?.ok()?;
        }
        let size = reader.join().ok()?.ok()?;
        // check-ignore returns 1 when none of the input paths match.
        (size <= cap
            && (status.success() || (input.is_some() && size == 0 && status.code() == Some(1))))
        .then_some(())
    })?;
    Some(output)
}

pub(crate) fn query(
    root: &Path,
    paths: &[PathBuf],
    tracked: &mut Option<Tracked>,
    current: impl Fn() -> bool + Sync,
) -> Option<Vec<bool>> {
    if paths.is_empty() || paths.len() > MAX_BATCH {
        return None;
    }
    let start = Instant::now();
    let live = || current() && start.elapsed() < TIMEOUT;
    let mut input = Vec::new();
    for path in paths {
        let git_path = crate::platform::git_path(path);
        let bytes = git_path.as_encoded_bytes();
        if bytes.len() > MAX_PATH
            || bytes.contains(&0)
            || super::validate_relative(path, false).is_err()
        {
            return None;
        }
        // check-ignore rejects GIT_LITERAL_PATHSPECS. Anchor every relative
        // name explicitly so a leading colon isn't interpreted as magic.
        input.extend_from_slice(b"./");
        input.extend_from_slice(bytes);
        input.push(0);
    }
    let mut cmd = read_command(root);
    cmd.env_remove("GIT_LITERAL_PATHSPECS")
        .args(["check-ignore", "--no-index", "--stdin", "-z"]);
    let output = run(cmd, Some(&input), input.len(), &live)?;
    if output.is_empty() {
        return Some(vec![false; paths.len()]);
    }
    if !output.ends_with(&[0]) || output.iter().filter(|&&b| b == 0).count() > paths.len() {
        return None;
    }
    let matches: HashSet<_> = output[..output.len() - 1].split(|&c| c == 0).collect();
    // Index-aware check-ignore scans a large index repeatedly on some Git
    // versions. Read it once per refresh, only if a rule actually matched.
    if tracked.is_none() {
        let mut cmd = read_command(root);
        cmd.args(["ls-files", "--cached", "-z"]);
        *tracked = Some(Tracked::parse(run(cmd, None, MAX_INDEX_BYTES, &live)?)?);
    }
    let tracked = tracked.as_ref()?;
    let result = input[..input.len() - 1]
        .split(|&c| c == 0)
        .map(|name| matches.contains(name) && !tracked.covers(&name[2..]))
        .collect();
    live().then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(root: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    #[test]
    fn ignore_rules_use_git_semantics_and_keep_tracked_paths_visible() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        git(&root, &["init", "-q"]);
        fs::create_dir_all(root.join("output")).unwrap();
        fs::create_dir_all(root.join("part")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join(".gitignore"),
            "output/\npart/\n*.log\n!visible.log\n",
        )
        .unwrap();
        fs::write(root.join("src/.gitignore"), "secret\n!ok.log\n").unwrap();
        fs::write(root.join(".git/info/exclude"), "local-only\n").unwrap();
        fs::write(root.join(".git/global-exclude"), "external\n").unwrap();
        git(
            &root,
            &["config", "core.excludesFile", ".git/global-exclude"],
        );
        let names = [
            "output",
            "output/result",
            "part",
            "part/keep.txt",
            "part/other",
            "tracked.log",
            "visible.log",
            "src",
            "src/secret",
            "src/ok.log",
            "local-only",
            "external",
            "有 空格.log",
        ];
        for name in names {
            if !root.join(name).is_dir() {
                fs::write(root.join(name), "x").unwrap();
            }
        }
        git(&root, &["add", "-f", "--", "tracked.log", "part/keep.txt"]);
        let paths = names.map(PathBuf::from);
        let mut tracked = None;
        let result = query(&root, &paths, &mut tracked, || true).unwrap();
        assert_eq!(
            result,
            [
                true, true, false, false, true, false, false, false, true, false, true, true, true
            ]
        );
        assert!(tracked.is_some());
        fs::write(root.join(".gitignore"), "!*.log\n").unwrap();
        assert_eq!(
            query(&root, &paths[..2], &mut tracked, || true),
            Some(vec![false, false])
        );
    }

    #[test]
    fn ignore_index_is_bounded_and_component_aware() {
        let tracked = Tracked::parse(b"b/thing\0a-more\0a/file\0nested\0".to_vec()).unwrap();
        for path in ["a", "a/file", "nested/file", "b", "nested"] {
            assert!(tracked.covers(path.as_bytes()), "{path}");
        }
        for path in ["a/new", "a-m", "b/thing2", "nested-another", "nest"] {
            assert!(!tracked.covers(path.as_bytes()), "{path}");
        }
        assert!(Tracked::parse(b"valid\0truncated".to_vec()).is_none());
        assert!(Tracked::parse(b"a\0".repeat(MAX_TRACKED + 1)).is_none());
        assert!(Tracked::parse(vec![0; MAX_INDEX_BYTES + 1]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn ignore_queries_handle_raw_names_and_full_pipes() {
        use std::os::unix::ffi::OsStringExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        git(&root, &["init", "-q"]);
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        let mut paths: Vec<_> = (0..MAX_BATCH - 3)
            .map(|i| {
                PathBuf::from(format!(
                    "long/{i}/{}/{}.log",
                    "p".repeat(180),
                    "q".repeat(180)
                ))
            })
            .collect();
        paths.extend([
            PathBuf::from(":(glob)literal.log"),
            PathBuf::from("line\nbreak.log"),
            PathBuf::from(std::ffi::OsString::from_vec(b"raw-\xff.log".to_vec())),
        ]);
        let result = query(&root, &paths, &mut None, || true).unwrap();
        assert!(result.iter().all(|&ignored| ignored));
        assert!(query(&root, &paths, &mut None, || false).is_none());
        paths.push("overflow.log".into());
        assert!(query(&root, &paths, &mut None, || true).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn ignore_read_rejects_partial_errors_and_kills_stalled_git() {
        let mut failed = Command::new("sh");
        failed.args(["-c", "printf ignored; exit 128"]);
        assert!(run(failed, None, 128, &|| true).is_none());
        let mut stalled = Command::new("sh");
        stalled.args(["-c", "sleep 4 & wait"]);
        let start = Instant::now();
        assert!(
            run(stalled, None, 128, &|| start.elapsed()
                < Duration::from_millis(100))
            .is_none()
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
