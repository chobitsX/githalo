//! Byte-preserving single diff-block parsing and application engine.
//!
//! Used by:
//! - "Compare with Local" / "Compare Before with Local" diff tabs (`»` accept left block into local file)
//! - Commit workspace diff (`»` revert unstaged block in local file / unstage staged block in index;
//!   `«` stage unstaged block into index)

use crate::tr;
use crate::tr_format;
use std::{
    fs, io,
    path::{Component, Path},
};

/// A trailer is outside the patch, without a diff prefix. Keep this marker out
/// of the translation so changing a message cannot make a partial patch writable.
const TRUNCATED_LINE: &str = "… ";

pub(crate) fn truncation_notice(full_context: bool) -> [&'static str; 4] {
    let description = if full_context {
        tr!(DIFF_FULL_PREVIEW_TRUNCATED)
    } else {
        tr!(DIFF_PREVIEW_TRUNCATED)
    };
    ["\n", TRUNCATED_LINE, description, " …"]
}

/// Semantic kind of a contiguous changed block inside a unified diff.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiffBlockKind {
    Modified,
    Added,
    Removed,
}

/// A change block borrows Git's payload (including each line's actual ending).
/// These slices never point into a decoded, tab-expanded or clipped UI row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffBlockPatch<'a> {
    pub index: usize,
    pub kind: DiffBlockKind,
    pub old_offset: usize,
    pub new_offset: usize,
    pub old_lines: Vec<&'a [u8]>,
    pub new_lines: Vec<&'a [u8]>,
}

#[derive(Debug)]
pub struct ApplyBlockOutcome {
    pub previous_bytes: Option<Vec<u8>>,
    pub new_bytes_len: usize,
    written: crate::project_files::FileVersion,
    path: std::path::PathBuf,
}

pub fn is_diff_applicable(raw_diff: impl AsRef<[u8]>) -> bool {
    !parse_diff_blocks(raw_diff.as_ref()).is_empty()
}

pub fn parse_diff_blocks(raw: &[u8]) -> Vec<DiffBlockPatch<'_>> {
    parse_blocks(raw).unwrap_or_default()
}

fn parse_blocks(raw: &[u8]) -> Option<Vec<DiffBlockPatch<'_>>> {
    if raw.contains(&0) {
        return None;
    }
    let mut blocks: Vec<DiffBlockPatch<'_>> = Vec::new();
    let mut files = 0;
    let mut active = false;
    let (mut old, mut new) = (0usize, 0usize);
    let (mut left, mut right) = (0usize, 0usize);
    let mut previous = None;
    for (n, line) in raw.split_inclusive(|b| *b == b'\n').enumerate() {
        if n >= 120_000 {
            return None;
        }
        if line.starts_with(b"@@ ") {
            if left != 0 || right != 0 {
                return None;
            }
            // Only the ASCII ranges belong to the header grammar. The suffix may be GBK.
            let end = line.windows(3).position(|w| w == b" @@")?;
            let (a, b, l, r) = parse_hunk_header(std::str::from_utf8(&line[..end]).ok()?)?;
            old = a.checked_sub(usize::from(l != 0))?;
            new = b.checked_sub(usize::from(r != 0))?;
            (left, right) = (l, r);
            active = true;
            previous = None;
            continue;
        }
        if !active {
            if line.starts_with(b"diff --git ") {
                files += 1;
            }
            if files > 1
                || [
                    b"Binary files ".as_slice(),
                    b"GIT binary patch",
                    b"Subproject commit ",
                    b"diff --cc ",
                    b"diff --combined ",
                    b"new file mode 120000",
                    b"deleted file mode 120000",
                ]
                .iter()
                .any(|p| line.starts_with(p))
                || line.starts_with(b"index ")
                    && (line.ends_with(b" 160000\n") || line.ends_with(b" 120000\n"))
            {
                return None;
            }
            continue;
        }
        let (&kind, body) = line.split_first()?;
        if kind == b'\\' {
            let marker = previous.take()?;
            if marker != b' ' {
                let block = blocks.last_mut()?;
                let tail = if marker == b'-' {
                    block.old_lines.last_mut()?
                } else {
                    block.new_lines.last_mut()?
                };
                *tail = tail.strip_suffix(b"\n")?;
            }
            // A missing newline does not split a modified block.
            previous = Some(marker);
            continue;
        }
        if kind == b' ' || line == b"\n" {
            left = left.checked_sub(1)?;
            right = right.checked_sub(1)?;
            old = old.checked_add(1)?;
            new = new.checked_add(1)?;
            previous = Some(b' ');
            continue;
        }
        if !matches!(kind, b'-' | b'+') {
            return None;
        }
        if !matches!(previous, Some(b'-' | b'+')) {
            blocks.push(DiffBlockPatch {
                index: blocks.len(),
                kind: DiffBlockKind::Removed,
                old_offset: old,
                new_offset: new,
                old_lines: Vec::new(),
                new_lines: Vec::new(),
            });
        }
        let block = blocks.last_mut()?;
        if kind == b'-' {
            left = left.checked_sub(1)?;
            old = old.checked_add(1)?;
            block.old_lines.push(body);
        } else {
            right = right.checked_sub(1)?;
            new = new.checked_add(1)?;
            block.new_lines.push(body);
        }
        block.kind = match (block.old_lines.is_empty(), block.new_lines.is_empty()) {
            (false, false) => DiffBlockKind::Modified,
            (true, _) => DiffBlockKind::Added,
            _ => DiffBlockKind::Removed,
        };
        previous = Some(kind);
    }
    (left == 0 && right == 0).then_some(blocks)
}

