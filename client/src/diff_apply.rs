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

/// One contiguous changed block extracted verbatim (without tab expansion or line truncation)
/// from a single-file unified diff.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiffBlockPatch<L = String> {
    /// Zero-based sequential index matching `ParsedPatch::diff_blocks`.
    pub index: usize,
    pub kind: DiffBlockKind,
    /// Zero-based line index in the old (left) file where `old_lines` begin.
    pub old_offset: usize,
    /// Zero-based line index in the new (right) file where `new_lines` begin.
    pub new_offset: usize,
    /// Lines from the old (left) side without leading `-` or trailing `\n`/`\r\n`.
    pub old_lines: Vec<L>,
    /// Lines from the new (right) side without leading `+` or trailing `\n`/`\r\n`.
    pub new_lines: Vec<L>,
    /// Whether the old (left) side ended with `\ No newline at end of file`.
    pub old_no_newline: bool,
    /// Whether the new (right) side ended with `\ No newline at end of file`.
    pub new_no_newline: bool,
}

/// Result of applying a single diff block directly to a local working-tree file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplyBlockOutcome {
    /// Exact original bytes of the local file prior to modification (`None` if newly created).
    pub previous_bytes: Option<Vec<u8>>,
    /// Byte length of the written file.
    pub new_bytes_len: usize,
}

/// Quick check whether a raw unified diff text supports byte-safe single-block application.
pub fn is_diff_applicable(raw_diff: impl AsRef<[u8]>) -> bool {
    applicable_blocks(raw_diff.as_ref()).is_some()
}

fn applicable_blocks(raw_diff: &[u8]) -> Option<Vec<DiffBlockPatch<&[u8]>>> {
    let mut file_headers = 0usize;
    let mut has_hunk = false;
    for line in raw_diff.split(|&b| b == b'\n') {
        if line.starts_with(b"diff --git ") {
            file_headers += 1;
            if file_headers > 1 {
                return None;
            }
        } else if line.starts_with(TRUNCATED_LINE.as_bytes())
            || line.starts_with(b"Binary files ")
            || line.starts_with(b"GIT binary patch")
            || line.starts_with(b"Subproject commit ")
        {
            return None;
        } else if line.starts_with(b"@@ ") {
            has_hunk = true;
        }
    }
    has_hunk
        .then(|| raw_blocks(raw_diff))
        .filter(|blocks| !blocks.is_empty())
}

/// Parse a unified diff into contiguous diff blocks whose order and `DiffBlockKind` match
/// `ParsedPatch::diff_blocks` 1-to-1.
pub fn parse_diff_blocks(raw_diff: &str) -> Vec<DiffBlockPatch> {
    parse_blocks(raw_diff.as_bytes(), |line| {
        // Only ASCII prefixes and line endings have been removed.
        std::str::from_utf8(strip_cr(line)).unwrap().to_owned()
    })
}

/// Use exactly the same cursor and block boundaries as the display parser,
/// borrowing the original payload instead of round-tripping through Unicode.
/// Retain the CR in CRLF so mixed line endings can be reproduced exactly.
pub(crate) fn raw_blocks(raw_diff: &[u8]) -> Vec<DiffBlockPatch<&[u8]>> {
    parse_blocks(raw_diff, |line| line)
}

