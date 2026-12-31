//! Display a Git patch without giving the displayed string authority over its bytes.
use crate::{diff_apply, project_files::TextEncoding};
use encoding_rs::GB18030;
use std::{
    borrow::Cow,
    ops::Deref,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EncodingInfo {
    pub old: TextEncoding,
    pub new: TextEncoding,
    pub mixed: bool,
    pub invalid: bool,
    pub limited: bool,
}

impl Default for EncodingInfo {
    fn default() -> Self {
        Self {
            old: TextEncoding::Utf8,
            new: TextEncoding::Utf8,
            mixed: false,
            invalid: false,
            limited: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffText {
    text: Arc<str>,
    // UTF-8 has an identity mapping. Keep the original only for converted or incomplete output.
    original: Option<Arc<[u8]>>,
    pub info: EncodingInfo,
    truncated: bool,
    full: bool,
    local: Option<(PathBuf, PathBuf)>,
    blocks: usize,
    versions: Option<std::ops::Range<usize>>,
}

impl Deref for DiffText {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl DiffText {
    pub(crate) fn new(raw: Arc<[u8]>, truncated: bool, full: bool) -> Self {
        let versions = if raw.starts_with(b"diff --git ") {
            let mut pos = 0;
            raw.split_inclusive(|b| *b == b'\n')
                .take(12)
                .find_map(|line| {
                    let start = pos;
                    pos += line.len();
                    (line.starts_with(b"index ") && line.len() <= 160).then_some(start..pos)
                })
        } else {
            None
        };
        let (view, info) = crate::diff_text::DiffEncoding::Auto.preview(&raw, truncated, full);
        let (text, original) = match view {
            Cow::Borrowed(s) => (Arc::from(s), None),
            Cow::Owned(s) => (Arc::from(s), Some(raw)),
        };
        Self {
            text,
            original,
            info,
            truncated,
            full,
            local: None,
            blocks: 0,
            versions,
        }
    }

    pub(crate) fn without_prefix(self, offset: usize) -> Self {
        Self::new(Arc::from(&self.raw()[offset..]), self.truncated, self.full)
    }
    pub(crate) fn enable_blocks(&mut self, local: Option<(&Path, &Path)>) {
        if self.truncated || self.info.invalid || self.info.limited {
            return;
        }
        self.blocks = diff_apply::parse_diff_blocks(self.raw()).len();
        if self.blocks > 0 {
            self.local = local.map(|(root, path)| (root.to_owned(), path.to_owned()));
        }
    }
    /// For display preferences only. Never authorizes writes or hunk mappings.
    pub fn same_versions(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
            || self
                .versions
                .as_ref()
                .zip(other.versions.as_ref())
                .is_some_and(|(a, b)| self.raw()[a.clone()] == other.raw()[b.clone()])
    }
    pub fn block_count(&self) -> usize {
        self.blocks
    }
    pub(crate) fn local_matches(&self, root: &Path, path: &Path) -> bool {
        self.blocks > 0
            && self
                .local
                .as_ref()
                .is_some_and(|(r, p)| r == root && p == path)
    }
    pub(crate) fn raw(&self) -> &[u8] {
        self.original.as_deref().unwrap_or(self.text.as_bytes())
    }
    pub fn retained_bytes(&self) -> usize {
        self.text.len() + self.original.as_ref().map_or(0, |v| v.len())
    }
    pub fn display(
        &self,
        encoding: Option<TextEncoding>,
        current: &dyn Fn() -> bool,
    ) -> Option<(Arc<str>, EncodingInfo)> {
        if !current() {
            return None;
        }
        if encoding.is_none() || (encoding == Some(TextEncoding::Utf8) && self.original.is_none()) {
            return Some((self.text.clone(), self.info));
        }
        let (text, info) = decode(self.raw(), self.truncated, self.full, encoding, current)?;
        Some((text.into(), info))
    }
}

// Observe changed lines separately from unchanged context. A GBK line
// visible only in full context must not reinterpret a UTF-8 insertion.
#[derive(Default)]
struct Probe {
    legacy: bool,
    utf8: bool,
    bom: bool,
}

impl Probe {
    fn observe(&mut self, bytes: &[u8], first: bool, partial: bool) {
        if first && bytes.starts_with(b"\xef\xbb\xbf") {
            self.bom = true;
        }
        if bytes.is_ascii() {
            return;
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => self.utf8 = true,
            Err(e) if partial && e.error_len().is_none() => {
                self.utf8 |= !bytes[..e.valid_up_to()].is_ascii();
            }
            Err(_) => self.legacy = true,
        }
    }
    fn detected(&self) -> Option<TextEncoding> {
        if self.bom {
            Some(TextEncoding::Utf8Bom)
        } else if self.legacy {
            Some(TextEncoding::Gb18030)
        } else if self.utf8 {
            Some(TextEncoding::Utf8)
        } else {
            None
        }
    }
    fn mixed(&self) -> bool {
        self.legacy && self.utf8 && !self.bom
    }
    fn for_line(
        &self,
        bytes: &[u8],
        fallback: TextEncoding,
        auto: bool,
        partial: bool,
    ) -> TextEncoding {
        if auto && self.mixed() {
            if partial
                && let Err(e) = std::str::from_utf8(bytes)
                && e.error_len().is_none()
            {
                return TextEncoding::Utf8;
            }
            return crate::project_files::detect_8bit_encoding(bytes);
        }
        fallback
    }
}

fn content(line: &[u8]) -> Option<(u8, &[u8])> {
    let (&kind, body) = line.split_first()?;
    matches!(kind, b' ' | b'+' | b'-').then_some((kind, body))
}

// Decode into a fixed scratch buffer, even for a single multi-megabyte line.
// Never allocate a String per bad byte or let escaping multiply the output bound.
struct Output<'a> {
    text: String,
    limit: usize,
    started: Instant,
    current: &'a dyn Fn() -> bool,
    scratch: [u8; 8192],
}

impl Output<'_> {
    fn append(
        &mut self,
        body: &[u8],
        encoding: TextEncoding,
        partial: bool,
        info: &mut EncodingInfo,
    ) -> Option<()> {
        use encoding_rs::DecoderResult;
        use std::fmt::Write;
        if body.is_ascii()
            && !body.contains(&0)
            && body.len() <= self.limit.saturating_sub(self.text.len())
        {
            self.text
                .push_str(std::str::from_utf8(body).expect("ascii"));
            return Some(());
        }
        let codec = if matches!(encoding, TextEncoding::Gbk | TextEncoding::Gb18030) {
            GB18030
        } else {
            encoding_rs::UTF_8
        };
        let mut decoder = codec.new_decoder_without_bom_handling();
        let buf = &mut self.scratch;
        let mut pos = 0;
        let mut count = 0usize;
        loop {
            // At the preview boundary let the decoder retain just an unfinished
            // character. Complete invalid sequences must still be escaped.
            let (result, n, written) =
                decoder.decode_to_utf8_without_replacement(&body[pos..], buf, !partial);
            pos += n;
            if self.text.len() + written > self.limit {
                info.limited = true;
                break;
            }
            let s = std::str::from_utf8(&buf[..written]).expect("decoder emits UTF-8");
            if s.contains('\0') {
                info.invalid = true;
                for part in s.split_inclusive('\0') {
                    self.text.push_str(part.trim_end_matches('\0'));
                    if part.ends_with('\0') {
                        self.text.push_str("\\x00");
                    }
                }
            } else {
                self.text.push_str(s);
            }
            match result {
                DecoderResult::InputEmpty => break,
                DecoderResult::OutputFull => {}
                DecoderResult::Malformed(len, after) => {
                    let end = pos - usize::from(after);
                    for b in &body[end - usize::from(len)..end] {
                        let _ = write!(self.text, "\\x{b:02X}");
                    }
                    info.invalid = true;
                }
            }
            count += 1;
            if count.is_multiple_of(256) || written > 4096 {
                if !(self.current)() {
                    return None;
                }
                if self.text.len() >= self.limit
                    || self.started.elapsed() > Duration::from_millis(100)
                {
                    info.limited = true;
                    break;
                }
            }
        }
        Some(())
    }
}

/// Expanded context is read from the blob. Borrow its ordinary UTF-8 lines
/// directly, with the same fallback as in compact diff context.
pub(crate) fn context_line(bytes: &[u8], manual: Option<TextEncoding>) -> Option<Cow<'_, str>> {
    if !bytes.contains(&0)
        && (bytes.is_ascii()
            || matches!(
                manual,
                None | Some(TextEncoding::Utf8 | TextEncoding::Utf8Bom)
            ))
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return Some(Cow::Borrowed(text));
    }
    let encoding = manual.unwrap_or(TextEncoding::Gb18030);
    let mut out = Output {
        text: String::new(),
        limit: 256 * 1024,
        started: Instant::now(),
        current: &|| true,
        scratch: [0; 8192],
    };
    let mut info = EncodingInfo::default();
    out.append(bytes, encoding, false, &mut info)?;
    (!info.limited).then_some(Cow::Owned(out.text))
}

pub(crate) fn decode(
    raw: &[u8],
    truncated: bool,
    full: bool,
    encoding: Option<TextEncoding>,
    current: &dyn Fn() -> bool,
) -> Option<(String, EncodingInfo)> {
    let start = Instant::now();
    let mut info = EncodingInfo::default();

    let limit = if full { 8 * 1024 * 1024 } else { 1024 * 1024 };
    let mut out = Output {
        text: String::with_capacity(raw.len().min(limit)),
        limit,
        started: start,
        current,
        scratch: [0; 8192],
    };
    let mut input = raw;
    let mut lines = 0;
    let mut checked = 0;
    'files: while !input.is_empty() {
        let (mut old, mut new, mut context) =
            (Probe::default(), Probe::default(), Probe::default());
        let mut size = 0;
        let mut in_hunk = false;
        let (mut first_old, mut first_new) = (false, false);
        for line in input.split_inclusive(|b| *b == b'\n') {
            if size != 0 && line.starts_with(b"diff ") {
                break;
            }
            size += line.len();
            lines += 1;
            checked += line.len();
            if checked >= 32768 || lines == 1 {
                checked = 0;
                if !current() {
                    return None;
                }
                if start.elapsed() > Duration::from_millis(100) {
                    info.limited = true;
                    break 'files;
                }
            }
            if lines > 120_000 {
                info.limited = true;
                break 'files;
            }
            let partial = truncated && !line.ends_with(b"\n");
            if line.starts_with(b"@@ ") || line.starts_with(b"@@@") {
                in_hunk = true;
                context.observe(line, false, partial);
                let mut spans = line.split(|b| *b == b' ').skip(1);
                first_old = matches!(spans.next(), Some(b"-1")) || line.starts_with(b"@@ -1,");
                first_new = spans
                    .next()
                    .is_some_and(|s| s == b"+1" || s.starts_with(b"+1,"));
            } else if in_hunk && let Some((kind, body)) = content(line) {
                match kind {
                    b'-' => old.observe(body, first_old, partial),
                    b'+' => new.observe(body, first_new, partial),
                    _ => context.observe(body, first_old || first_new, partial),
                }
                if kind != b'+' {
                    first_old = false;
                }
                if kind != b'-' {
                    first_new = false;
                }
            }
        }
        let auto = encoding.is_none();
        let fallback = encoding
            .or_else(|| context.detected())
            .or_else(|| old.detected())
            .or_else(|| new.detected())
            .unwrap_or(TextEncoding::Utf8);
        info.old = encoding.or_else(|| old.detected()).unwrap_or(fallback);
        info.new = encoding.or_else(|| new.detected()).unwrap_or(fallback);
        info.mixed |= auto
            && (context.mixed()
                || old.mixed()
                || new.mixed()
                || (context.detected().is_some() && info.old != fallback && info.new != fallback));
        in_hunk = false;
        for line in input[..size].split_inclusive(|b| *b == b'\n') {
            checked += line.len();
            if checked >= 32768 {
                checked = 0;
                if !current() {
                    return None;
                }
                if start.elapsed() > Duration::from_millis(100) {
                    info.limited = true;
                    break 'files;
                }
            }
            let partial = truncated && !line.ends_with(b"\n");
            if line.starts_with(b"@@ ") || line.starts_with(b"@@@") {
                in_hunk = true;
                out.append(
                    line,
                    context.for_line(line, fallback, auto, partial),
                    partial,
                    &mut info,
                )?;
            } else if in_hunk && let Some((kind, body)) = content(line) {
                out.text.push(kind as char);
                let side = match kind {
                    b'-' => old.for_line(body, info.old, auto, partial),
                    b'+' => new.for_line(body, info.new, auto, partial),
                    _ => context.for_line(body, fallback, auto, partial),
                };
                out.append(body, side, partial, &mut info)?;
            } else {
                out.append(line, TextEncoding::Utf8, partial, &mut info)?;
            }
            if info.limited || out.text.len() > limit {
                info.limited = true;
                break 'files;
            }
        }
        input = &input[size..];
    }
    let mut out = out.text;
    if info.limited {
        let end = out.floor_char_boundary(out.len().min(limit));
        out.truncate(end);
        out.push('\n');
        out.push_str(crate::tr!(DIFF_DECODE_LIMIT));
    } else if truncated {
        out.extend(diff_apply::truncation_notice(full));
    }
    Some((out, info))
}