pub fn apply_diff_block_to_bytes(
    right: &[u8],
    raw: &[u8],
    index: usize,
    append: bool,
) -> Result<Vec<u8>, String> {
    apply(right, raw, index, false, append)
}

pub fn apply_diff_block_to_left_bytes(
    left: &[u8],
    raw: &[u8],
    index: usize,
) -> Result<Vec<u8>, String> {
    apply(left, raw, index, true, false)
}

fn apply(
    base: &[u8],
    raw: &[u8],
    index: usize,
    stage: bool,
    append: bool,
) -> Result<Vec<u8>, String> {
    let stale = || {
        if stage {
            tr!(DIFF_APPLY_STAGED_CONTENT_CHANGED_REFRESH_DIFF_TRY_AGAIN).to_owned()
        } else {
            tr!(DIFF_APPLY_TARGET_FILE_CHANGED_REFRESH_DIFF_BEFORE_APPLYING).to_owned()
        }
    };
    if base.contains(&0) {
        return Err(tr!(DIFF_APPLY_DIFF_TOO_LARGE_BINARY_OR_DOES_NOT).into());
    }
    let blocks = parse_diff_blocks(raw);
    let block = blocks
        .get(index)
        .ok_or_else(|| tr!(DIFF_APPLY_SELECTED_HUNK_OUT_DATE_REFRESH_TRY_AGAIN).to_owned())?;
    let (start, before, after) = if stage {
        (block.old_offset, &block.old_lines, &block.new_lines)
    } else {
        (block.new_offset, &block.new_lines, &block.old_lines)
    };
    let append = append && block.kind == DiffBlockKind::Modified;
    // Walk once without allocating an index proportional to the size of the file.
    let mut lines = base.split_inclusive(|b| *b == b'\n');
    let mut offset = 0;
    for _ in 0..start {
        offset += lines.next().ok_or_else(stale)?.len();
    }
    let mut end = offset;
    for &expected in before {
        let actual = lines.next().ok_or_else(stale)?;
        if actual != expected {
            return Err(stale());
        }
        end += actual.len();
    }
    let mut out = Vec::with_capacity(base.len());
    out.extend_from_slice(&base[..if append { end } else { offset }]);
    if !after.is_empty() && !out.is_empty() && !out.ends_with(b"\n") {
        if !append {
            return Err(stale());
        }
        let mut endings = base
            .split_inclusive(|b| *b == b'\n')
            .filter(|s| s.ends_with(b"\n"))
            .map(|s| s.ends_with(b"\r\n"));
        let crlf = endings.next().unwrap_or(false);
        if endings.any(|e| e != crlf) {
            return Err(stale());
        }
        out.extend_from_slice(if crlf { b"\r\n" } else { b"\n" });
    }
    for line in after {
        out.extend_from_slice(line);
    }
    if end < base.len() && !out.is_empty() && !out.ends_with(b"\n") {
        return Err(stale());
    }
    out.extend_from_slice(&base[end..]);
    Ok(out)
}

