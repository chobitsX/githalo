//! Preserve text that Git's mail reader would interpret as patch syntax.
//! Unambiguous mail is left alone, including legitimate in-body authors in
//! patches forwarded by someone other than the original author.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

pub(super) const KEEP: &str = "X-GitHalo-Keep-Subject: 1";

fn unsafe_message() -> String {
    tr!(PATCH_MESSAGE_UNSAFE).to_owned()
}

fn header_end(mail: &[u8]) -> Result<usize, String> {
    mail[..mail.len().min(MAX_LINE * 4)]
        .windows(2)
        .position(|s| s == b"\n\n")
        .map(|n| n + 2)
        .ok_or_else(invalid)
}

pub(super) fn keep_subject(mail: &[u8]) -> Result<bool, String> {
    Ok(mail[..header_end(mail)?]
        .split(|b| *b == b'\n')
        .any(|l| l == KEEP.as_bytes()))
}

// git am takes one subject policy for the entire series. When a selection
// mixes both kinds, carry over the already parsed title of ordinary mail.
pub(super) fn with_subject(raw: &[u8], title: &str) -> Result<Vec<u8>, String> {
    let end = header_end(raw)?;
    let mut out = Vec::new();
    let mut replacing = false;
    let mut replaced = false;
    for line in raw[..end].split_inclusive(|b| *b == b'\n') {
        if replacing && matches!(line[0], b' ' | b'\t') {
            continue;
        }
        replacing = line
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"Subject:"));
        if replacing {
            if replaced || title.len() > MAX_LINE {
                return Err(unsafe_message());
            }
            replaced = true;
            subject(&mut out, title);
        } else {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(&raw[end..]);
    Ok(out)
}

/// Older format-patch files can quote a mail header or a standalone "---"
/// verbatim. Only offer the alternative for plain UTF-8 mail with a known
/// patch boundary. Keep an actual indented diffstat out of the message.
pub(super) fn quoted_text<'a>(raw: &'a [u8], diff: &[u8]) -> Option<&'a str> {
    let end = header_end(raw).ok()?;
    let prefix = raw.get(end..)?.strip_suffix(diff)?;
    if prefix.len() > MAX_LINE || !diff.starts_with(b"diff --git ") {
        return None;
    }
    let headers = std::str::from_utf8(&raw[..end]).ok()?.to_ascii_lowercase();
    if headers.lines().any(|s| {
        s.strip_prefix("content-transfer-encoding:")
            .is_some_and(|v| !matches!(v.trim(), "7bit" | "8bit"))
            || (s.starts_with("content-type:") && !s.contains("text/plain"))
    }) {
        return None;
    }
    let mut note = std::str::from_utf8(prefix).ok()?.trim_end();
    if let Some((before, after)) = note.rsplit_once("---\n")
        && (before.is_empty() || before.ends_with('\n'))
        && after.lines().all(|s| s.is_empty() || s.starts_with(' '))
        && after.contains(" | ")
    {
        note = before.trim_end();
    }
    let header = note
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("From:"))
        || note
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("Subject:"));
    (header
        || note.starts_with("[PATCH]")
        || note.lines().any(|s| s == "---")
        || headers.contains("\nsubject: [patch] [patch]"))
    .then_some(note)
}

/// Let Git itself decode the outer author and title. Then carry the selected
/// text in the same representation as a protected export, without touching
/// any byte of the changes (including binary and CRLF data).
pub(super) fn quote(
    repo: &Checkout,
    raw: &[u8],
    note: &str,
    diff: &[u8],
    tmp: &Path,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, Message), String> {
    let headers = &raw[..header_end(raw)?];
    let doubled = headers
        .split(|b| *b == b'\n')
        .any(|s| s.starts_with(b"Subject: [PATCH] [PATCH]"));
    let mut mail = headers.to_vec();
    mail.extend_from_slice(diff);
    let (mut outer, _) = parse::mailinfo(repo, &mail, tmp, doubled, cancel)?;
    if doubled {
        outer.title = outer
            .title
            .strip_prefix("[PATCH] ")
            .ok_or_else(unsafe_message)?
            .to_owned();
    }
    let text = format!("{}\n\n{}", outer.title, note);
    if text.len() > MAX_LINE {
        return Err(unsafe_message());
    }
    mail.truncate(headers.len());
    subject(&mut mail, text.trim_end());
    mail.push(b'\n');
    mail.extend_from_slice(diff);
    let (check, delta) = parse::mailinfo(repo, &mail, tmp, true, cancel)?;
    if check.title != outer.title
        || check.author != outer.author
        || check.date != outer.date
        || check.body != note
        || delta != diff
    {
        return Err(unsafe_message());
    }
    Ok((mail, check))
}

// Git mailinfo -k preserves line breaks in decoded words. Fold on UTF-8
// boundaries, within the RFC 2047 limit of 75 characters per encoded word.
fn subject(out: &mut Vec<u8>, mut text: &str) {
    out.extend_from_slice(b"Subject:");
    while !text.is_empty() {
        let split = text.floor_char_boundary(text.len().min(42));
        out.extend_from_slice(b" =?UTF-8?B?");
        out.extend_from_slice(STANDARD.encode(&text[..split]).as_bytes());
        out.extend_from_slice(b"?=\n");
        text = &text[split..];
    }
}