impl From<String> for DiffText {
    fn from(text: String) -> Self {
        Self::new(text.into_bytes().into(), false, false)
    }
}

impl std::fmt::Display for DiffText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}

impl From<&str> for DiffText {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn legacy(s: &str) -> Vec<u8> {
        GB18030.encode(s).0.into_owned()
    }
    fn patch(old: &[u8], new: &[u8]) -> Vec<u8> {
        [
            b"diff --git a/a b/a\n@@ -1 +1 @@\n-".as_slice(),
            old,
            b"\n+",
            new,
            b"\n",
        ]
        .concat()
    }
    #[test]
    fn sides_files_and_header_suffix_are_independent() {
        let mut raw = patch(&legacy("旧注释"), "新注释".as_bytes());
        let d = DiffText::new(raw.clone().into(), false, false);
        assert_eq!(d.info.old, TextEncoding::Gb18030);
        assert_eq!(d.info.new, TextEncoding::Utf8);
        assert!(d.contains("-旧注释\n+新注释"));
        assert_eq!(d.raw(), raw);
        raw.extend(legacy(
            "diff --git a/b b/b\n@@ -1 +1 @@ 中文函数\n-中文\n+测试😀\n",
        ));
        let multi = DiffText::new(raw.into(), false, false);
        assert!(multi.contains("-旧注释\n+新注释"));
        assert!(multi.contains("@@ 中文函数\n-中文\n+测试😀"));
    }