fn changed() -> String {
    tr!(DIFF_APPLY_TARGET_FILE_CHANGED_REFRESH_DIFF_BEFORE_APPLYING).into()
}

const MAX_LOCAL_BYTES: usize = 32 * 1024 * 1024;
fn read_target(full: &Path) -> Result<Option<Vec<u8>>, String> {
    use std::io::Read;
    match fs::File::open(full) {
        Ok(f) => {
            let meta = f.metadata().map_err(|_| changed())?;
            if !meta.is_file() || meta.len() > MAX_LOCAL_BYTES as u64 {
                return Err(tr!(DIFF_APPLY_DIFF_TOO_LARGE_BINARY_OR_DOES_NOT).into());
            }
            let mut data = Vec::new();
            f.take(MAX_LOCAL_BYTES as u64 + 1)
                .read_to_end(&mut data)
                .map_err(|_| changed())?;
            if data.len() as u64 != meta.len() {
                return Err(changed());
            }
            Ok(Some(data))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(tr_format!(
            DiffApplyFailedReadLocalFile,
            relative_path = full.display(),
            err = e
        )),
    }
}

// A pure insertion has no preimage lines. Verify the entire destination blob even
// for those blocks. Git may have compared a filtered/transcoded representation.
fn verify_local<'a>(
    root: &Path,
    path: &Path,
    raw: &[u8],
    base: Option<&'a [u8]>,
) -> Result<std::borrow::Cow<'a, [u8]>, String> {
    use crate::git::{read_command, read_process::read_bounded};
    use std::borrow::Cow;
    let index = raw
        .split(|b| *b == b'\n')
        .find_map(|line| line.strip_prefix(b"index "))
        .ok_or_else(changed)?;
    let right = index
        .split(|b| *b == b'.')
        .nth(2)
        .and_then(|s| s.split(|b| *b == b' ').next())
        .filter(|s| crate::git::is_oid(s))
        .ok_or_else(changed)?;
    let start = std::time::Instant::now();
    let live = || start.elapsed() < std::time::Duration::from_secs(5);
    let mut attrs = read_command(root);
    attrs
        .args([
            "check-attr",
            "-z",
            "filter",
            "working-tree-encoding",
            "ident",
            "eol",
            "--",
        ])
        .arg(path);
    let values = read_bounded(attrs, None, 64 * 1024, &live).ok_or_else(changed)?;
    let mut values = values.split(|b| *b == 0).skip(2).step_by(3);
    if !(0..4).all(|_| matches!(values.next(), Some(b"unspecified" | b"unset"))) {
        return Err(tr!(DIFF_APPLY_TRANSFORMED).into());
    }
    let Some(bytes) = base else {
        return if right.iter().all(|b| *b == b'0') {
            Ok(Cow::Borrowed(&[]))
        } else {
            Err(changed())
        };
    };
    let matches = |data: &[u8]| -> Result<bool, String> {
        let mut cmd = read_command(root);
        cmd.args(["hash-object", "--no-filters", "--stdin"]);
        let oid = read_bounded(cmd, Some(data), 128, &live).ok_or_else(changed)?;
        Ok(oid.trim_ascii() == right)
    };
    if matches(bytes)? {
        return Ok(Cow::Borrowed(bytes));
    }

    // With core.autocrlf Git can present LF while the entire disk file uses
    // CRLF. Only accept that mapping if it is unambiguous AND the complete
    // normalized blob matches Git's advertised right side. Never guess per line.
    if !bytes.contains(&b'\r') || raw.contains(&b'\r') {
        return Err(changed());
    }
    let mut lf = Vec::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        if let Some(body) = line.strip_suffix(b"\r\n") {
            if body.contains(&b'\r') {
                return Err(changed());
            }
            lf.extend_from_slice(body);
            lf.push(b'\n');
        } else if line.contains(&b'\n') || line.contains(&b'\r') {
            return Err(changed());
        } else {
            lf.extend_from_slice(line);
        }
    }
    if !matches(&lf)? {
        return Err(changed());
    }
    Ok(Cow::Owned(lf))
}

