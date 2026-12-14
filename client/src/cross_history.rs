//! Read-only, bounded multi-repository history. No active workspace state is
//! touched until the user explicitly chooses a hit in the desktop UI.
use crate::{
    git::{self, read_command},
    history::{self, ChangedFile},
    tr,
    worktree::{WorktreeId, WorktreeTarget},
    wsl::GitCommandExt as _,
};
use chrono::{Duration as Days, Local, NaiveDate, TimeZone};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
pub const MAX_HITS: usize = 2000;
const OUTPUT_CAP: usize = 12 * 1024 * 1024;
const MAX_SCANNED: usize = 50_000;
const MAX_WORD: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub term: String,
}
impl Query {
    pub fn recent(days: i64, term: String) -> Self {
        let end = Local::now().date_naive();
        Self {
            start: end - Days::days((days - 1).clamp(0, 36500)),
            end,
            term,
        }
    }
    pub fn parse(start: &str, end: &str, term: &str) -> Result<Self, String> {
        let date = |v: &str| {
            NaiveDate::parse_from_str(v.trim(), "%Y-%m-%d")
                .map_err(|_| tr!(CROSS_INVALID_DATE).to_owned())
        };
        let q = Self {
            start: date(start)?,
            end: date(end)?,
            term: term.trim().into(),
        };
        q.bounds()?;
        Ok(q)
    }
    fn bounds(&self) -> Result<(i64, i64), String> {
        if self.term.len() > MAX_WORD || self.term.contains(['\n', '\r', '\0']) {
            return Err(tr!(CROSS_BAD_TERM).into());
        }
        if self.end < self.start {
            return Err(tr!(CROSS_INVALID_DATE).into());
        }
        let midnight = |date: NaiveDate| {
            Local
                .from_local_datetime(&date.and_hms_opt(0, 0, 0)?)
                .earliest()
                .map(|v| v.timestamp())
        };
        let start = midnight(self.start).ok_or(tr!(CROSS_INVALID_DATE))?;
        let until = self
            .end
            .succ_opt()
            .and_then(midnight)
            .ok_or(tr!(CROSS_INVALID_DATE))?;
        Ok((start, until))
    }
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub target: Arc<WorktreeTarget>,
    pub oid: String,
    pub author: String,
    pub subject: String,
    pub body: String,
    pub timestamp: i64,
    pub time: String,
}
#[derive(Default, Debug)]
pub struct Results {
    pub hits: Vec<Hit>,
    pub failures: BTreeMap<WorktreeId, String>,
    pub limited: bool,
}

fn limited_text(bytes: &[u8], max: usize) -> String {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(max)]);
    if bytes.len() > max {
        format!("{text}…")
    } else {
        text.into_owned()
    }
}

// Drain both pipes concurrently. Check cancellation even if Git hasn't produced
// its first byte. A slow mount must not tie up the foreground history pool.
fn read(mut cmd: Command, max: usize, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err(tr!(CROSS_STOPPED).into());
    }
    let mut child = cmd
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .git_spawn()
        .map_err(|e| e.to_string())?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let start = Instant::now();
    let mut bytes = Vec::new();
    let mut errors = Vec::new();
    let status = thread::scope(|scope| {
        let stdout = scope.spawn(|| out.take(max as u64 + 1).read_to_end(&mut bytes));
        scope.spawn(|| {
            let _ = err.take(65536).read_to_end(&mut errors);
        });
        loop {
            if cancel.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(12) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if cancel.load(Ordering::Relaxed) {
                    tr!(CROSS_STOPPED)
                } else {
                    tr!(CROSS_TIMEOUT)
                }
                .to_owned());
            }
            if stdout.is_finished() {
                let size = match stdout.join().unwrap() {
                    Ok(n) => n,
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(error.to_string());
                    }
                };
                if size > max {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(tr!(CROSS_OVERSIZE).into());
                }
                break;
            }
            thread::sleep(Duration::from_millis(6));
        }
        loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                return Ok(status);
            }
            if cancel.load(Ordering::Acquire) || start.elapsed() > Duration::from_secs(12) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!(CROSS_TIMEOUT).to_owned());
            }
            thread::sleep(Duration::from_millis(6));
        }
    })?;
    if !status.success() {
        let mut output = std::process::Output {
            status,
            stdout: bytes,
            stderr: errors,
        };
        if crate::wsl::is_wsl_command(&cmd) {
            crate::wsl::normalize_failure_output(&mut output)
        }
        return Err(
            git::redact_urls_in_text(&limited_text(&output.stderr, 2048))
                .trim()
                .to_owned(),
        );
    }
    Ok(bytes)
}