    #[test]
    fn ambiguous_bytes_can_be_reinterpreted_without_changing_the_snapshot() {
        let raw = patch(b"// license", b"// \xc2\xa9");
        let d = DiffText::new(raw.clone().into(), false, false);
        assert!(d.contains("©"));
        for encoding in [TextEncoding::Gbk, TextEncoding::Gb18030] {
            let (text, info) = d.display(Some(encoding), &|| true).unwrap();
            assert!(text.contains("漏"));
            assert!(!info.invalid);
        }
        assert!(d.display(None, &|| true).unwrap().0.contains("©"));
        assert_eq!(d.raw(), raw);
        assert!(d.display(Some(TextEncoding::Gbk), &|| false).is_none());
    }

    #[test]
    fn invalid_sequences_are_visible_and_literal_replacement_characters_are_valid() {
        let mut d = DiffText::new(patch(b"ok", b"x\xffz").into(), false, false);
        d.enable_blocks(None);
        assert!(d.info.invalid && d.contains("x\\xFFz"));
        assert_eq!(d.block_count(), 0);
        let valid = DiffText::new(patch("�".as_bytes(), b"x").into(), false, false);
        assert!(!valid.info.invalid);
        let d = DiffText::new(patch(b"x", b"ok\0bad").into(), false, false);
        assert!(d.info.invalid && d.contains("\\x00"));
        let d = DiffText::new(patch(b"x", &legacy("😀中")).into(), false, false);
        assert!(
            d.display(Some(TextEncoding::Utf8), &|| true)
                .unwrap()
                .1
                .invalid
        );
        assert!(!d.info.invalid);
    }