// Prepare the complete replacement beside the destination. A failed write or
// stale preimage must never truncate a file, including when undoing a block.
fn replace(root: &Path, path: &Path, before: Option<&[u8]>, after: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let full = resolve_safe_local_target(root, path)?;
    let parent = full.parent().ok_or_else(changed)?;
    if before.is_none() {
        fs::create_dir_all(parent).map_err(|e| {
            tr_format!(
                DiffApplyFailedCreateDestinationDirectory,
                parent = parent.display(),
                err = e
            )
        })?;
    }
    let fail = |err| {
        tr_format!(
            DiffApplyFailedWriteLocalFile,
            relative_path = path.display(),
            err
        )
    };
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(fail)?;
    tmp.write_all(after).map_err(fail)?;
    if before.is_some() {
        let meta = fs::symlink_metadata(&full).map_err(fail)?;
        if !meta.is_file() || meta.permissions().readonly() {
            return Err(changed());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Err(changed());
            }
        }
        tmp.as_file()
            .set_permissions(meta.permissions())
            .map_err(fail)?;
    }
    if full != resolve_safe_local_target(root, path)? || read_target(&full)?.as_deref() != before {
        return Err(changed());
    }
    if before.is_some() {
        tmp.persist(full).map_err(|e| fail(e.error))?;
    } else {
        tmp.persist_noclobber(full).map_err(|e| fail(e.error))?;
    }
    Ok(())
}

pub fn apply_diff_block_to_local_file(
    worktree_root: &Path,
    relative_path: &Path,
    diff: &crate::diff_encoding::DiffText,
    block_index: usize,
    append: bool,
) -> Result<ApplyBlockOutcome, String> {
    validate_worktree_relative_path(relative_path)?;
    if !diff.local_matches(worktree_root, relative_path) || block_index >= diff.block_count() {
        return Err(changed());
    }
    let full = resolve_safe_local_target(worktree_root, relative_path)?;
    let previous_bytes = read_target(&full)?;
    let verified = verify_local(
        worktree_root,
        relative_path,
        diff.raw(),
        previous_bytes.as_deref(),
    )?;
    let mut updated = apply_diff_block_to_bytes(&verified, diff.raw(), block_index, append)?;
    if matches!(verified, std::borrow::Cow::Owned(_)) {
        let mut disk = Vec::with_capacity(updated.len());
        for line in updated.split_inclusive(|b| *b == b'\n') {
            if let Some(body) = line.strip_suffix(b"\n") {
                disk.extend_from_slice(body);
                disk.extend_from_slice(b"\r\n");
            } else {
                disk.extend_from_slice(line);
            }
            if disk.len() > MAX_LOCAL_BYTES {
                return Err(changed());
            }
        }
        updated = disk;
    }
    if updated.len() > MAX_LOCAL_BYTES {
        return Err(tr!(DIFF_APPLY_DIFF_TOO_LARGE_BINARY_OR_DOES_NOT).into());
    }
    replace(
        worktree_root,
        relative_path,
        previous_bytes.as_deref(),
        &updated,
    )?;
    Ok(ApplyBlockOutcome {
        previous_bytes,
        new_bytes_len: updated.len(),
        written: crate::project_files::FileVersion::of(&updated),
        path: full,
    })
}

