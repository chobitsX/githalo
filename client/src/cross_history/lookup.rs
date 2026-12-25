//! A hash can identify an older commit, a locally detached commit or a
//! non-commit object. Resolve only hexadecimal prefixes, never user revspecs.
use super::*;

const MAX_CANDIDATES: usize = 64;

pub(super) fn commits(
    target: WorktreeTarget,
    prefix: &str,
    cancel: &AtomicBool,
) -> Result<Vec<Hit>, String> {
    let mut cmd = read_command(&target.root);
    cmd.arg("rev-parse").arg(format!("--disambiguate={prefix}"));
    // Even a pathological object database cannot produce unbounded output.
    let raw = read(cmd, (MAX_CANDIDATES + 1) * 66, cancel)?;
    let mut ids = Vec::new();
    for line in raw.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
        let oid = git::object_id(line.strip_suffix(b"\r").unwrap_or(line))?;
        if oid.starts_with(prefix) {
            if ids.len() == MAX_CANDIDATES {
                return Err(tr!(CROSS_REFINE_HASH).into());
            }
            ids.push(oid);
        }
    }
    metadata(target, ids, cancel)
}

/// Only after a global prefix miss. Stream IDs rather than messages or raw
/// objects. One bounded revision walk per worktree, never an implicit fetch.
pub(super) fn fragments(
    target: WorktreeTarget,
    needle: &str,
    cancel: &AtomicBool,
) -> Result<(Vec<Hit>, bool), String> {
    let mut cmd = read_command(&target.root);
    cmd.args(["rev-list", "--branches", "--remotes", "--tags"])
        .arg(format!("--max-count={}", MAX_SCANNED + 1))
        .arg("--");
    let data = read(cmd, (MAX_SCANNED + 1) * 66, cancel)?;
    let mut ids = Vec::new();
    let mut limited = false;
    for (i, raw) in data
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        if i >= MAX_SCANNED {
            limited = true;
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(tr!(CROSS_STOPPED).into());
        }
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if !git::is_oid(raw) {
            return Err(tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD).into());
        }
        let id = std::str::from_utf8(raw)
            .map_err(|_| tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD))?;
        if id.contains(needle) {
            if ids.len() == MAX_CANDIDATES {
                limited = true;
                break;
            }
            ids.push(id.to_owned());
        }
    }
    Ok((read_commits(target, ids, cancel)?, limited))
}

fn metadata(
    target: WorktreeTarget,
    ids: Vec<String>,
    cancel: &AtomicBool,
) -> Result<Vec<Hit>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // Git log peels annotated tags, so filter *before* asking it for metadata.
    // One batch per matching repository, regardless of prefix ambiguity.
    let mut cmd = read_command(&target.root);
    cmd.args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
    let input = ids.join("\n") + "\n";
    let types = read_input(cmd, MAX_CANDIDATES * 96, cancel, Some(input.as_bytes()))?;
    let mut commits = Vec::new();
    let mut lines = types.split(|b| *b == b'\n');
    for id in ids {
        let line = lines
            .next()
            .ok_or(tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD))?;
        let kind = line
            .strip_prefix(id.as_bytes())
            .and_then(|s| s.strip_prefix(b" "))
            .ok_or(tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD))?;
        match kind.strip_suffix(b"\r").unwrap_or(kind) {
            b"commit" => commits.push(id),
            b"tag" | b"tree" | b"blob" => {}
            _ => return Err(tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD).into()),
        }
    }
    read_commits(target, commits, cancel)
}
fn read_commits(
    target: WorktreeTarget,
    commits: Vec<String>,
    cancel: &AtomicBool,
) -> Result<Vec<Hit>, String> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let mut cmd = log_command(&target);
    cmd.arg("--no-walk=unsorted").args(&commits).arg("--");
    let bytes = read(cmd, OUTPUT_CAP, cancel)?;
    let (hits, _) = parse_log(&bytes, target, MAX_CANDIDATES, cancel, |_, _, _| true)?;
    if hits.len() != commits.len() || hits.iter().zip(commits).any(|(hit, id)| hit.oid != id) {
        return Err(tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD).into());
    }
    Ok(hits)
}