fn parse_blocks<'a, L>(
    raw_diff: &'a [u8],
    payload: impl Fn(&'a [u8]) -> L,
) -> Vec<DiffBlockPatch<L>> {
    let mut blocks = Vec::new();
    let mut hunk: Option<(usize, usize, usize, usize)> = None;
    let mut old_cursor = 0usize;
    let mut new_cursor = 0usize;

    let mut pending_old: Vec<L> = Vec::new();
    let mut pending_new: Vec<L> = Vec::new();
    let mut block_old_offset = 0usize;
    let mut block_new_offset = 0usize;
    let mut old_no_newline = false;
    let mut new_no_newline = false;
    let mut last_change_side: Option<u8> = None;

    let flush = |blocks: &mut Vec<DiffBlockPatch<L>>,
                 pending_old: &mut Vec<L>,
                 pending_new: &mut Vec<L>,
                 block_old_offset: usize,
                 block_new_offset: usize,
                 old_no_newline: &mut bool,
                 new_no_newline: &mut bool| {
        if pending_old.is_empty() && pending_new.is_empty() {
            *old_no_newline = false;
            *new_no_newline = false;
            return;
        }
        let kind = match (!pending_old.is_empty(), !pending_new.is_empty()) {
            (true, true) => DiffBlockKind::Modified,
            (false, true) => DiffBlockKind::Added,
            _ => DiffBlockKind::Removed,
        };
        let index = blocks.len();
        blocks.push(DiffBlockPatch {
            index,
            kind,
            old_offset: block_old_offset,
            new_offset: block_new_offset,
            old_lines: std::mem::take(pending_old),
            new_lines: std::mem::take(pending_new),
            old_no_newline: *old_no_newline,
            new_no_newline: *new_no_newline,
        });
        *old_no_newline = false;
        *new_no_newline = false;
    };

    for line in raw_diff.split(|&b| b == b'\n') {
        if line.starts_with(b"@@ ") {
            flush(
                &mut blocks,
                &mut pending_old,
                &mut pending_new,
                block_old_offset,
                block_new_offset,
                &mut old_no_newline,
                &mut new_no_newline,
            );
            last_change_side = None;
            hunk = parse_hunk_header(line);
            if let Some((old_start, new_start, old_len, new_len)) = hunk {
                old_cursor = if old_len == 0 {
                    old_start
                } else {
                    old_start.saturating_sub(1)
                };
                new_cursor = if new_len == 0 {
                    new_start
                } else {
                    new_start.saturating_sub(1)
                };
            }
            continue;
        }

        if line.starts_with(b"\\") {
            // `\ No newline at end of file` attaches to whichever side immediately preceded it
            // without splitting a `-`/`+` modified block into two separate blocks.
            match last_change_side {
                Some(b'-') => {
                    if !pending_old.is_empty() {
                        old_no_newline = true;
                    } else if let Some(last) = blocks.last_mut() {
                        last.old_no_newline = true;
                    }
                }
                Some(b'+') => {
                    if !pending_new.is_empty() {
                        new_no_newline = true;
                    } else if let Some(last) = blocks.last_mut() {
                        last.new_no_newline = true;
                    }
                }
                _ => {}
            }
            continue;
        }

        if let Some((_, _, old_left, new_left)) = hunk.as_mut() {
            let prefix = line.first().copied();
            // Treat bare empty lines inside a hunk as context lines when `diff.suppressBlankEmpty`
            // is enabled in the user's Git config.
            let is_blank_context = strip_cr(line).is_empty() && *old_left > 0 && *new_left > 0;
            let is_old = (*old_left > 0 && matches!(prefix, Some(b'-' | b' '))) || is_blank_context;
            let is_new = (*new_left > 0 && matches!(prefix, Some(b'+' | b' '))) || is_blank_context;
            match (is_old, is_new) {
                (true, false) => {
                    if pending_old.is_empty() && pending_new.is_empty() {
                        block_old_offset = old_cursor;
                        block_new_offset = new_cursor;
                    }
                    pending_old.push(payload(&line[1..]));
                    old_cursor += 1;
                    *old_left -= 1;
                    last_change_side = Some(b'-');
                }
                (false, true) => {
                    if pending_old.is_empty() && pending_new.is_empty() {
                        block_old_offset = old_cursor;
                        block_new_offset = new_cursor;
                    }
                    pending_new.push(payload(&line[1..]));
                    new_cursor += 1;
                    *new_left -= 1;
                    last_change_side = Some(b'+');
                }
                (true, true) => {
                    flush(
                        &mut blocks,
                        &mut pending_old,
                        &mut pending_new,
                        block_old_offset,
                        block_new_offset,
                        &mut old_no_newline,
                        &mut new_no_newline,
                    );
                    old_cursor += 1;
                    new_cursor += 1;
                    *old_left -= 1;
                    *new_left -= 1;
                    last_change_side = Some(b' ');
                }
                (false, false) => {
                    flush(
                        &mut blocks,
                        &mut pending_old,
                        &mut pending_new,
                        block_old_offset,
                        block_new_offset,
                        &mut old_no_newline,
                        &mut new_no_newline,
                    );
                    last_change_side = None;
                }
            }
            if *old_left == 0 && *new_left == 0 {
                hunk = None;
            }
        } else {
            flush(
                &mut blocks,
                &mut pending_old,
                &mut pending_new,
                block_old_offset,
                block_new_offset,
                &mut old_no_newline,
                &mut new_no_newline,
            );
            last_change_side = None;
        }
    }

    flush(
        &mut blocks,
        &mut pending_old,
        &mut pending_new,
        block_old_offset,
        block_new_offset,
        &mut old_no_newline,
        &mut new_no_newline,
    );
    blocks
}