pub fn restore_local_file_bytes(
    root: &Path,
    path: &Path,
    undo: &ApplyBlockOutcome,
) -> Result<(), String> {
    validate_worktree_relative_path(path)?;
    let full = resolve_safe_local_target(root, path)?;
    if full != undo.path {
        return Err(changed());
    }
    let current = read_target(&full)?.ok_or_else(changed)?;
    if crate::project_files::FileVersion::of(&current) != undo.written {
        return Err(changed());
    }
    match &undo.previous_bytes {
        Some(bytes) => replace(root, path, Some(&current), bytes),
        None => fs::remove_file(&full).map_err(|err| {
            tr_format!(
                DiffApplyFailedDeleteNewlyCreatedLocalFile,
                relative_path = path.display(),
                err
            )
        }),
    }
}

fn validate_worktree_relative_path(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(tr!(COMMON_FILE_PATH_CANNOT_BE_EMPTY).into());
    }
    let mut first = true;
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                if first && part == ".git" {
                    return Err(tr!(DIFF_APPLY_CANNOT_MODIFY_FILES_INSIDE_GIT).into());
                }
                first = false;
            }
            _ => {
                return Err(tr!(DIFF_APPLY_PATH_MUST_BE_INSIDE_CURRENT_REPOSITORY_WORKTREE).into());
            }
        }
    }
    Ok(())
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize, usize, usize)> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "@@" {
        return None;
    }
    let (old_start, old_len) = parse_hunk_span(parts.next()?.strip_prefix('-')?)?;
    let (new_start, new_len) = parse_hunk_span(parts.next()?.strip_prefix('+')?)?;
    Some((old_start, new_start, old_len, new_len))
}

fn parse_hunk_span(span: &str) -> Option<(usize, usize)> {
    match span.split_once(',') {
        Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
        None => Some((span.parse().ok()?, 1)),
    }
}

