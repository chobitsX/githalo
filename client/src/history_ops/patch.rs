//! Exchange standard Git mailboxes, without interpreting any message as a command.
//! All Git, file and parsing work here belongs on a worker thread.
mod mail;
mod parse;
mod unified;
use super::{ChangesHead, Checkout, WorktreeIdentity, WorktreeTarget, git, is_oid, tr, tr_format};
use crate::wsl::GitCommandExt as _;
use std::{
    fs,
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub const MAX_COMMITS: usize = 64;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILES: usize = 10_000;
const MAX_LINE: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(60);
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn invalid() -> String {
    tr!(PATCH_INVALID).to_owned()
}
fn limit() -> String {
    tr!(PATCH_TOO_LARGE).to_owned()
}
fn too_many() -> String {
    tr!(PATCH_TOO_MANY).to_owned()
}

fn read(
    cmd: Command,
    input: Option<&[u8]>,
    max: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let out = git::read_process::read_bounded(cmd, input, max, &|| {
        !cancel.load(Ordering::Acquire) && start.elapsed() < TIMEOUT
    })
    .ok_or_else(invalid)?;
    if out.len() > max {
        return Err(limit());
    }
    Ok(out)
}

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            ["patch", "diff", "mbox"]
                .iter()
                .any(|name| ext.eq_ignore_ascii_case(name))
        })
}

/// UI history order is newest first. format-patch reverses the supplied
/// no-walk list. Verify the actual envelope IDs before publishing any file.
pub fn export(
    target: &WorktreeTarget,
    newest: &[String],
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    if newest.is_empty() || newest.len() > MAX_COMMITS {
        return Err(too_many());
    }
    if newest.iter().any(|id| !is_oid(id.as_bytes())) {
        return Err(invalid());
    }
    let repo = Checkout::read(target)?;
    let metadata = mail::originals(&repo, newest, cancel)?;
    let commits = mail::commits(newest, &metadata)?;
    let keep = commits.iter().any(mail::Original::needs_keep);
    let mut cmd = repo.command();
    cmd.args([
        "-c",
        "format.useAutoBase=false",
        "-c",
        "i18n.logOutputEncoding=UTF-8",
        "format-patch",
        "--stdout",
        "--root",
        "--no-walk=unsorted",
        "--no-cover-letter",
        "--no-attach",
        "--no-signature",
        "--no-stat",
        "--no-thread",
        "--no-notes",
        "--no-base",
        "--no-add-header",
        "--no-to",
        "--no-cc",
        "--no-from",
        "--no-signoff",
        "--no-zero-commit",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--binary",
        "--full-index",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]);
    if keep {
        // git am accepts a single subject policy for the whole series.
        cmd.args(["--no-numbered", "--keep-subject", "--add-header"])
            .arg(mail::KEEP);
    } else {
        cmd.args([
            "--subject-prefix=PATCH",
            if newest.len() > 1 {
                "--numbered"
            } else {
                "--no-numbered"
            },
        ]);
    }
    cmd.args(newest).arg("--");
    let start = Instant::now();
    let bytes = git::read_process::read_bounded(cmd, None, MAX_BYTES, &|| {
        !cancel.load(Ordering::Acquire) && start.elapsed() < TIMEOUT
    })
    .ok_or_else(|| tr!(PATCH_EXPORT_ERROR).to_owned())?;
    if bytes.len() > MAX_BYTES {
        return Err(limit());
    }
    let mut expected = newest.iter().rev();
    let mut has_diff = false;
    let mut starts = Vec::with_capacity(newest.len() + 1);
    let mut pos = 0;
    for line in bytes.split_inclusive(|c| *c == b'\n') {
        if let Some(id) = parse::envelope(line.strip_suffix(b"\n").unwrap_or(line)) {
            if (pos > 0 && !has_diff) || expected.next().map(|s| s.as_bytes()) != Some(id) {
                return Err(tr!(PATCH_SKIPPED).to_owned());
            }
            starts.push(pos);
            has_diff = false;
        } else if line.starts_with(b"diff --git ") {
            has_diff = true
        }
        pos += line.len();
    }
    if expected.next().is_some() || !has_diff || starts.first() != Some(&0) {
        return Err(tr!(PATCH_SKIPPED).to_owned());
    }
    starts.push(bytes.len());
    mail::protect_export(&repo, &commits, &starts, bytes, keep, cancel)
}