fn scan(
    target: WorktreeTarget,
    query: &Query,
    cancel: &AtomicBool,
    limit: usize,
) -> Result<(Vec<Hit>, bool), String> {
    let (start, until) = query.bounds()?;
    let mut cmd = read_command(&target.root);
    let word = query.term.to_lowercase();
    let maybe_id =
        !word.is_empty() && word.len() <= 64 && word.bytes().all(|b| b.is_ascii_hexdigit());
    // When the query may be a hash we also need to examine OIDs, not only messages.
    let max = if maybe_id { MAX_SCANNED } else { limit };
    cmd.args([
        "log",
        "--no-show-signature",
        "--no-color",
        "--no-notes",
        "--no-decorate",
        "--branches",
        "--remotes",
        "-z",
        "--format=%H%x00%ct%x00%an%x00%B",
    ])
    .arg(format!("--since-as-filter=@{start}"))
    .arg(format!("--until=@{}", until - 1))
    .arg(format!("--max-count={}", max + 1));
    if !word.is_empty() && !maybe_id {
        cmd.args(["-i", "--fixed-strings"])
            .arg(format!("--grep={}", query.term));
    }
    cmd.arg("--");
    let data = read(cmd, OUTPUT_CAP, cancel)?;
    let target = Arc::new(target);
    let mut fields = data
        .strip_suffix(&[0])
        .unwrap_or(&data)
        .split(|&b| b == 0)
        .filter(|_| !data.is_empty());
    let mut hits = Vec::new();
    let mut scanned = 0;
    while let Some(oid) = fields.next() {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr!(CROSS_STOPPED).into());
        }
        scanned += 1;
        if scanned > max {
            return Ok((hits, true));
        }
        let invalid = || tr!(REVISION_GIT_RETURNED_INCOMPLETE_COMMIT_RECORD).to_owned();
        let timestamp = std::str::from_utf8(fields.next().ok_or_else(invalid)?)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(invalid)?;
        let author = fields.next().ok_or_else(invalid)?;
        let message = fields.next().ok_or_else(invalid)?;
        if !git::is_oid(oid) {
            return Err(invalid());
        }
        let oid = String::from_utf8_lossy(oid).into_owned();
        if timestamp < start || timestamp >= until {
            continue;
        }
        if maybe_id
            && !oid.contains(&word)
            && !String::from_utf8_lossy(message)
                .to_lowercase()
                .contains(&word)
        {
            continue;
        }
        if hits.len() == limit {
            return Ok((hits, true));
        }
        let text = limited_text(message, 4096);
        let mut lines = text.trim().lines();
        let subject = limited_text(lines.next().unwrap_or_default().as_bytes(), 512);
        let time = Local
            .timestamp_opt(timestamp, 0)
            .single()
            .ok_or_else(invalid)?
            .format("%Y-%m-%d %H:%M")
            .to_string();
        hits.push(Hit {
            target: target.clone(),
            oid,
            author: limited_text(author, 256),
            subject,
            body: lines.collect::<Vec<_>>().join("\n").trim().into(),
            timestamp,
            time,
        });
    }
    Ok((hits, false))
}

impl Results {
    fn merge(&mut self, mut hits: Vec<Hit>, limited: bool, limit: usize) {
        self.hits.append(&mut hits);
        self.hits.sort_unstable_by(|a, b| {
            b.timestamp
                .cmp(&a.timestamp)
                .then(a.target.id.cmp(&b.target.id))
                .then(a.oid.cmp(&b.oid))
        });
        self.limited |= limited || self.hits.len() > limit;
        self.hits.truncate(limit);
    }
    /// A retry supplies only failed targets plus the successful rows from the last pass.
    pub fn search(
        mut self,
        targets: Vec<WorktreeTarget>,
        q: Query,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Self {
        let limit = limit.clamp(1, MAX_HITS);
        let mut seen = BTreeSet::new();
        let jobs = std::sync::Mutex::new(targets.into_iter().filter(|t| seen.insert(t.id)));
        let (send, recv) = std::sync::mpsc::sync_channel(3);
        thread::scope(|s| {
            for _ in 0..3 {
                let tx = send.clone();
                let jobs = &jobs;
                let q = &q;
                s.spawn(move || {
                    while !cancel.load(Ordering::Acquire) {
                        let Some(target) = jobs.lock().unwrap().next() else {
                            break;
                        };
                        let id = target.id;
                        if tx.send((id, scan(target, q, cancel, limit))).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(send);
            for (id, r) in recv {
                if cancel.load(Ordering::Relaxed) {
                    continue;
                }
                self.failures.remove(&id);
                match r {
                    Ok((hits, cut)) => self.merge(hits, cut, limit),
                    Err(error) => {
                        self.failures.insert(id, error);
                    }
                }
            }
        });
        self
    }
}

fn show(hit: &Hit) -> Result<Command, String> {
    if !git::is_oid(hit.oid.as_bytes()) {
        return Err(tr!(REVISION_INVALID_COMMIT_ID).into());
    }
    let mut cmd = read_command(&hit.target.root);
    cmd.args([
        "show",
        "--format=",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-show-signature",
        "--diff-merges=first-parent",
    ]);
    Ok(cmd)
}
pub fn files(hit: &Hit, cancel: &AtomicBool) -> Result<Vec<ChangedFile>, String> {
    let mut cmd = show(hit)?;
    cmd.args(["--name-status", "-z", &hit.oid, "--"]);
    history::parse_name_status_z(&read(cmd, 2 * 1024 * 1024, cancel)?)
}
pub fn patch(hit: &Hit, file: &ChangedFile, cancel: &AtomicBool) -> Result<Vec<String>, String> {
    let mut cmd = show(hit)?;
    cmd.env("GIT_LITERAL_PATHSPECS", "1")
        .args(["--patch", &hit.oid, "--"])
        .arg(&file.path);
    let bytes = read(cmd, 512 * 1024, cancel)?;
    Ok(bytes
        .split(|&b| b == b'\n')
        .take(25000)
        .map(|line| limited_text(line, 4096))
        .collect())
}