/// Apply the **left (old)** side of `block_index` onto the **right (new)** file bytes.
///
/// - When `append == false` (default): replaces `new_lines` with `old_lines`
///   (deletes an `Added` block, inserts a `Removed` block, replaces a `Modified` block).
/// - When `append == true` and `block.kind == DiffBlockKind::Modified`:
///   keeps `new_lines` intact and appends `old_lines` immediately after them.
pub fn apply_diff_block_to_bytes(
    right_bytes: &[u8],
    raw_diff: impl AsRef<[u8]>,
    block_index: usize,
    append: bool,
) -> Result<Vec<u8>, String> {
    apply_old_block(right_bytes, raw_diff.as_ref(), block_index, append, true)
}

/// The index already has Git's line endings. Expanding LF is only appropriate
/// when writing to a CRLF checkout, never when unstaging into the index.
pub(crate) fn apply_old_block(
    right_bytes: &[u8],
    raw_diff: &[u8],
    block_index: usize,
    append: bool,
    worktree: bool,
) -> Result<Vec<u8>, String> {
    let blocks =
        applicable_blocks(raw_diff).ok_or(tr!(DIFF_APPLY_DIFF_TOO_LARGE_BINARY_OR_DOES_NOT))?;
    if is_binary_bytes(right_bytes) {
        return Err(tr!(DIFF_APPLY_CANNOT_APPLY_HUNK_BINARY_FILE).into());
    }
    let block = blocks
        .get(block_index)
        .ok_or_else(|| tr!(DIFF_APPLY_SELECTED_HUNK_OUT_DATE_REFRESH_TRY_AGAIN).to_owned())?;

    let lines: Vec<&[u8]> = right_bytes.split_inclusive(|&b| b == b'\n').collect();
    let start = block.new_offset;
    let end = start
        .checked_add(block.new_lines.len())
        .ok_or_else(|| tr!(DIFF_APPLY_HUNK_LINE_NUMBER_OVERFLOW).to_owned())?;
    if end > lines.len() {
        return Err(tr!(DIFF_APPLY_TARGET_FILE_CHANGED_LINE_NUMBERS_NO_LONGER).into());
    }
    for (idx, expected) in block.new_lines.iter().enumerate() {
        let actual = strip_line_ending(lines[start + idx]);
        if actual != strip_cr(expected) {
            return Err(tr!(DIFF_APPLY_TARGET_FILE_CHANGED_REFRESH_DIFF_BEFORE_APPLYING).into());
        }
    }

    // Git can normalize all CRLF to LF for an autocrlf checkout. Only
    // restore that convention if the patch has no CRLF of its own. For a
    // mixed-EOL patch preserve the original CR on each individual line.
    let checkout_crlf = worktree
        && lines.first().is_some_and(|line| line.ends_with(b"\r\n"))
        && !raw_diff
            .split(|&b| b == b'\n')
            .any(|line| line.ends_with(b"\r"))
        && lines
            .iter()
            .all(|line| !line.ends_with(b"\n") || line.ends_with(b"\r\n"));
    let eol: &[u8] = if checkout_crlf { b"\r\n" } else { b"\n" };
    let do_append = append && block.kind == DiffBlockKind::Modified;
    let at_eof = end == lines.len();

    let mut out = Vec::with_capacity(right_bytes.len().saturating_add(256));
    let prefix_end = if do_append { end } else { start };
    for line in &lines[..prefix_end] {
        out.extend_from_slice(line);
    }

    if !block.old_lines.is_empty() {
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.extend_from_slice(eol);
        }
        let last_idx = block.old_lines.len() - 1;
        for (idx, text) in block.old_lines.iter().enumerate() {
            out.extend_from_slice(text);
            let omit_eol = idx == last_idx && at_eof && block.old_no_newline;
            if !omit_eol {
                out.extend_from_slice(eol);
            }
        }
    }

    for line in &lines[end..] {
        out.extend_from_slice(line);
    }
    Ok(out)
}