    #[test]
    fn legacy_function_context_can_be_the_only_non_ascii_content() {
        let raw =
            legacy("diff --git a/a b/a\n@@ -5 +5 @@ void compute() { // 中文注释\n-old\n+new\n");
        let mut d = DiffText::new(raw.clone().into(), false, false);
        d.enable_blocks(None);
        assert!(d.contains("// 中文注释\n-old\n+new\n"));
        assert!(!d.info.invalid);
        assert_eq!(d.block_count(), 1);
        assert_eq!(d.raw(), raw);
    }

    #[test]
    fn truncated_legacy_line_keeps_all_complete_characters_and_stays_read_only() {
        let prefix = legacy("diff --git a/a b/a\n@@ -1 +1 @@\n-old\n+中文注释");
        let suffix = legacy("😀");
        for n in 0..=suffix.len() {
            let raw = [&prefix[..], &suffix[..n]].concat();
            let mut d = DiffText::new(raw.clone().into(), true, false);
            d.enable_blocks(None);
            let expected = if n == suffix.len() {
                "+中文注释😀"
            } else {
                "+中文注释"
            };
            assert_eq!(d.lines().nth(3), Some(expected));
            assert!(!d.info.invalid);
            assert_eq!(d.block_count(), 0);
            assert_eq!(d.raw(), raw);
            let (manual, info) = d.display(Some(TextEncoding::Gbk), &|| true).unwrap();
            assert_eq!(manual.lines().nth(3), Some(expected));
            assert!(!info.invalid);
        }
        let bad = [&prefix[..], b"\xff"].concat();
        let d = DiffText::new(bad.into(), true, false);
        assert!(d.info.invalid && d.contains("+中文注释\\xFF"));
    }

    #[test]
    fn preview_cuts_and_hostile_lines_do_not_create_writable_blocks() {
        let mut raw = patch("字".as_bytes(), "测试".as_bytes());
        raw.extend(b" \xe4\xb8");
        let mut d = DiffText::new(raw.into(), true, false);
        d.enable_blocks(None);
        assert!(!d.info.invalid && d.contains("+测试"));
        assert_eq!(d.info.old, TextEncoding::Utf8);
        assert_eq!(d.block_count(), 0);
        let mut d = DiffText::new(patch(b"x", &vec![0xff; 500_000]).into(), false, false);
        d.enable_blocks(None);
        assert!(d.info.limited && d.len() <= 1024 * 1024 + 256);
        assert_eq!(d.block_count(), 0);
    }
}