fn in_body_header(first: &str) -> bool {
    first.starts_with("[PATCH]")
        || [
            "From:",
            "Date:",
            "Subject:",
            "Content-Type:",
            "Content-Transfer-Encoding:",
        ]
        .iter()
        .any(|key| {
            first
                .as_bytes()
                .get(..key.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(key.as_bytes()))
        })
}

pub(super) struct Original<'a> {
    author: &'a str,
    date: &'a str,
    title: &'a str,
    note: &'a str,
    literal: bool,
    separator: bool,
}

impl Original<'_> {
    pub(super) fn needs_keep(&self) -> bool {
        self.literal || self.separator
    }

    fn write<'a>(&self, out: &mut Vec<u8>, raw: &'a [u8]) -> Result<&'a [u8], String> {
        let head = header_end(raw)?;
        let body = &raw[head..];
        let diff = body
            .strip_prefix(self.note.as_bytes())
            .ok_or_else(unsafe_message)?
            .trim_ascii_start();
        if !diff.starts_with(b"diff --git ") {
            return Err(unsafe_message());
        }
        if self.literal || self.separator {
            // An in-body subject takes precedence over the readable outer
            // subject. Only carry the body there when mailinfo would split it.
            out.extend_from_slice(&raw[..head]);
            if self.separator {
                let text = format!("{}\n\n{}", self.title, self.note);
                if text.len() > MAX_LINE {
                    return Err(unsafe_message());
                }
                subject(out, &text);
                out.push(b'\n');
                out.extend_from_slice(diff);
            } else {
                subject(out, self.title);
                out.push(b'\n');
                out.extend_from_slice(body);
            }
        } else if in_body_header(self.note) {
            // End Git's in-body header block with the original date and
            // a blank line. A quoted From:/Subject: then stays readable text.
            out.extend_from_slice(&raw[..head]);
            writeln!(out, "Date: {}\n", self.date).map_err(err)?;
            out.extend_from_slice(body);
        } else {
            out.extend_from_slice(raw);
        }
        Ok(diff)
    }
}

/// Read the original messages in a single bounded Git process. The subject
/// produced by format-patch has already folded a multi-line first paragraph.
pub(super) fn originals(
    repo: &Checkout,
    newest: &[String],
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let mut log = repo.command();
    log.args([
        "log",
        "-z",
        "--no-walk=unsorted",
        "--no-show-signature",
        "--no-notes",
        "--no-decorate",
        "--no-color",
        "--encoding=UTF-8",
        "--format=%H%x00%an <%ae>%x00%aD%x00%B",
    ])
    .args(newest.iter().rev())
    .arg("--");
    read(log, None, MAX_BYTES, cancel)
}

pub(super) fn commits<'a>(newest: &[String], data: &'a [u8]) -> Result<Vec<Original<'a>>, String> {
    let mut parts = data.split(|c| *c == 0);
    let mut commits = Vec::with_capacity(newest.len());
    for id in newest.iter().rev() {
        if parts.next() != Some(id.as_bytes()) {
            return Err(invalid());
        }
        let mut field =
            || std::str::from_utf8(parts.next().ok_or_else(invalid)?).map_err(|_| unsafe_message());
        let author = field()?;
        let date = field()?;
        let message = field()?;
        let text = message.strip_suffix('\n').unwrap_or(message);
        let (title, note) = text.split_once("\n\n").unwrap_or((text, ""));
        // git am runs stripspace even with --keep. Reject text it would
        // silently change after the mailinfo preview.
        if text.is_empty()
            || text.starts_with('\n')
            || text.ends_with('\n')
            || text.contains("\n\n\n")
            || text.lines().any(|s| s.ends_with([' ', '\t']))
            || text.contains('\r')
            || title.len() > MAX_LINE
            || note.len() > 1024 * 1024
        {
            return Err(unsafe_message());
        }
        let literal = title.contains('\n')
            || title.starts_with(['[', ':', ' '])
            || title
                .get(..3)
                .is_some_and(|s| s.eq_ignore_ascii_case("Re:"))
            || title.contains("  ")
            || title.contains('\t');
        let separator = note.lines().any(|l| {
            l == "---"
                || l.starts_with("--- ")
                || l.starts_with("diff ")
                || l.starts_with("Index: ")
        });
        commits.push(Original {
            author,
            date,
            title,
            note,
            literal,
            separator,
        });
    }
    if parts.next() != Some(&b""[..]) || parts.next().is_some() {
        return Err(invalid());
    }
    Ok(commits)
}

pub(super) fn protect_export(
    repo: &Checkout,
    commits: &[Original<'_>],
    starts: &[usize],
    bytes: Vec<u8>,
    keep: bool,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    if !keep && !commits.iter().any(|c| in_body_header(c.note)) {
        return Ok(bytes);
    }
    let tmp = tempfile::tempdir().map_err(err)?;
    let mut result = Vec::with_capacity(bytes.len());
    for (original, bounds) in commits.iter().zip(starts.windows(2)) {
        let raw = &bytes[bounds[0]..bounds[1]];
        let start = result.len();
        let diff = original.write(&mut result, raw)?;
        if result.len() > MAX_BYTES {
            return Err(limit());
        }
        let protected = &result[start..];
        // Check the actual parser and patch bytes before offering a save.
        let (preview, delta) = parse::mailinfo(repo, protected, tmp.path(), keep, cancel)?;
        if preview.author != original.author
            || preview.date != original.date
            || preview.title != original.title
            || preview.body != original.note
            || delta != diff
        {
            return Err(unsafe_message());
        }
    }
    Ok(result)
}