/// Apply the **right (new)** side of `block_index` onto the **left (old)** file bytes.
///
/// Used for staging a single diff block from the Working Tree into the Git Index.
pub fn apply_diff_block_to_left_bytes(
    left_bytes: &[u8],
    raw_diff: impl AsRef<[u8]>,
    block_index: usize,
) -> Result<Vec<u8>, String> {
    let raw_diff = raw_diff.as_ref();
    let blocks =
        applicable_blocks(raw_diff).ok_or(tr!(DIFF_APPLY_DIFF_TOO_LARGE_BINARY_OR_DOES_NOT))?;
    if is_binary_bytes(left_bytes) {
        return Err(tr!(DIFF_APPLY_CANNOT_STAGE_HUNK_BINARY_FILE).into());
    }
    let block = blocks
        .get(block_index)
        .ok_or_else(|| tr!(DIFF_APPLY_SELECTED_HUNK_OUT_DATE_REFRESH_TRY_AGAIN).to_owned())?;

    let lines: Vec<&[u8]> = left_bytes.split_inclusive(|&b| b == b'\n').collect();
    let start = block.old_offset;
    let end = start
        .checked_add(block.old_lines.len())
        .ok_or_else(|| tr!(DIFF_APPLY_HUNK_LINE_NUMBER_OVERFLOW).to_owned())?;
    if end > lines.len() {
        return Err(tr!(DIFF_APPLY_STAGED_FILE_CHANGED_LINE_NUMBERS_NO_LONGER).into());
    }
    for (idx, expected) in block.old_lines.iter().enumerate() {
        let actual = strip_line_ending(lines[start + idx]);
        if actual != strip_cr(expected) {
            return Err(tr!(DIFF_APPLY_STAGED_CONTENT_CHANGED_REFRESH_DIFF_TRY_AGAIN).into());
        }
    }

    let at_eof = end == lines.len();

    let mut out = Vec::with_capacity(left_bytes.len().saturating_add(256));
    for line in &lines[..start] {
        out.extend_from_slice(line);
    }

    if !block.new_lines.is_empty() {
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.push(b'\n');
        }
        let last_idx = block.new_lines.len() - 1;
        for (idx, text) in block.new_lines.iter().enumerate() {
            out.extend_from_slice(text);
            let omit_eol = idx == last_idx && at_eof && block.new_no_newline;
            if !omit_eol {
                out.push(b'\n');
            }
        }
    }

    for line in &lines[end..] {
        out.extend_from_slice(line);
    }
    Ok(out)
}

/// Apply the left side of `block_index` directly to the local working-tree file at `relative_path`.
pub fn apply_diff_block_to_local_file(
    worktree_root: &Path,
    relative_path: &Path,
    raw_diff: impl AsRef<[u8]>,
    block_index: usize,
    append: bool,
) -> Result<ApplyBlockOutcome, String> {
    validate_worktree_relative_path(relative_path)?;
    let full_path = resolve_safe_local_target(worktree_root, relative_path)?;

    let previous_bytes = match fs::read(&full_path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(tr_format!(
                DiffApplyFailedReadLocalFile,
                relative_path = relative_path.display(),
                err
            ));
        }
    };

    let current = previous_bytes.as_deref().unwrap_or(&[]);
    let updated = apply_diff_block_to_bytes(current, raw_diff, block_index, append)?;

    if let Some(parent) = full_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|err| {
            tr_format!(
                DiffApplyFailedCreateDestinationDirectory,
                parent = parent.display(),
                err
            )
        })?;
    }
    fs::write(&full_path, &updated).map_err(|err| {
        tr_format!(
            DiffApplyFailedWriteLocalFile,
            relative_path = relative_path.display(),
            err
        )
    })?;

    Ok(ApplyBlockOutcome {
        previous_bytes,
        new_bytes_len: updated.len(),
    })
}