/// Only inspect the first message's bounded headers. Export always uses
/// the same subject mode for all commits in the file.
pub fn requires_keep(bytes: &[u8]) -> bool {
    mail::keep_subject(bytes).unwrap_or(false)
}

pub fn save(path: &Path, bytes: &[u8], replace: bool) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(invalid());
    }
    let mut tmp = tempfile::Builder::new()
        .prefix(".githalo-")
        .tempfile_in(path.parent().ok_or_else(invalid)?)
        .map_err(err)?;
    tmp.write_all(bytes).map_err(err)?;
    tmp.as_file().sync_all().map_err(err)?;
    if replace {
        tmp.persist(path)
    } else {
        tmp.persist_noclobber(path)
    }
    .map_err(|e| err(e.error))?;
    Ok(())
}

#[derive(Debug)]
pub struct FileChange {
    pub path: PathBuf,
    pub added: Option<usize>,
    pub removed: Option<usize>,
    range: Range<usize>,
}
#[derive(Debug)]
pub struct Message {
    pub title: String,
    pub author: String,
    pub date: String,
    pub body: String,
    /// Some when both a forwarded mail and quoted commit text are plausible.
    pub literal_text: Option<bool>,
    pub files: Vec<FileChange>,
}
#[derive(Debug)]
struct Mailbox {
    bytes: Vec<u8>,
    keep: bool,
}
struct Parsed {
    diffs: Vec<u8>,
    messages: Vec<Message>,
    mailbox: Option<Mailbox>,
}
#[derive(Debug)]
pub struct Review {
    target: WorktreeTarget,
    identity: WorktreeIdentity,
    head: ChangesHead,
    paths: Vec<PathBuf>,
    fingerprints: Vec<[u8; 32]>,
    diffs: Vec<u8>,
    mailbox: Option<Mailbox>,
    messages: Vec<Message>,
    count: usize,
}