fn resolve_safe_local_target(
    worktree_root: &Path,
    relative_path: &Path,
) -> Result<std::path::PathBuf, String> {
    let root_real = fs::canonicalize(worktree_root)
        .map_err(|err| tr_format!(DiffApplyFailedResolveWorktreeRoot, err))?;
    let mut cur = root_real.clone();
    for component in relative_path.components() {
        let Component::Normal(part) = component else {
            return Err(tr!(DIFF_APPLY_PATH_MUST_BE_INSIDE_CURRENT_REPOSITORY_WORKTREE).into());
        };
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(tr!(DIFF_APPLY_CANNOT_APPLY_HUNK_OR_THROUGH_SYMBOLIC_LINK).into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(_) => return Err(changed()),
        }
    }
    Ok(root_real.join(relative_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_apply_modified_added_removed_blocks_preserves_tabs_utf8_and_crlf() {
        let diff = concat!(
            "diff --git a/demo.js b/demo.js\n",
            "--- a/demo.js\n",
            "+++ b/demo.js\n",
            "@@ -1,6 +1,7 @@\n",
            " const header = 1;\n",
            "-\tconst oldVal = '中文旧值';\n",
            "+\tconst newVal = '中文新值';\n",
            " const middle = 2;\n",
            "+const extraA = 3;\n",
            "+const extraB = 4;\n",
            " const tail = 5;\n",
            "-const deletedLine = 6;\n",
            " const end = 7;\n",
        );

        let blocks = parse_diff_blocks(diff.as_bytes());
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
        assert_eq!(blocks[0].old_offset, 1);
        assert_eq!(blocks[0].new_offset, 1);
        assert_eq!(
            blocks[0].old_lines,
            vec!["\tconst oldVal = '中文旧值';\n".as_bytes()]
        );
        assert_eq!(blocks[1].kind, DiffBlockKind::Added);
        assert_eq!(blocks[1].new_offset, 3);
        assert_eq!(blocks[2].kind, DiffBlockKind::Removed);
        assert_eq!(blocks[2].new_offset, 6);

        // Right-hand local file with CRLF line endings
        let right = concat!(
            "const header = 1;\r\n",
            "\tconst newVal = '中文新值';\r\n",
            "const middle = 2;\r\n",
            "const extraA = 3;\r\n",
            "const extraB = 4;\r\n",
            "const tail = 5;\r\n",
            "const end = 7;\r\n",
        );

        // A CRLF file produces raw CRLF payloads in a byte-preserving patch.
        let crlf_patch = diff.replace('\n', "\r\n");
        let crlf_patch = crlf_patch.as_bytes();
        // 1. Apply Modified block (replace)
        let after_mod = apply_diff_block_to_bytes(right.as_bytes(), crlf_patch, 0, false).unwrap();
        assert_eq!(
            String::from_utf8(after_mod).unwrap(),
            concat!(
                "const header = 1;\r\n",
                "\tconst oldVal = '中文旧值';\r\n",
                "const middle = 2;\r\n",
                "const extraA = 3;\r\n",
                "const extraB = 4;\r\n",
                "const tail = 5;\r\n",
                "const end = 7;\r\n",
            )
        );

        // 2. Apply Modified block with append = true
        let after_append =
            apply_diff_block_to_bytes(right.as_bytes(), crlf_patch, 0, true).unwrap();
        assert_eq!(
            String::from_utf8(after_append).unwrap(),
            concat!(
                "const header = 1;\r\n",
                "\tconst newVal = '中文新值';\r\n",
                "\tconst oldVal = '中文旧值';\r\n",
                "const middle = 2;\r\n",
                "const extraA = 3;\r\n",
                "const extraB = 4;\r\n",
                "const tail = 5;\r\n",
                "const end = 7;\r\n",
            )
        );

        // 3. Apply Added block (removes right-side extra lines)
        let after_del_added =
            apply_diff_block_to_bytes(right.as_bytes(), crlf_patch, 1, false).unwrap();
        assert_eq!(
            String::from_utf8(after_del_added).unwrap(),
            concat!(
                "const header = 1;\r\n",
                "\tconst newVal = '中文新值';\r\n",
                "const middle = 2;\r\n",
                "const tail = 5;\r\n",
                "const end = 7;\r\n",
            )
        );

        // 4. Apply Removed block (re-inserts deleted line)
        let after_restore_rem =
            apply_diff_block_to_bytes(right.as_bytes(), crlf_patch, 2, false).unwrap();
        assert_eq!(
            String::from_utf8(after_restore_rem).unwrap(),
            concat!(
                "const header = 1;\r\n",
                "\tconst newVal = '中文新值';\r\n",
                "const middle = 2;\r\n",
                "const extraA = 3;\r\n",
                "const extraB = 4;\r\n",
                "const tail = 5;\r\n",
                "const deletedLine = 6;\r\n",
                "const end = 7;\r\n",
            )
        );

        // 5. Left-direction apply (stage only block 1 into old/left content)
        let left = concat!(
            "const header = 1;\n",
            "\tconst oldVal = '中文旧值';\n",
            "const middle = 2;\n",
            "const tail = 5;\n",
            "const deletedLine = 6;\n",
            "const end = 7;\n",
        );
        let after_stage_block1 =
            apply_diff_block_to_left_bytes(left.as_bytes(), diff.as_bytes(), 1).unwrap();
        assert_eq!(
            String::from_utf8(after_stage_block1).unwrap(),
            concat!(
                "const header = 1;\n",
                "\tconst oldVal = '中文旧值';\n",
                "const middle = 2;\n",
                "const extraA = 3;\n",
                "const extraB = 4;\n",
                "const tail = 5;\n",
                "const deletedLine = 6;\n",
                "const end = 7;\n",
            )
        );
    }

    #[test]
    fn no_newline_at_eof_stays_single_modified_block_and_preserves_trailing_eol() {
        let diff = concat!(
            "diff --git a/single.txt b/single.txt\n",
            "--- a/single.txt\n",
            "+++ b/single.txt\n",
            "@@ -1 +1 @@\n",
            "-old line\n",
            "\\ No newline at end of file\n",
            "+new line\n",
            "\\ No newline at end of file\n",
        );
        let blocks = parse_diff_blocks(diff.as_bytes());
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
        assert!(!blocks[0].old_lines[0].ends_with(b"\n"));
        assert!(!blocks[0].new_lines[0].ends_with(b"\n"));

        let updated = apply_diff_block_to_bytes(b"new line", diff.as_bytes(), 0, false).unwrap();
        assert_eq!(updated, b"old line");

        let staged = apply_diff_block_to_left_bytes(b"old line", diff.as_bytes(), 0).unwrap();
        assert_eq!(staged, b"new line");
    }

    #[test]
    fn incomplete_hunks_and_duplicate_headers_never_become_writable() {
        for raw in [
            "@@ -1 +1,2 @@\n-old\n+new\n",
            "@@ -1 +1 @@\n-old\n+new\n+extra\n",
            "@@ -1 +1 @@\n-old\n@@ -5 +5 @@\n-x\n+y\n",
            "diff --git a/a b/a\n@@ -1 +1 @@\n-old\n+new\ndiff --git a/b b/b\n",
        ] {
            assert!(parse_diff_blocks(raw.as_bytes()).is_empty());
            assert!(apply_diff_block_to_bytes(b"new\n", raw.as_bytes(), 0, false).is_err());
        }
    }

    #[test]
    fn rejects_stale_content_and_truncated_or_binary_diffs() {
        let diff = concat!(
            "diff --git a/a.txt b/a.txt\n",
            "--- a/a.txt\n",
            "+++ b/a.txt\n",
            "@@ -1,2 +1,2 @@\n",
            " keep\n",
            "-old\n",
            "+new\n",
        );
        let err =
            apply_diff_block_to_bytes(b"keep\nmutated externally\n", diff.as_bytes(), 0, false)
                .expect_err("must reject stale content");
        assert!(err.contains("changed"));

        let truncated = format!("{diff}\n… 差异较大，仅预览前 512 KiB …");
        assert!(!is_diff_applicable(&truncated));
        let truncated_full = format!("{diff}\n… 差异较大，仅预览前 4 MiB …");
        assert!(!is_diff_applicable(&truncated_full));
        let truncated_en = format!("{diff}\n… Large diff. Showing only the first 4 MiB …");
        assert!(!is_diff_applicable(&truncated_en));
        for full in [false, true] {
            let mut rendered = diff.to_owned();
            rendered.extend(truncation_notice(full));
            assert!(!is_diff_applicable(&rendered));
        }
        let literal = diff.replace("+new", "+… 差异较大，仅预览前 512 KiB …");
        assert!(is_diff_applicable(&literal));
        assert!(!is_diff_applicable(
            "diff --git a/img.png b/img.png\nBinary files a/img.png and b/img.png differ\n"
        ));
    }

    #[test]
    fn full_context_patch_parses_and_applies_scattered_blocks_accurately() {
        let diff = concat!(
            "diff --git a/sample.rs b/sample.rs\n",
            "--- a/sample.rs\n",
            "+++ b/sample.rs\n",
            "@@ -1,8 +1,9 @@\n",
            " line 1\n",
            "-line 2 old\n",
            "+line 2 new\n",
            " line 3\n",
            " line 4\n",
            " line 5\n",
            "+line 5b added\n",
            " line 6\n",
            " line 7\n",
            " line 8\n",
        );
        assert!(is_diff_applicable(diff));
        let blocks = parse_diff_blocks(diff.as_bytes());
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
        assert_eq!(blocks[0].old_offset, 1);
        assert_eq!(blocks[0].new_offset, 1);
        assert_eq!(blocks[1].kind, DiffBlockKind::Added);
        assert_eq!(blocks[1].old_offset, 5);
        assert_eq!(blocks[1].new_offset, 5);

        let right =
            "line 1\nline 2 new\nline 3\nline 4\nline 5\nline 5b added\nline 6\nline 7\nline 8\n";
        let reverted_second =
            apply_diff_block_to_bytes(right.as_bytes(), diff.as_bytes(), 1, false).unwrap();
        assert_eq!(
            String::from_utf8(reverted_second).unwrap(),
            "line 1\nline 2 new\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\n"
        );

        let left = "line 1\nline 2 old\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\n";
        let staged_second =
            apply_diff_block_to_left_bytes(left.as_bytes(), diff.as_bytes(), 1).unwrap();
        assert_eq!(
            String::from_utf8(staged_second).unwrap(),
            "line 1\nline 2 old\nline 3\nline 4\nline 5\nline 5b added\nline 6\nline 7\nline 8\n"
        );
    }
}
