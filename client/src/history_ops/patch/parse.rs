use super::*;
use crate::platform::git_path_for;
use sha2::{Digest, Sha256};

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

pub(super) struct Source {
    pub data: Vec<u8>,
    pub mail: bool,
    protected: bool,
    pub fingerprints: Vec<[u8; 32]>,
}

fn read_source(
    path: &Path,
    remaining: &mut usize,
    expected: Option<&[u8; 32]>,
) -> Result<(Vec<u8>, [u8; 32]), String> {
    let bytes = regular(path, *remaining)?;
    *remaining -= bytes.len();
    // Check each file before parsing or normalizing any of its contents.
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if expected.is_some_and(|old| *old != digest) {
        return Err(format!("{} {}", tr!(PATCH_CHANGED), path.display()));
    }
    Ok((bytes, digest))
}

pub(super) fn verify_sources(paths: &[PathBuf], fingerprints: &[[u8; 32]]) -> Result<(), String> {
    let mut remaining = MAX_BYTES;
    for (path, digest) in paths.iter().zip(fingerprints) {
        read_source(path, &mut remaining, Some(digest))?;
    }
    Ok(())
}

// A transport may have added a CR to *every* newline, including the mbox
// envelope. Strip that layer only. In an LF mailbox any CR belongs to the
// payload, even when only some lines of the file have CRLF endings.
fn append_mail(data: &mut Vec<u8>, content: &[u8]) -> Result<bool, String> {
    let mut transport = false;
    let mut headers = false;
    let mut protected = false;
    for line in content.split_inclusive(|b| *b == b'\n') {
        let Some(text) = line.strip_suffix(b"\n") else {
            data.extend_from_slice(line);
            break;
        };
        if text.starts_with(b"From ") && envelope(text.trim_ascii_end()).is_some() {
            transport = text.ends_with(b"\r");
            headers = true;
        }
        let text = if transport {
            text.strip_suffix(b"\r").ok_or_else(invalid)?
        } else {
            text
        };
        if headers {
            protected |= text == mail::KEEP.as_bytes();
            headers = !text.is_empty();
        }
        data.extend_from_slice(text);
        data.push(b'\n');
    }
    Ok(protected)
}

pub(super) fn source(
    paths: &[PathBuf],
    previous: Option<&Review>,
    cancel: &AtomicBool,
) -> Result<Source, String> {
    let mut data = Vec::new();
    let mut fingerprints = Vec::with_capacity(paths.len());
    let mut remaining = MAX_BYTES;
    let mut kind = None;
    let mut protected = false;
    let mut count = 0;
    for (ix, path) in paths.iter().enumerate() {
        if !supported(path) || !path.is_absolute() {
            return Err(tr!(PATCH_BAD_PATH).into());
        }
        if cancel.load(Ordering::Acquire) {
            return Err(invalid());
        }
        let (content, digest) =
            read_source(path, &mut remaining, previous.map(|r| &r.fingerprints[ix]))?;
        fingerprints.push(digest);
        if content.is_empty() || content.contains(&0) {
            return Err(invalid());
        }
        let mut lines = content.split(|c| *c == b'\n');
        let header = lines.next().ok_or_else(invalid)?;
        let mail = envelope(header.strip_suffix(b"\r").unwrap_or(header)).is_some();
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
        if mail {
            protected |= append_mail(&mut data, &content)?;
        } else {
            data.extend_from_slice(unified::plain(&content)?);
        }
        if !data.ends_with(b"\n") {
            remaining = remaining.checked_sub(1).ok_or_else(limit)?;
            data.push(b'\n');
        }
    }
    Ok(Source {
        data,
        protected,
        mail: kind.ok_or_else(invalid)?,
        fingerprints,
    })
}