impl Review {
    pub fn target(&self) -> &WorktreeTarget {
        &self.target
    }
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }
    pub fn is_mail(&self) -> bool {
        self.mailbox.is_some()
    }
    pub fn file_count(&self) -> usize {
        self.count
    }
    pub fn branch(&self) -> String {
        self.head
            .branch_ref
            .as_ref()
            .map(|s| {
                s.to_string_lossy()
                    .trim_start_matches("refs/heads/")
                    .to_owned()
            })
            .unwrap_or_else(|| "HEAD".into())
    }
    pub fn head(&self) -> Option<&str> {
        self.head.oid.as_deref()
    }
    pub fn diff(&self, message: usize, file: usize) -> Option<&[u8]> {
        let range = self.messages.get(message)?.files.get(file)?.range.clone();
        self.diffs.get(range)
    }

    pub fn open(
        target: WorktreeTarget,
        mut paths: Vec<PathBuf>,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        if paths.is_empty() || paths.len() > MAX_COMMITS {
            return Err(too_many());
        }
        paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()).then_with(|| a.cmp(b)));
        if paths.windows(2).any(|p| p[0] == p[1]) {
            return Err(invalid());
        }
        Self::load(target, paths, None, &[false; MAX_COMMITS], cancel)
    }

    /// Re-read on a worker. A choice belongs to one message in these exact
    /// files, never to a different series dropped at the same paths.
    pub fn reload(&self, toggle: Option<usize>, cancel: &AtomicBool) -> Result<Self, String> {
        let mut choices = [false; MAX_COMMITS];
        for (ix, m) in self.messages.iter().enumerate() {
            choices[ix] = m.literal_text == Some(true);
        }
        if let Some(ix) = toggle {
            if self.messages.get(ix).and_then(|m| m.literal_text).is_none() {
                return Err(invalid());
            }
            choices[ix] = !choices[ix];
        }
        Self::load(
            self.target.clone(),
            self.paths.clone(),
            Some(self),
            &choices,
            cancel,
        )
    }

    fn load(
        target: WorktreeTarget,
        paths: Vec<PathBuf>,
        previous: Option<&Self>,
        choices: &[bool; MAX_COMMITS],
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let repo = Checkout::read(&target)?;
        let head = repo.head()?;
        let source = parse::source(&paths, previous, cancel)?;
        let fingerprints = source.fingerprints.clone();
        let Parsed {
            diffs,
            messages,
            mailbox,
        } = parse::parse(&repo, source, choices, cancel)?;
        let count = messages.iter().map(|m| m.files.len()).sum();
        Ok(Self {
            target,
            identity: repo.identity,
            head,
            paths,
            fingerprints,
            diffs,
            mailbox,
            messages,
            count,
        })
    }

    /// Preflight never runs hooks, creates commits, or changes the real index.
    /// Replaying all diffs together lets Git check sequential edits to a path.
    pub fn check(&self, cancel: &AtomicBool) -> Result<(), String> {
        let repo = Checkout::read(&self.target)?;
        if self.identity != repo.identity || repo.head()? != self.head {
            return Err(crate::i18n::WORKTREE_CHANGED.get().into());
        }
        repo.ensure_idle()?;
        if self.is_mail() {
            let mut status = repo.command();
            status.args([
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=no",
                "--ignore-submodules=none",
                "--",
            ]);
            if !read(status, None, 1024 * 1024, cancel)?.is_empty() {
                return Err(tr!(PATCH_DIRTY).into());
            }
            let mut identity = repo.command();
            identity.args(["var", "GIT_COMMITTER_IDENT"]);
            if read(identity, None, MAX_LINE, cancel).is_err() {
                return Err(tr!(PATCH_NO_IDENTITY).into());
            }
        }
        let mut cmd = repo.command();
        cmd.args(["apply", "--check", "--whitespace=nowarn"]);
        if self.is_mail() {
            cmd.arg("--index");
        }
        run_input(cmd, &self.diffs, Some(cancel))?;
        repo.verify_head(&self.head)
    }

    /// Called only by the serialized workspace writer after explicit review.
    pub(crate) fn apply(&self) -> Result<String, String> {
        let cancel = AtomicBool::new(false);
        parse::verify_sources(&self.paths, &self.fingerprints)?;
        self.check(&cancel)?;
        let repo = Checkout::read(&self.target)?;
        if repo.identity != self.identity {
            return Err(crate::i18n::WORKTREE_CHANGED.get().into());
        }
        repo.ensure_idle()?;
        repo.verify_head(&self.head)?;
        let mut cmd = repo.write_command();
        if let Some(mailbox) = &self.mailbox {
            cmd.args([
                "am",
                "--quiet",
                "--patch-format=mbox",
                "--no-3way",
                if mailbox.keep {
                    "--keep"
                } else {
                    "--keep-non-patch"
                },
                "--no-scissors",
                "--no-message-id",
                "--keep-cr",
                "--whitespace=nowarn",
            ]);
            if let Err(detail) = run_input(cmd, &mailbox.bytes, None) {
                if self.identity.git_dir.join("rebase-apply/applying").exists() {
                    return Err(tr_format!(PatchInterrupted, detail));
                }
                return Err(detail);
            }
            Ok(tr_format!(
                PatchApplied,
                count = self.messages.len(),
                branch = self.branch()
            ))
        } else {
            cmd.args(["apply", "--whitespace=nowarn"]);
            run_input(cmd, &self.diffs, None)?;
            Ok(tr_format!(PatchAppliedFiles, count = self.count))
        }
    }
}

// Keep stderr bounded even for verbose hooks. Only read-only checks can be
// cancelled. Never kill a worktree write halfway through a series.
fn run_input(mut cmd: Command, input: &[u8], checking: Option<&AtomicBool>) -> Result<(), String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.git_spawn().map_err(err)?;
    let mut pipe = child.stdin.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut diagnostic = Vec::new();
    let start = Instant::now();
    let status = std::thread::scope(|s| {
        let writer = s.spawn(move || pipe.write_all(input));
        s.spawn(|| {
            let _ = (&mut stderr).take(8192).read_to_end(&mut diagnostic);
            let _ = io::copy(&mut stderr, &mut io::sink());
        });
        let status = if let Some(cancel) = checking {
            loop {
                if cancel.load(Ordering::Acquire) || start.elapsed() > TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(tr!(PATCH_CHECK_FAILED).into());
                }
                if let Some(status) = child.try_wait().map_err(err)? {
                    break status;
                }
                std::thread::sleep(Duration::from_millis(6));
            }
        } else {
            child.wait().map_err(err)?
        };
        if status.success() {
            writer.join().unwrap().map_err(err)?;
        }
        Ok::<_, String>(status)
    })?;
    if !status.success() {
        let detail = String::from_utf8_lossy(&diagnostic);
        return Err(if detail.trim().is_empty() {
            tr!(PATCH_CHECK_FAILED).to_owned()
        } else {
            git::redact_urls_in_text(detail.trim())
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