/// Restore exact previous bytes of a local file (used for single-step undo after block apply).
pub fn restore_local_file_bytes(
    worktree_root: &Path,
    relative_path: &Path,
    previous_bytes: Option<&[u8]>,
) -> Result<(), String> {
    validate_worktree_relative_path(relative_path)?;
    let full_path = resolve_safe_local_target(worktree_root, relative_path)?;
    match previous_bytes {
        Some(bytes) => {
            if let Some(parent) = full_path.parent()
                && !parent.exists()
            {
                fs::create_dir_all(parent).map_err(|err| {
                    tr_format!(
                        DiffApplyFailedCreateDestinationDirectory,
                        parent = parent.display(),
                        err
                    )
                })?;
            }
            fs::write(&full_path, bytes).map_err(|err| {
                tr_format!(
                    DiffApplyFailedRestoreLocalFileDuringUndo,
                    relative_path = relative_path.display(),
                    err
                )
            })
        }
        None => match fs::remove_file(&full_path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(tr_format!(
                DiffApplyFailedDeleteNewlyCreatedLocalFile,
                relative_path = relative_path.display(),
                err
            )),
        },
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

fn parse_hunk_header(line: &[u8]) -> Option<(usize, usize, usize, usize)> {
    // The optional function name following the ranges need not be UTF-8.
    let mut parts = line
        .split(u8::is_ascii_whitespace)
        .filter(|part| !part.is_empty());
    if parts.next()? != b"@@" {
        return None;
    }
    let (old_start, old_len) =
        parse_hunk_span(std::str::from_utf8(parts.next()?).ok()?.strip_prefix('-')?)?;
    let (new_start, new_len) =
        parse_hunk_span(std::str::from_utf8(parts.next()?).ok()?.strip_prefix('+')?)?;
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
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                return Err(tr!(DIFF_APPLY_CANNOT_APPLY_HUNK_OR_THROUGH_SYMBOLIC_LINK).into());
            }
        } else {
            break;
        }
    }
    Ok(root_real.join(relative_path))
}

fn strip_line_ending(bytes: &[u8]) -> &[u8] {
    let without_lf = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    strip_cr(without_lf)
}

fn strip_cr(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn is_binary_bytes(bytes: &[u8]) -> bool {
    let sample = bytes.len().min(8192);
    bytes[..sample].contains(&0)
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

        let blocks = parse_diff_blocks(diff);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
        assert_eq!(blocks[0].old_offset, 1);
        assert_eq!(blocks[0].new_offset, 1);
        assert_eq!(blocks[0].old_lines, vec!["\tconst oldVal = '中文旧值';"]);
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

        // 1. Apply Modified block (replace)
        let after_mod = apply_diff_block_to_bytes(right.as_bytes(), diff, 0, false).unwrap();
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
        let after_append = apply_diff_block_to_bytes(right.as_bytes(), diff, 0, true).unwrap();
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
        let after_del_added = apply_diff_block_to_bytes(right.as_bytes(), diff, 1, false).unwrap();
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
            apply_diff_block_to_bytes(right.as_bytes(), diff, 2, false).unwrap();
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
        let after_stage_block1 = apply_diff_block_to_left_bytes(left.as_bytes(), diff, 1).unwrap();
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
        let blocks = parse_diff_blocks(diff);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
        assert!(blocks[0].old_no_newline);
        assert!(blocks[0].new_no_newline);

        let updated = apply_diff_block_to_bytes(b"new line", diff, 0, false).unwrap();
        assert_eq!(updated, b"old line");

        let staged = apply_diff_block_to_left_bytes(b"old line", diff, 0).unwrap();
        assert_eq!(staged, b"new line");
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
        let err = apply_diff_block_to_bytes(b"keep\nmutated externally\n", diff, 0, false)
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
        let blocks = parse_diff_blocks(diff);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].kind, DiffBlockKind::Modified);
        assert_eq!(blocks[0].old_offset, 1);
        assert_eq!(blocks[0].new_offset, 1);
        assert_eq!(blocks[1].kind, DiffBlockKind::Added);
        assert_eq!(blocks[1].old_offset, 5);
        assert_eq!(blocks[1].new_offset, 5);

        let right =
            "line 1\nline 2 new\nline 3\nline 4\nline 5\nline 5b added\nline 6\nline 7\nline 8\n";
        let reverted_second = apply_diff_block_to_bytes(right.as_bytes(), diff, 1, false).unwrap();
        assert_eq!(
            String::from_utf8(reverted_second).unwrap(),
            "line 1\nline 2 new\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\n"
        );

        let left = "line 1\nline 2 old\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\n";
        let staged_second = apply_diff_block_to_left_bytes(left.as_bytes(), diff, 1).unwrap();
        assert_eq!(
            String::from_utf8(staged_second).unwrap(),
            "line 1\nline 2 old\nline 3\nline 4\nline 5\nline 5b added\nline 6\nline 7\nline 8\n"
        );
    }
}