pub(super) fn parse(
    repo: &Checkout,
    source: Source,
    choices: &[bool; MAX_COMMITS],
    cancel: &AtomicBool,
) -> Result<Parsed, String> {
    let mut diffs = Vec::new();
    let mut messages = vec![];
    let mut remaining = MAX_FILES;
    if !source.mail {
        let files = changes(repo, &source.data, 0, remaining, cancel)?;
        return Ok(Parsed {
            diffs: source.data,
            mailbox: None,
            messages: vec![Message {
                title: String::new(),
                author: String::new(),
                date: String::new(),
                body: String::new(),
                literal_text: None,
                files,
            }],
        });
    }
    let tmp = tempfile::tempdir().map_err(err)?;
    let root = &repo.worktree.root;
    let mut split = repo.command();
    let mut out = std::ffi::OsString::from("-o");
    out.push(git_path_for(root, tmp.path()));
    split.args(["mailsplit", "--keep-cr"]).arg(out);
    let bytes = read(split, Some(&source.data), 16, cancel)?;
    let n = String::from_utf8_lossy(&bytes)
        .trim()
        .parse::<usize>()
        .map_err(|_| invalid())?;
    if !(1..=MAX_COMMITS).contains(&n) {
        return Err(too_many());
    }
    let keep = source.protected || choices.contains(&true);
    let mut mailbox = Vec::new();
    for (index, &quote) in choices[..n].iter().enumerate() {
        let ix = index + 1;
        if cancel.load(Ordering::Acquire) {
            return Err(invalid());
        }
        let raw = regular(&tmp.path().join(format!("{ix:04}")), MAX_BYTES)?;
        let literal = mail::keep_subject(&raw)?;
        let (mut message, delta) = mailinfo(repo, &raw, tmp.path(), literal, cancel)?;
        if delta.len() > MAX_BYTES - diffs.len() {
            return Err(limit());
        }
        let files = changes(repo, &delta, diffs.len(), remaining, cancel)?;
        let diff = &delta[files[0].range.start - diffs.len()..];
        let note = if literal {
            None
        } else {
            mail::quoted_text(&raw, diff)
        };
        if keep {
            if quote {
                let (adapted, preview) = mail::quote(
                    repo,
                    &raw,
                    note.ok_or_else(invalid)?,
                    diff,
                    tmp.path(),
                    cancel,
                )?;
                message = preview;
                mailbox.extend(adapted);
            } else if literal {
                mailbox.extend_from_slice(&raw);
            } else {
                let adapted = mail::with_subject(&raw, &message.title)?;
                let (check, patch) = mailinfo(repo, &adapted, tmp.path(), true, cancel)?;
                if check.title != message.title
                    || check.author != message.author
                    || check.date != message.date
                    || check.body != message.body
                    || patch != delta
                {
                    return Err(tr!(PATCH_MESSAGE_UNSAFE).into());
                }
                mailbox.extend(adapted);
            }
            if mailbox.len() > MAX_BYTES {
                return Err(limit());
            }
        }
        message.literal_text = note.map(|_| quote);
        message.files = files;
        remaining -= message.files.len();
        diffs.extend(delta);
        messages.push(message);
    }
    Ok(Parsed {
        diffs,
        messages,
        mailbox: Some(Mailbox {
            bytes: if keep { mailbox } else { source.data },
            keep,
        }),
    })
}

pub(super) fn mailinfo(
    repo: &Checkout,
    raw: &[u8],
    tmp: &Path,
    keep: bool,
    cancel: &AtomicBool,
) -> Result<(Message, Vec<u8>), String> {
    let root = &repo.worktree.root;
    let message = tmp.join("message");
    let patch = tmp.join("patch");
    let mut cmd = repo.command();
    cmd.args(["mailinfo", if keep { "-k" } else { "-b" }, "--no-scissors"])
        .arg(git_path_for(root, &message))
        .arg(git_path_for(root, &patch));
    let meta = read(cmd, Some(raw), MAX_LINE * 4, cancel)?;
    let meta = std::str::from_utf8(&meta).map_err(|_| invalid())?;
    let value = |prefix: &str| {
        meta.lines()
            .find_map(|l| l.strip_prefix(prefix))
            .unwrap_or("")
            .trim()
    };
    let (name, email, date) = (value("Author: "), value("Email: "), value("Date: "));
    let mut text = meta
        .lines()
        .filter_map(|l| l.strip_prefix("Subject: "))
        .collect::<Vec<_>>()
        .join("\n");
    text.truncate(text.trim_end().len());
    if text.is_empty() || name.is_empty() || email.is_empty() {
        return Err(invalid());
    }
    let note = regular(&message, 1024 * 1024)?;
    let note = std::str::from_utf8(&note)
        .map_err(|_| invalid())?
        .trim_end();
    if !note.is_empty() {
        text.push_str("\n\n");
        text.push_str(note);
    }
    let (title, body) = text.split_once("\n\n").unwrap_or((&text, ""));
    Ok((
        Message {
            title: title.to_owned(),
            author: format!("{name} <{email}>"),
            date: date.to_owned(),
            body: body.to_owned(),
            literal_text: None,
            files: vec![],
        },
        regular(&patch, MAX_BYTES)?,
    ))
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
    unified::assign_ranges(diff, offset, &mut files)?;
    Ok(files)
}
