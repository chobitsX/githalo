use super::*;
use crate::platform::git_path_for;

pub(super) fn envelope(line: &[u8]) -> Option<&[u8]> {
    let id = line
        .strip_prefix(b"From ")?
        .strip_suffix(b" Mon Sep 17 00:00:00 2001")?;
    is_oid(id).then_some(id)
}

fn regular(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let stat = fs::symlink_metadata(path).map_err(err)?;
    if !stat.is_file() {
        return Err(tr!(PATCH_BAD_PATH).into());
    }
    if stat.len() > max as u64 {
        return Err(limit());
    }
    let mut bytes = Vec::with_capacity(stat.len() as usize);
    fs::File::open(path)
        .map_err(err)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() > max {
        return Err(limit());
    }
    Ok(bytes)
}

pub(super) fn source(paths: &[PathBuf], cancel: &AtomicBool) -> Result<(Vec<u8>, bool), String> {
    let mut data = Vec::new();
    let mut kind = None;
    let mut count = 0;
    for path in paths {
        if !supported(path) || !path.is_absolute() {
            return Err(tr!(PATCH_BAD_PATH).into());
        }
        if cancel.load(Ordering::Acquire) {
            return Err(invalid());
        }
        let content = regular(path, MAX_BYTES - data.len())?;
        if content.is_empty() || content.contains(&0) {
            return Err(invalid());
        }
        let mut lines = content.split(|c| *c == b'\n');
        let header = lines.next().ok_or_else(invalid)?;
        let mail = envelope(header.strip_suffix(b"\r").unwrap_or(header)).is_some();
        if !mail
            && ![b"diff --git ".as_slice(), b"--- ", b"Index: "]
                .iter()
                .any(|p| header.starts_with(p))
        {
            return Err(invalid());
        }
        if kind.replace(mail).is_some_and(|old| old != mail) {
            return Err(tr!(PATCH_MIXED).into());
        }
        count += 1;
        if mail {
            // Bound the number of files git mailsplit could create even for an
            // adversarial input containing thousands of envelope-like lines.
            for _ in lines.filter(|line| line.starts_with(b"From ")) {
                count += 1;
                if count > MAX_COMMITS {
                    return Err(too_many());
                }
            }
        }
        if count > MAX_COMMITS {
            return Err(too_many());
        }
        data.extend(content);
        if !data.ends_with(b"\n") {
            if data.len() == MAX_BYTES {
                return Err(limit());
            }
            data.push(b'\n');
        }
    }
    Ok((data, kind.ok_or_else(invalid)?))
}

pub(super) fn parse(
    repo: &Checkout,
    source: &[u8],
    mail: bool,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, Vec<Message>), String> {
    let mut diffs = Vec::new();
    let mut messages = vec![];
    let mut remaining = MAX_FILES;
    if !mail {
        let files = changes(repo, source, 0, remaining, cancel)?;
        return Ok((
            source.to_vec(),
            vec![Message {
                title: String::new(),
                author: String::new(),
                date: String::new(),
                body: String::new(),
                files,
            }],
        ));
    }
    let tmp = tempfile::tempdir().map_err(err)?;
    let root = &repo.worktree.root;
    let mut split = repo.command();
    let mut out = std::ffi::OsString::from("-o");
    out.push(git_path_for(root, tmp.path()));
    split.arg("mailsplit").arg(out);
    let bytes = read(split, Some(source), 16, cancel)?;
    let n = String::from_utf8_lossy(&bytes)
        .trim()
        .parse::<usize>()
        .map_err(|_| invalid())?;
    if !(1..=MAX_COMMITS).contains(&n) {
        return Err(too_many());
    }
    let message = tmp.path().join("message");
    let patch = tmp.path().join("patch");
    for ix in 1..=n {
        if cancel.load(Ordering::Acquire) {
            return Err(invalid());
        }
        let body = regular(&tmp.path().join(format!("{ix:04}")), MAX_BYTES)?;
        let mut cmd = repo.command();
        cmd.args(["mailinfo", "-b", "--no-scissors"])
            .arg(git_path_for(root, &message))
            .arg(git_path_for(root, &patch));
        let meta = read(cmd, Some(&body), MAX_LINE * 4, cancel)?;
        let meta = String::from_utf8_lossy(&meta);
        let value = |prefix: &str| {
            meta.lines()
                .find_map(|l| l.strip_prefix(prefix))
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        let (title, name, email, date) = (
            value("Subject: "),
            value("Author: "),
            value("Email: "),
            value("Date: "),
        );
        if title.is_empty() || name.is_empty() || email.is_empty() {
            return Err(invalid());
        }
        let note = regular(&message, 1024 * 1024)?;
        let delta = regular(&patch, MAX_BYTES - diffs.len())?;
        let files = changes(repo, &delta, diffs.len(), remaining, cancel)?;
        remaining -= files.len();
        diffs.extend(delta);
        messages.push(Message {
            title,
            author: format!("{name} <{email}>"),
            date,
            body: String::from_utf8_lossy(&note).trim().to_owned(),
            files,
        });
    }
    Ok((diffs, messages))
}

fn changes(
    repo: &Checkout,
    diff: &[u8],
    offset: usize,
    budget: usize,
    cancel: &AtomicBool,
) -> Result<Vec<FileChange>, String> {
    let mut cmd = repo.command();
    cmd.args(["apply", "--numstat", "-z", "--whitespace=nowarn"]);
    let stats = read(cmd, Some(diff), 4 * 1024 * 1024, cancel)?;
    let mut files = Vec::new();
    for record in stats.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        if files.len() >= budget {
            return Err(limit());
        }
        let mut fields = record.splitn(3, |b| *b == b'\t');
        let mut number = || -> Result<Option<usize>, String> {
            let n = fields.next().ok_or_else(invalid)?;
            if n == b"-" {
                return Ok(None);
            }
            Ok(Some(
                std::str::from_utf8(n)
                    .map_err(|_| invalid())?
                    .parse()
                    .map_err(|_| invalid())?,
            ))
        };
        let (added, removed) = (number()?, number()?);
        let raw = fields.next().ok_or_else(invalid)?;
        if raw.is_empty() || raw.len() > 4096 {
            return Err(invalid());
        }
        let path = PathBuf::from(git::os_string(raw)?);
        if path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(invalid());
        }
        files.push(FileChange {
            path,
            added,
            removed,
            range: offset..offset + diff.len(),
        });
    }
    if files.is_empty() {
        return Err(invalid());
    }
    if files.len() == 1 {
        return Ok(files);
    }
    let mut n = 0;
    let mut pos = offset;
    for line in diff.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"diff --git ") {
            if n > 0 {
                files[n - 1].range.end = pos;
            }
            files.get_mut(n).ok_or_else(invalid)?.range.start = pos;
            n += 1;
        }
        pos += line.len();
    }
    if n != files.len() {
        return Err(invalid());
    }
    Ok(files)
}
