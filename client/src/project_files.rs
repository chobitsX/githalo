#[cfg(feature = "desktop")]
pub mod document;
mod git_paths;
pub(crate) mod ignored;
pub mod search;

use crate::tr;
use crate::tr_format;
use crate::wsl::GitCommandExt as _;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{Read, Seek, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
};

use crate::git::{os_string, read_command};
use encoding_rs::{GB18030, GBK, UTF_8, UTF_16BE, UTF_16LE};

pub const MAX_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
const ENCODING_PROBE_BYTES: usize = 8192;

/// Text encodings supported by the project-file viewer. Non-UTF-8 documents
/// are intentionally opened read-only because the editor currently stores its
/// buffer as UTF-8 and must never silently transcode a source file on save.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Gbk,
    Gb18030,
    Utf16Le,
    Utf16Be,
}

impl TextEncoding {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Gbk => "GBK",
            Self::Gb18030 => "GB18030",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }

    pub const fn is_editable(self) -> bool {
        matches!(self, Self::Utf8)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    pub expanded: bool,
    /// The enclosing directory or an expanded ancestor owns a separate Git index.
    pub(crate) nested_worktree: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileGitStatus {
    Modified,
    Added,
    Untracked,
    Conflicted,
}

impl FileGitStatus {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Untracked => "U",
            Self::Conflicted => "!",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectFileContent {
    Directory,
    /// Decoded on demand by the desktop image viewer, never by the text editor.
    #[cfg(feature = "desktop")]
    Image,
    #[cfg(feature = "desktop")]
    Spreadsheet,
    Text {
        content: String,
        total_bytes: u64,
        truncated: bool,
        encoding: TextEncoding,
    },
    Binary {
        total_bytes: u64,
    },
}

/// Map both the renamed entry and open descendants, without adding a trailing
/// separator to a file or matching siblings with a common name prefix.
pub fn renamed_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let tail = path.strip_prefix(from).ok()?;
    Some(if tail.as_os_str().is_empty() {
        to.to_owned()
    } else {
        to.join(tail)
    })
}

fn validate_relative(relative: &Path, allow_empty: bool) -> Result<(), String> {
    let mut components = relative.components().peekable();
    if components.peek().is_none() {
        return if allow_empty {
            Ok(())
        } else {
            Err(tr!(COMMON_FILE_PATH_CANNOT_BE_EMPTY).into())
        };
    }
    for (idx, component) in components.enumerate() {
        let Component::Normal(part) = component else {
            return Err(tr!(COMMON_PATH_MUST_BE_INSIDE_CURRENT_REPOSITORY_WORKTREE).into());
        };
        if idx == 0 && is_git_dir_name(part) {
            return Err(tr!(FILE_DIRECT_OPERATIONS_INSIDE_GIT_ARE_NOT_ALLOWED).into());
        }
    }
    Ok(())
}

fn is_git_dir_name(name: &std::ffi::OsStr) -> bool {
    #[cfg(windows)]
    return name.eq_ignore_ascii_case(".git");
    #[cfg(not(windows))]
    return name == ".git";
}

fn canonical_root(root: &Path) -> Result<PathBuf, String> {
    if cfg!(windows) && crate::wsl::is_wsl_path(root) {
        crate::git::verify_root(root)?;
    }
    root.canonicalize()
        .map_err(|e| tr_format!(FileCannotAccessRepositoryRoot, root = root.display(), e))
}

pub(crate) fn resolve_existing(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    resolve_with_root(root, relative).map(|(_, real)| real)
}

fn resolve_with_root(root: &Path, relative: &Path) -> Result<(PathBuf, PathBuf), String> {
    validate_relative(relative, false)?;
    let root_real = canonical_root(root)?;
    let full = root_real.join(relative);
    let real = full
        .canonicalize()
        .map_err(|e| tr_format!(FileCannotAccess, relative = relative.display(), e))?;
    if !real.starts_with(&root_real) {
        return Err(tr!(FILE_TARGET_PATH_OUTSIDE_REPOSITORY_WORKTREE).into());
    }
    Ok((root_real, real))
}

/// Git can retain the old spelling after a case-only rename. Trust the name
/// returned by the filesystem, never a case-folded key shared by two files.
/// Preserve the logical path through symlinks and case-sensitive WSL paths.
#[cfg(windows)]
pub fn disk_spelling(root: &Path, relative: &Path) -> PathBuf {
    if !crate::wsl::is_wsl_path(root)
        && let Ok((base, real)) = resolve_with_root(root, relative)
    {
        return resolved_spelling(&base, &real, relative);
    }
    relative.to_owned()
}

#[cfg(windows)]
fn resolved_spelling(base: &Path, real: &Path, relative: &Path) -> PathBuf {
    if let Ok(disk) = real.strip_prefix(base)
        && disk != relative
        && case_variant(disk, relative)
    {
        return disk.to_owned();
    }
    relative.to_owned()
}

#[cfg(windows)]
fn case_variant(a: &Path, b: &Path) -> bool {
    a.iter()
        .map(|p| p.to_string_lossy().to_lowercase())
        .eq(b.iter().map(|p| p.to_string_lossy().to_lowercase()))
}

fn resolve_new_target(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    validate_relative(relative, false)?;
    let root_real = canonical_root(root)?;
    let full = root_real.join(relative);
    // Reject writing through an existing or dangling symlink at the target path itself or any
    // ancestor that escapes `root_real`.
    let mut cur = root_real.clone();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(tr!(COMMON_PATH_MUST_BE_INSIDE_CURRENT_REPOSITORY_WORKTREE).into());
        };
        cur.push(part);
        if let Ok(meta) = fs::symlink_metadata(&cur) {
            if meta.file_type().is_symlink() {
                let resolved = cur.canonicalize().map_err(|_| {
                    tr!(FILE_CANNOT_WRITE_THROUGH_DANGLING_SYMBOLIC_LINK).to_owned()
                })?;
                if !resolved.starts_with(&root_real) {
                    return Err(tr!(FILE_SYMBOLIC_LINK_POINTS_OUTSIDE_REPOSITORY_WORKTREE).into());
                }
            }
        } else {
            break;
        }
    }
    let mut probe = full.as_path();
    while !probe.exists() {
        probe = probe
            .parent()
            .ok_or_else(|| tr!(FILE_INVALID_PARENT_DIRECTORY).to_owned())?;
    }
    let ancestor_real = probe
        .canonicalize()
        .map_err(|e| tr_format!(FileCannotAccessDirectory, probe = probe.display(), e))?;
    if !ancestor_real.starts_with(&root_real) {
        return Err(tr!(FILE_TARGET_PATH_OUTSIDE_REPOSITORY_WORKTREE).into());
    }
    Ok(full)
}

/// Resolves an existing entry without following a symlink on the final path component, so
/// deleting or renaming a symlink acts on the link itself rather than destroying its target.
fn resolve_existing_nofollow_leaf(root: &Path, relative: &Path) -> Result<PathBuf, String> {
    validate_relative(relative, false)?;
    let root_real = canonical_root(root)?;
    let file_name = relative
        .file_name()
        .ok_or_else(|| tr!(FILE_INVALID_FILE_PATH).to_owned())?;
    let parent_rel = relative.parent().unwrap_or_else(|| Path::new(""));
    let parent_real = if parent_rel.as_os_str().is_empty() {
        root_real.clone()
    } else {
        root_real.join(parent_rel).canonicalize().map_err(|e| {
            tr_format!(
                FileCannotAccessDirectoryParentRelE,
                parent_rel = parent_rel.display(),
                e
            )
        })?
    };
    if !parent_real.starts_with(&root_real) {
        return Err(tr!(FILE_TARGET_PATH_OUTSIDE_REPOSITORY_WORKTREE).into());
    }
    let candidate = parent_real.join(file_name);
    fs::symlink_metadata(&candidate)
        .map_err(|e| tr_format!(FileCannotAccess, relative = relative.display(), e))?;
    Ok(candidate)
}

pub fn children(root: &Path, relative: &Path) -> Result<Vec<ProjectEntry>, String> {
    validate_relative(relative, true)?;
    if cfg!(windows) && crate::wsl::is_wsl_path(root) {
        crate::git::verify_root(root)?;
    }
    let dir = root.join(relative);
    let real = dir
        .canonicalize()
        .map_err(|e| tr_format!(FileCannotAccessDirE, dir = dir.display(), e))?;
    if real != dir || !real.starts_with(root) {
        return Err(tr!(FILE_DIRECTORY_MOVED_RELOAD_WORKTREE).into());
    }
    let listing =
        fs::read_dir(&real).map_err(|e| tr_format!(FileFailedRead, real = real.display(), e))?;
    let depth = relative.components().count();
    let mut nested_worktree = false;
    let mut entries = Vec::new();
    for entry in listing {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if is_git_dir_name(&name) {
            // Both .git directories and gitfiles mark a worktree boundary.
            nested_worktree = depth != 0;
            continue;
        }
        let ty = match entry.file_type() {
            Ok(ty) => ty,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        entries.push(ProjectEntry {
            path: relative.join(&name),
            name: name.to_string_lossy().into_owned(),
            is_dir: crate::platform::can_descend(&entry, ty),
            depth,
            expanded: false,
            nested_worktree: false,
        });
    }
    if nested_worktree {
        for entry in &mut entries {
            entry.nested_worktree = true;
        }
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.path.cmp(&b.path)));
    Ok(entries)
}

pub fn read_file(root: &Path, relative: &Path) -> Result<ProjectFileContent, String> {
    let real = resolve_existing(root, relative)?;
    read_resolved(&real, relative, None).map(|(content, _)| content)
}

pub(crate) struct EditorFile {
    #[cfg(feature = "desktop")]
    pub prepared: Option<Box<document::PreparedDocument>>,
    pub path: PathBuf,
    pub content: ProjectFileContent,
    pub version: Option<FileVersion>,
}

pub(crate) fn read_for_editor(
    root: &Path,
    relative: &Path,
    #[cfg(windows)] open: &[PathBuf],
    encoding_override: Option<TextEncoding>,
) -> Result<EditorFile, String> {
    let (base, real) = resolve_with_root(root, relative)?;
    #[cfg(windows)]
    let path = if crate::wsl::is_wsl_path(root) {
        relative.to_owned()
    } else {
        let disk = resolved_spelling(&base, &real, relative);
        // The file may have been renamed since its first tab was opened.
        // Only reuse a different path if the filesystem still resolves both
        // spellings to this very same path (case-sensitive directories exist).
        open.iter()
            .find(|other| {
                **other != disk
                    && case_variant(other, &disk)
                    && base.join(other).canonicalize().is_ok_and(|p| p == real)
            })
            .cloned()
            .unwrap_or(disk)
    };
    #[cfg(not(windows))]
    let path = {
        let _ = base;
        relative.to_owned()
    };
    let (content, _) = read_resolved(&real, relative, encoding_override)?;
    let version = FileVersion::for_editor(&content);
    Ok(EditorFile {
        #[cfg(feature = "desktop")]
        prepared: match &content {
            ProjectFileContent::Text { content, .. } => {
                Some(Box::new(document::PreparedDocument::new(&path, content)))
            }
            _ => None,
        },
        path,
        content,
        version,
    })
}

fn read_resolved(
    real: &Path,
    relative: &Path,
    encoding_override: Option<TextEncoding>,
) -> Result<(ProjectFileContent, Option<TextEncoding>), String> {
    let meta = fs::metadata(real).map_err(|e| {
        tr_format!(
            FileFailedReadFileInformation,
            relative = relative.display(),
            e
        )
    })?;
    if meta.is_dir() {
        return Ok((ProjectFileContent::Directory, None));
    }
    let total_bytes = meta.len();
    let file = fs::File::open(real)
        .map_err(|e| tr_format!(FileFailedOpen, relative = relative.display(), e))?;
    let mut buf = Vec::new();
    // A UTF-8 scalar beginning at the last preview byte may need three more
    // bytes to distinguish a split character from genuinely invalid input.
    let read_cap = (MAX_PREVIEW_BYTES + 3) as u64;
    file.take(read_cap)
        .read_to_end(&mut buf)
        .map_err(|e| tr_format!(FileFailedReadRelativeE, relative = relative.display(), e))?;
    let truncated = buf.len() > MAX_PREVIEW_BYTES;
    let Some(encoding) = detect_text_encoding(&buf, encoding_override) else {
        return Ok((ProjectFileContent::Binary { total_bytes }, None));
    };
    let preview = match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => utf8_preview(&buf),
        _ => &buf[..buf.len().min(MAX_PREVIEW_BYTES)],
    };
    let content = decode_text(preview, encoding).into_owned();
    Ok((
        ProjectFileContent::Text {
            content,
            total_bytes,
            truncated,
            encoding,
        },
        Some(encoding),
    ))
}

/// Remove only a verified UTF-8 scalar straddling the preview boundary.
/// Other encodings and binary detection always use the original byte limit.
fn utf8_preview(bytes: &[u8]) -> &[u8] {
    let Some((preview, tail)) = bytes.split_at_checked(MAX_PREVIEW_BYTES) else {
        return bytes;
    };
    if !matches!(tail.first(), Some(0x80..=0xbf)) {
        return preview;
    }
    let mut start = MAX_PREVIEW_BYTES - 1;
    while start > MAX_PREVIEW_BYTES - 3 && matches!(preview[start], 0x80..=0xbf) {
        start -= 1;
    }
    // At most six bytes. A later invalid character is outside the preview.
    if bytes[start..]
        .utf8_chunks()
        .next()
        .is_some_and(|chunk| start + chunk.valid().len() > MAX_PREVIEW_BYTES)
    {
        return &preview[..start];
    }
    preview
}

fn detect_text_encoding(
    bytes: &[u8],
    encoding_override: Option<TextEncoding>,
) -> Option<TextEncoding> {
    let probe = &bytes[..bytes.len().min(ENCODING_PROBE_BYTES)];
    let explicit = encoding_override.or(match bytes {
        [0xef, 0xbb, 0xbf, ..] => Some(TextEncoding::Utf8Bom),
        [0xff, 0xfe, ..] => Some(TextEncoding::Utf16Le),
        [0xfe, 0xff, ..] => Some(TextEncoding::Utf16Be),
        _ => None,
    });
    if matches!(
        explicit,
        Some(TextEncoding::Utf16Le | TextEncoding::Utf16Be)
    ) {
        return explicit;
    }
    // ASCII encoded as UTF-16 is also valid UTF-8 with interleaved NULs.
    // Resolve this ambiguity before accepting UTF-8 or declaring a binary file.
    if probe.contains(&0) {
        if explicit.is_some() || !bytes.len().min(MAX_PREVIEW_BYTES).is_multiple_of(2) {
            return None;
        }
        return bomless_utf16(probe);
    }
    if explicit.is_some() {
        return explicit;
    }
    Some(detect_8bit_encoding(utf8_preview(bytes)))
}

/// For text known to use an ASCII-compatible encoding (including Git hunk lines).
pub(crate) fn detect_8bit_encoding(bytes: &[u8]) -> TextEncoding {
    if std::str::from_utf8(bytes).is_ok() {
        return TextEncoding::Utf8;
    }
    // GB18030 is a strict superset of GBK. It decodes ordinary GBK files
    // identically while also accepting the four-byte sequences used by newer
    // Windows tools, so it is the safest automatic choice for legacy Chinese
    // source files. The manual selector still exposes both names.
    TextEncoding::Gb18030
}

fn bomless_utf16(probe: &[u8]) -> Option<TextEncoding> {
    let (pairs, _) = probe.as_chunks::<2>();
    let mut le = 0;
    let mut be = 0;
    for pair in pairs {
        match pair {
            [0, 0] => return None,
            [_, 0] => le += 1,
            [0, _] => be += 1,
            _ => {}
        }
    }
    // Require a clear byte order, not just lots of zero bytes in binary data.
    let evidence = le.max(be);
    if le == be || evidence < 2 || evidence * 2 < pairs.len() {
        return None;
    }
    let little_endian = le > be;
    let mut previous_zero = false;
    let mut adjacent = false;
    for &[a, b] in pairs {
        let [lo, hi] = if little_endian { [a, b] } else { [b, a] };
        if hi == 0 && lo.is_ascii_control() && !matches!(lo, b'\t' | b'\n' | b'\r') {
            return None;
        }
        adjacent |= previous_zero && hi == 0;
        previous_zero = hi == 0;
    }
    // A sequence of NUL-terminated ASCII strings can meet the density
    // threshold without having two adjacent UTF-16 ASCII characters.
    if !adjacent && probe.is_ascii() {
        return None;
    }
    Some(if little_endian {
        TextEncoding::Utf16Le
    } else {
        TextEncoding::Utf16Be
    })
}

pub(crate) fn decode_text(bytes: &[u8], encoding: TextEncoding) -> std::borrow::Cow<'_, str> {
    let (decoded, _) = match encoding {
        TextEncoding::Utf8 => UTF_8.decode_without_bom_handling(bytes),
        TextEncoding::Utf8Bom => UTF_8.decode_with_bom_removal(bytes),
        TextEncoding::Gbk => GBK.decode_without_bom_handling(bytes),
        TextEncoding::Gb18030 => GB18030.decode_without_bom_handling(bytes),
        TextEncoding::Utf16Le => UTF_16LE.decode_with_bom_removal(bytes),
        TextEncoding::Utf16Be => UTF_16BE.decode_with_bom_removal(bytes),
    };
    decoded
}

/// Fingerprint the UTF-8 text, including line endings, before editor normalization.
/// Lossy previews will not match the original bytes and cannot overwrite them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileVersion {
    len: u64,
    digest: [u8; 32],
}

impl FileVersion {
    pub(crate) fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            digest: Sha256::digest(bytes).into(),
        }
    }

    fn for_editor(content: &ProjectFileContent) -> Option<Self> {
        match content {
            ProjectFileContent::Text {
                content,
                truncated: false,
                encoding: TextEncoding::Utf8,
                ..
            } => Some(Self::of(content.as_bytes())),
            _ => None,
        }
    }
}

pub struct ProjectFileSave {
    pub path: PathBuf,
    pub expected: FileVersion,
    pub content: String,
}

// On Unix an inherited descriptor can keep the open file description alive
// past close(). Release our lock explicitly on every exit from the save.
#[cfg(unix)]
pub(crate) struct SaveLock<'a>(&'a fs::File);

#[cfg(unix)]
impl<'a> SaveLock<'a> {
    pub(crate) fn acquire(file: &'a fs::File) -> std::io::Result<Self> {
        file.try_lock()?;
        Ok(Self(file))
    }
}

#[cfg(unix)]
impl Drop for SaveLock<'_> {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl ProjectFileSave {
    /// Verify and write on the same handle. Never create or truncate a file
    /// before the comparison, even when the user saves on close.
    pub(crate) fn write(&self, root: &Path) -> Result<FileVersion, String> {
        let relative = &self.path;
        let full = resolve_existing(root, relative)
            .map_err(|_| tr_format!(FileSaveConflict, relative = relative.display()))?;
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
        }
        let file = options
            .open(full)
            .map_err(|e| tr_format!(FileFailedSaveFile, relative = relative.display(), e))?;
        self.write_open(file)
    }

    fn write_open(&self, file: fs::File) -> Result<FileVersion, String> {
        let relative = &self.path;
        let conflict = || tr_format!(FileSaveConflict, relative = relative.display());
        let failed =
            |e: std::io::Error| tr_format!(FileFailedSaveFile, relative = relative.display(), e);
        #[cfg(unix)]
        let _lock = SaveLock::acquire(&file).map_err(failed)?;
        let mut file = &file;
        let meta = file.metadata().map_err(failed)?;
        let next = FileVersion::of(self.content.as_bytes());
        if !meta.is_file() || (meta.len() != self.expected.len && meta.len() != next.len) {
            return Err(conflict());
        }
        let mut hash = Sha256::new();
        let bytes = std::io::copy(&mut Read::by_ref(&mut file).take(meta.len() + 1), &mut hash)
            .map_err(failed)?;
        let current = FileVersion {
            len: bytes,
            digest: hash.finalize().into(),
        };
        // A retry after a partially successful multi-file save is harmless.
        if current == next {
            return Ok(next);
        }
        if current != self.expected {
            return Err(conflict());
        }
        file.rewind().map_err(failed)?;
        file.write_all(self.content.as_bytes()).map_err(failed)?;
        file.set_len(next.len).map_err(failed)?;
        Ok(next)
    }
}

pub fn create_file(root: &Path, relative: &Path) -> Result<(), String> {
    let full = resolve_new_target(root, relative)?;
    if full.exists() {
        return Err(tr_format!(FileAlreadyExists, relative = relative.display()));
    }
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            tr_format!(
                FileFailedCreateParentDirectory,
                parent = parent.display(),
                e
            )
        })?;
    }
    fs::File::create_new(&full)
        .map(|_| ())
        .map_err(|e| tr_format!(FileFailedCreateFile, relative = relative.display(), e))
}

pub fn create_dir(root: &Path, relative: &Path) -> Result<(), String> {
    let full = resolve_new_target(root, relative)?;
    if full.exists() {
        return Err(tr_format!(
            FilePathAlreadyExists,
            relative = relative.display()
        ));
    }
    fs::create_dir_all(&full)
        .map_err(|e| tr_format!(FileFailedCreateFolder, relative = relative.display(), e))
}

pub fn rename_entry(root: &Path, from: &Path, to: &Path) -> Result<(), String> {
    let src = resolve_existing_nofollow_leaf(root, from)?;
    let dst = resolve_new_target(root, to)?;
    if src == dst {
        return Err(tr!(FILE_NEW_NAME_SAME_ORIGINAL).into());
    }
    if fs::symlink_metadata(&dst).is_ok() {
        return Err(tr_format!(FileDestinationAlreadyExists, to = to.display()));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            tr_format!(
                FileFailedCreateParentDirectoryDestination,
                parent = parent.display(),
                e
            )
        })?;
    }
    #[cfg(not(windows))]
    let result = fs::rename(&src, &dst);
    #[cfg(windows)]
    let result = {
        // Windows can deny a directory move while a preview still has a child
        // open. This runs on the file I/O worker, never the window thread.
        let mut result = move_without_replacing(&src, &dst);
        for delay in [10, 20, 40, 80, 160] {
            use windows_sys::Win32::Foundation::{
                ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
            };
            let code = result.as_ref().err().and_then(|e| e.raw_os_error());
            if !matches!(
                code.map(|c| c as u32),
                Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
            ) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(delay));
            if resolve_existing_nofollow_leaf(root, from)? != src
                || resolve_new_target(root, to)? != dst
            {
                break;
            }
            result = move_without_replacing(&src, &dst);
        }
        result
    };
    result.map_err(|e| {
        tr_format!(
            FileFailedRename,
            from = from.display(),
            to = to.display(),
            e
        )
    })
}

// Unlike fs::rename on Windows, a move with flags zero fails atomically if
// another writer created the destination after our initial existence check.
#[cfg(windows)]
fn move_without_replacing(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |path: &Path| {
        let mut units: Vec<_> = path.as_os_str().encode_wide().collect();
        if units.contains(&0) {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        units.push(0);
        Ok(units)
    };
    let (src, dst) = (wide(src)?, wide(dst)?);
    // SAFETY: Both buffers are NUL-terminated and live for the duration of the call.
    if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

pub fn delete_entry(root: &Path, relative: &Path) -> Result<(), String> {
    let full = resolve_existing_nofollow_leaf(root, relative)?;
    let meta = fs::symlink_metadata(&full)
        .map_err(|e| tr_format!(FileFailedReadRelativeE, relative = relative.display(), e))?;
    #[cfg(windows)]
    if crate::platform::is_directory_link(&meta) {
        return fs::remove_dir(&full).map_err(|e| {
            tr_format!(
                FileFailedDeleteDirectoryLink,
                relative = relative.display(),
                e
            )
        });
    }
    if meta.file_type().is_symlink() {
        fs::remove_file(&full).map_err(|e| {
            tr_format!(
                FileFailedDeleteSymbolicLink,
                relative = relative.display(),
                e
            )
        })
    } else if meta.is_dir() {
        fs::remove_dir_all(&full)
            .map_err(|e| tr_format!(FileFailedDeleteFolder, relative = relative.display(), e))
    } else {
        fs::remove_file(&full)
            .map_err(|e| tr_format!(FileFailedDeleteFile, relative = relative.display(), e))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GutterDiffKind {
    Added,
    Modified,
    DeletedAbove,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GutterDiffHunk {
    /// 0-based start line index in the current working file.
    pub new_start: usize,
    /// Number of lines in the current working file covered by this hunk (`0` for pure deletion).
    pub new_count: usize,
    /// 1-based start line in `HEAD`.
    pub old_start: usize,
    pub kind: GutterDiffKind,
    /// A decoded Git preview must never become a UTF-8 editor replacement.
    pub display_only: bool,
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GutterDiffMap {
    /// 0-based line index -> gutter marker kind.
    pub line_kinds: BTreeMap<usize, GutterDiffKind>,
    pub hunks: Vec<GutterDiffHunk>,
}

impl GutterDiffMap {
    pub fn hunk_for_line(&self, line_idx: usize) -> Option<&GutterDiffHunk> {
        self.hunks
            .iter()
            .find(|h| {
                if h.new_count == 0 {
                    h.new_start == line_idx
                } else {
                    line_idx >= h.new_start && line_idx < h.new_start + h.new_count
                }
            })
            .or_else(|| {
                // Pure deletion right at EOF (`new_start == line_count`) attaches to the final line.
                self.hunks
                    .iter()
                    .find(|h| h.new_count == 0 && h.new_start == line_idx.saturating_add(1))
            })
    }
}

/// Compute per-line Git diff markers for `relative` against `HEAD`.
pub fn line_diff_markers(root: &Path, relative: &Path) -> Result<GutterDiffMap, String> {
    const MAX_GUTTER_DIFF_BYTES: usize = 512 * 1024;
    validate_relative(relative, false)?;

    // Skip binary or oversized files up front so `git diff -U0` cannot blow up memory.
    if let Ok(real) = resolve_existing(root, relative)
        && let Ok(meta) = fs::metadata(&real)
    {
        if meta.len() > MAX_PREVIEW_BYTES as u64 {
            return Ok(GutterDiffMap::default());
        }
        if let Ok(mut f) = fs::File::open(&real) {
            let mut probe = [0u8; 8192];
            if let Ok(n) = f.read(&mut probe)
                && probe[..n].contains(&0)
            {
                return Ok(GutterDiffMap::default());
            }
        }
    }

    // Check if the file is tracked in HEAD using exact path bytes (no UTF-8 lossy conversion).
    let pathspec = crate::platform::git_path(relative);
    let mut head_spec = OsString::from("HEAD:");
    head_spec.push(&pathspec);
    let in_head = read_command(root)
        .args(["cat-file", "-e"])
        .arg(&head_spec)
        .git_output()
        .is_ok_and(|out| out.status.success());

    if !in_head {
        let mut map = GutterDiffMap::default();
        if let Ok(ProjectFileContent::Text {
            content,
            truncated: false,
            encoding,
            ..
        }) = read_file(root, relative)
        {
            let lines: Vec<String> = content.lines().map(ToOwned::to_owned).collect();
            let count = lines.len();
            if count > 0 {
                for idx in 0..count {
                    map.line_kinds.insert(idx, GutterDiffKind::Added);
                }
                map.hunks.push(GutterDiffHunk {
                    new_start: 0,
                    new_count: count,
                    old_start: 0,
                    display_only: !encoding.is_editable(),
                    kind: GutterDiffKind::Added,
                    old_lines: Vec::new(),
                    new_lines: lines,
                });
            }
        }
        return Ok(map);
    }

    let mut child = read_command(root)
        .args([
            "-c",
            "diff.suppressBlankEmpty=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-U0",
            "HEAD",
            "--",
        ])
        .arg(pathspec)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .git_read_spawn()
        .map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let cap = (MAX_GUTTER_DIFF_BYTES as u64).saturating_add(1);
    let complete = child
        .stdout
        .take()
        .is_some_and(|stdout| stdout.take(cap).read_to_end(&mut buf).is_ok());
    if !complete || buf.len() > MAX_GUTTER_DIFF_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(GutterDiffMap::default());
    }
    let Ok(status) = child.wait() else {
        return Ok(GutterDiffMap::default());
    };
    if !status.success() {
        return Ok(GutterDiffMap::default());
    }
    Ok(parse_unified_zero_hunks(&buf))
}

fn parse_unified_zero_hunks(raw: &[u8]) -> GutterDiffMap {
    let (patch, info) = crate::diff_text::DiffEncoding::Auto.preview(raw, false, false);
    if info.limited {
        return GutterDiffMap::default();
    }
    // HEAD can use a legacy encoding even when the working file is valid UTF-8.
    let display_only =
        info.invalid || info.mixed || !info.old.is_editable() || !info.new.is_editable();
    let mut map = GutterDiffMap::default();
    let mut current: Option<GutterDiffHunk> = None;

    let flush = |cur: &mut Option<GutterDiffHunk>, map: &mut GutterDiffMap| {
        if let Some(hunk) = cur.take() {
            if hunk.new_count == 0 {
                map.line_kinds
                    .entry(hunk.new_start)
                    .or_insert(GutterDiffKind::DeletedAbove);
            } else {
                for idx in hunk.new_start..hunk.new_start + hunk.new_count {
                    map.line_kinds.insert(idx, hunk.kind);
                }
            }
            map.hunks.push(hunk);
        }
    };

    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("@@ ") {
            flush(&mut current, &mut map);
            if let Some((old_start, old_count, new_start_1, new_count)) = parse_hunk_header(header)
            {
                let kind = if old_count == 0 {
                    GutterDiffKind::Added
                } else if new_count == 0 {
                    GutterDiffKind::DeletedAbove
                } else {
                    GutterDiffKind::Modified
                };
                let new_start = if new_count == 0 {
                    new_start_1
                } else {
                    new_start_1.saturating_sub(1)
                };
                current = Some(GutterDiffHunk {
                    new_start,
                    new_count,
                    old_start,
                    kind,
                    display_only,
                    old_lines: Vec::new(),
                    new_lines: Vec::new(),
                });
            }
        } else if let Some(hunk) = current.as_mut() {
            if let Some(removed) = line.strip_prefix('-') {
                hunk.old_lines.push(removed.to_owned());
            } else if let Some(added) = line.strip_prefix('+') {
                hunk.new_lines.push(added.to_owned());
            }
        }
    }
    flush(&mut current, &mut map);
    map
}

fn parse_hunk_header(after_at: &str) -> Option<(usize, usize, usize, usize)> {
    let range_part = after_at.split(" @@").next()?;
    let mut parts = range_part.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let parse_pair = |raw: &str| -> Option<(usize, usize)> {
        if let Some((a, b)) = raw.split_once(',') {
            Some((a.parse().ok()?, b.parse().ok()?))
        } else {
            Some((raw.parse().ok()?, 1))
        }
    };
    let (old_start, old_count) = parse_pair(old_part)?;
    let (new_start, new_count) = parse_pair(new_part)?;
    Some((old_start, old_count, new_start, new_count))
}

/// Apply a single-hunk rollback directly to in-memory text, preserving line endings and all other
/// edits so the rollback is undoable inside the editor.
pub fn rollback_hunk_in_text(text: &str, hunk: &GutterDiffHunk) -> String {
    if hunk.display_only {
        return text.to_owned();
    }
    let uses_crlf = text.contains("\r\n");
    let eol = if uses_crlf { "\r\n" } else { "\n" };
    let trailing_newline = text.ends_with('\n');
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    if trailing_newline && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let start = hunk.new_start;
    let end = start.saturating_add(hunk.new_count);
    if lines.get(start..end) != Some(hunk.new_lines.as_slice()) {
        return text.to_owned();
    }
    lines.splice(start..end, hunk.old_lines.iter().cloned());
    let mut out = lines.join(eol);
    if trailing_newline && !lines.is_empty() {
        out.push_str(eol);
    }
    out
}

/// Read working-tree Git status per relative file path for coloring the project tree.
pub fn git_status_map(root: &Path) -> BTreeMap<PathBuf, FileGitStatus> {
    const MAX_STATUS_BYTES: usize = 4 * 1024 * 1024;
    let mut map = BTreeMap::new();
    let Ok(mut child) = read_command(root)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=normal"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .git_read_spawn()
    else {
        return map;
    };
    let mut stdout = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        let _ = pipe
            .take((MAX_STATUS_BYTES as u64).saturating_add(1))
            .read_to_end(&mut stdout);
    }
    let truncated = stdout.len() > MAX_STATUS_BYTES;
    if truncated {
        stdout.truncate(MAX_STATUS_BYTES);
        let _ = child.kill();
    }
    let Ok(status) = child.wait() else {
        return map;
    };
    if (!truncated && !status.success()) || stdout.is_empty() {
        return map;
    }
    let mut entries = stdout
        .strip_suffix(b"\0")
        .unwrap_or(&stdout)
        .split(|&b| b == 0);
    while let Some(raw) = entries.next() {
        if raw.len() < 4 || raw[2] != b' ' {
            continue;
        }
        let x = raw[0];
        let y = raw[1];
        let path = match os_string(&raw[3..]) {
            Ok(os) => PathBuf::from(os),
            Err(_) => PathBuf::from(String::from_utf8_lossy(&raw[3..]).as_ref()),
        };
        // Renamed / copied porcelain entries include the original path in the next NUL record.
        if matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C') {
            let _ = entries.next();
        }
        let status = if matches!(x, b'U')
            || matches!(y, b'U')
            || (x == b'A' && y == b'A')
            || (x == b'D' && y == b'D')
        {
            FileGitStatus::Conflicted
        } else if x == b'?' && y == b'?' {
            FileGitStatus::Untracked
        } else if x == b'A' && y == b' ' {
            FileGitStatus::Added
        } else if x == b'D' || y == b'D' {
            continue;
        } else {
            FileGitStatus::Modified
        };
        map.insert(path, status);
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_rename_waits_for_brief_read_and_never_replaces_a_new_destination() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let src = root.join("draft.txt");
        let dst = root.join("moved.txt");
        fs::write(&src, b"draft").unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&src)
            .unwrap();
        assert!(move_without_replacing(&src, &dst).is_err());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(40));
                drop(reader);
            });
            rename_entry(&root, Path::new("draft.txt"), Path::new("moved.txt")).unwrap();
        });
        // Simulate a destination created between validation and the OS move.
        fs::write(&src, b"new").unwrap();
        assert!(move_without_replacing(&dst, &src).is_err());
        assert_eq!(fs::read(&src).unwrap(), b"new");
        assert_eq!(fs::read(&dst).unwrap(), b"draft");
    }

    #[test]
    fn file_crud_and_security_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();

        create_dir(&root, Path::new("src/nested")).unwrap();
        create_file(&root, Path::new("src/nested/hello.rs")).unwrap();
        ProjectFileSave {
            path: "src/nested/hello.rs".into(),
            expected: FileVersion::of(b""),
            content: "fn main() {}\n".into(),
        }
        .write(&root)
        .unwrap();
        assert!(create_file(&root, Path::new("src/nested/hello.rs")).is_err());

        let content = read_file(&root, Path::new("src/nested/hello.rs")).unwrap();
        assert_eq!(
            content,
            ProjectFileContent::Text {
                content: "fn main() {}\n".to_owned(),
                total_bytes: 13,
                truncated: false,
                encoding: TextEncoding::Utf8,
            }
        );

        rename_entry(
            &root,
            Path::new("src/nested/hello.rs"),
            Path::new("src/nested/app.rs"),
        )
        .unwrap();
        assert!(root.join("src/nested/app.rs").exists());
        assert!(!root.join("src/nested/hello.rs").exists());

        // Binary detection
        fs::write(root.join("bin.dat"), b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();
        assert!(matches!(
            read_file(&root, Path::new("bin.dat")).unwrap(),
            ProjectFileContent::Binary { .. }
        ));

        // Path traversal & .git protection
        assert!(read_file(&root, Path::new("../outside.txt")).is_err());
        assert!(create_file(&root, Path::new(".git/config")).is_err());
        assert!(delete_entry(&root, Path::new(".git")).is_err());

        delete_entry(&root, Path::new("src/nested/app.rs")).unwrap();
        assert!(!root.join("src/nested/app.rs").exists());
        delete_entry(&root, Path::new("src")).unwrap();
        assert!(!root.join("src").exists());
    }

    #[test]
    fn detects_and_decodes_common_windows_text_encodings_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let source = "中文注释\r\nstd::string value = \"测试\";\r\n";

        let utf8 = root.join("utf8.cpp");
        fs::write(&utf8, source.as_bytes()).unwrap();
        let before = fs::read(&utf8).unwrap();
        assert_eq!(
            read_file(&root, Path::new("utf8.cpp")).unwrap(),
            ProjectFileContent::Text {
                content: source.to_owned(),
                total_bytes: before.len() as u64,
                truncated: false,
                encoding: TextEncoding::Utf8,
            }
        );
        assert_eq!(fs::read(&utf8).unwrap(), before);

        let utf8_bom = root.join("utf8-bom.cpp");
        let mut utf8_bom_bytes = vec![0xef, 0xbb, 0xbf];
        utf8_bom_bytes.extend_from_slice(source.as_bytes());
        fs::write(&utf8_bom, &utf8_bom_bytes).unwrap();
        assert!(matches!(
            read_file(&root, Path::new("utf8-bom.cpp")).unwrap(),
            ProjectFileContent::Text {
                ref content,
                encoding: TextEncoding::Utf8Bom,
                ..
            } if content == source
        ));

        let gbk = root.join("gbk.cpp");
        let (gbk_bytes, _, had_errors) = GBK.encode(source);
        assert!(!had_errors);
        fs::write(&gbk, gbk_bytes.as_ref()).unwrap();
        let gbk_before = fs::read(&gbk).unwrap();
        assert!(matches!(
            read_file(&root, Path::new("gbk.cpp")).unwrap(),
            ProjectFileContent::Text {
                ref content,
                encoding: TextEncoding::Gb18030,
                ..
            } if content == source
        ));
        let (manual, _) =
            read_resolved(&gbk, Path::new("gbk.cpp"), Some(TextEncoding::Gbk)).unwrap();
        assert!(matches!(
            manual,
            ProjectFileContent::Text {
                ref content,
                encoding: TextEncoding::Gbk,
                ..
            } if content == source
        ));
        assert_eq!(fs::read(&gbk).unwrap(), gbk_before);

        let utf16 = root.join("utf16.cpp");
        let utf16_body: Vec<u8> = source
            .encode_utf16()
            .flat_map(|unit| unit.to_le_bytes())
            .collect();
        let mut utf16_bytes = vec![0xff, 0xfe];
        utf16_bytes.extend_from_slice(&utf16_body);
        fs::write(&utf16, &utf16_bytes).unwrap();
        assert!(matches!(
            read_file(&root, Path::new("utf16.cpp")).unwrap(),
            ProjectFileContent::Text {
                ref content,
                encoding: TextEncoding::Utf16Le,
                ..
            } if content == source
        ));

        let utf16_be = root.join("utf16-be.cpp");
        let utf16_be_body: Vec<u8> = source
            .encode_utf16()
            .flat_map(|unit| unit.to_be_bytes())
            .collect();
        let mut utf16_be_bytes = vec![0xfe, 0xff];
        utf16_be_bytes.extend_from_slice(&utf16_be_body);
        fs::write(&utf16_be, &utf16_be_bytes).unwrap();
        assert!(matches!(
            read_file(&root, Path::new("utf16-be.cpp")).unwrap(),
            ProjectFileContent::Text {
                ref content,
                encoding: TextEncoding::Utf16Be,
                ..
            } if content == source
        ));
    }

    #[test]
    fn utf8_preview_stops_before_a_split_character_without_changing_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.txt");
        for (ch, split, bom) in [
            ('é', 1, false),
            ('界', 1, false),
            ('界', 2, false),
            ('🙂', 1, false),
            ('🙂', 2, false),
            ('🙂', 3, true),
            ('界', 3, false),
        ] {
            let mut bytes = if bom { vec![0xef, 0xbb, 0xbf] } else { vec![] };
            let start = bytes.len();
            bytes.extend_from_slice("中文示例\n".as_bytes());
            bytes.resize(MAX_PREVIEW_BYTES - split, b'.');
            bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            bytes.extend_from_slice("后文".as_bytes());
            fs::write(&path, &bytes).unwrap();
            let end = if split == ch.len_utf8() {
                MAX_PREVIEW_BYTES
            } else {
                MAX_PREVIEW_BYTES - split
            };
            let expected = if bom {
                TextEncoding::Utf8Bom
            } else {
                TextEncoding::Utf8
            };
            for manual in [None, Some(expected)] {
                let (preview, detected) =
                    read_resolved(&path, Path::new("preview.txt"), manual).unwrap();
                assert_eq!(detected, Some(expected), "{ch} split at {split}");
                assert_eq!(FileVersion::for_editor(&preview), None);
                let ProjectFileContent::Text {
                    content,
                    truncated: true,
                    total_bytes,
                    ..
                } = preview
                else {
                    panic!("expected a truncated text preview")
                };
                assert_eq!(total_bytes, bytes.len() as u64);
                assert!(
                    content.as_bytes() == &bytes[start..end],
                    "{ch} split at {split}"
                );
            }
            assert!(
                fs::read(&path).unwrap() == bytes,
                "preview changed the file"
            );
        }
    }

    #[test]
    fn utf8_preview_does_not_hide_invalid_or_incomplete_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("other.txt");
        let mut bytes = vec![b'.'; MAX_PREVIEW_BYTES - 1];
        // An incomplete sequence at the real EOF, then an invalid continuation past the cap.
        bytes.push(0xe7);
        for suffix in [&[][..], b"abc"] {
            bytes.extend_from_slice(suffix);
            fs::write(&path, &bytes).unwrap();
            let (_, detected) = read_resolved(&path, Path::new("other.txt"), None).unwrap();
            assert_eq!(detected, Some(TextEncoding::Gb18030));
        }
        // A valid character at the cutoff does not excuse an invalid byte earlier in the file.
        bytes[0] = 0xff;
        bytes[MAX_PREVIEW_BYTES..][..2].copy_from_slice(&[0x95, 0x8c]);
        fs::write(&path, &bytes).unwrap();
        let (_, detected) = read_resolved(&path, Path::new("other.txt"), None).unwrap();
        assert_eq!(detected, Some(TextEncoding::Gb18030));
    }

    #[test]
    fn bomless_utf16_decodes_ascii_and_mixed_text_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = Path::new("sample.cpp");
        for source in [
            "int main() { return 42; }\r\n",
            "ab",
            "\t// 中文 😀\n",
            "a中b文",
        ] {
            for encoding in [TextEncoding::Utf16Le, TextEncoding::Utf16Be] {
                let bytes: Vec<_> = source
                    .encode_utf16()
                    .flat_map(|unit| match encoding {
                        TextEncoding::Utf16Le => unit.to_le_bytes(),
                        _ => unit.to_be_bytes(),
                    })
                    .collect();
                fs::write(root.join(path), &bytes).unwrap();
                let content = read_file(&root, path).unwrap();
                assert_eq!(
                    content,
                    ProjectFileContent::Text {
                        content: source.to_owned(),
                        total_bytes: bytes.len() as u64,
                        truncated: false,
                        encoding,
                    }
                );
                assert_eq!(FileVersion::for_editor(&content), None);
                assert_eq!(fs::read(root.join(path)).unwrap(), bytes);
            }
        }
    }

    #[test]
    fn bomless_utf16_does_not_claim_binary_data_or_plain_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = Path::new("sample.dat");
        for bytes in [
            &b"\0\0\0\0\0\0"[..],
            b"\x01\0\x02\0\x03\0",
            b"a\0b\0c",
            b"a\0b\0\0\0",
            b"a\0\0b",
            b"one\0two\0",
            b"hello\0world\0",
            b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR",
        ] {
            fs::write(root.join(path), bytes).unwrap();
            assert_eq!(
                read_file(&root, path).unwrap(),
                ProjectFileContent::Binary {
                    total_bytes: bytes.len() as u64,
                },
                "{bytes:?}"
            );
        }
        for text in ["", "ordinary text\r\n", "中文 😀"] {
            assert_eq!(
                detect_text_encoding(text.as_bytes(), None),
                Some(TextEncoding::Utf8)
            );
        }
    }

    #[test]
    fn bomless_utf16_respects_the_preview_limit_and_manual_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.txt");
        let bytes = b"A\0".repeat(MAX_PREVIEW_BYTES / 2 + 1);
        fs::write(&path, &bytes).unwrap();
        let (preview, _) = read_resolved(&path, Path::new("long.txt"), None).unwrap();
        assert!(matches!(
            preview,
            ProjectFileContent::Text {
                ref content,
                encoding: TextEncoding::Utf16Le,
                truncated: true,
                total_bytes,
            } if content.len() == MAX_PREVIEW_BYTES / 2 && total_bytes == bytes.len() as u64
        ));
        assert_eq!(FileVersion::for_editor(&preview), None);
        assert_eq!(
            detect_text_encoding(&bytes, Some(TextEncoding::Utf16Be)),
            Some(TextEncoding::Utf16Be)
        );
        assert_eq!(detect_text_encoding(&bytes, Some(TextEncoding::Utf8)), None);
    }

    #[test]
    fn editor_detects_eol_changes_and_never_truncates_a_newer_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("draft.txt");
        let mut save = ProjectFileSave {
            path: "draft.txt".into(),
            expected: FileVersion::of(b"a\r\nb\n"),
            content: "x".into(),
        };
        fs::write(&file, b"a\nb\r\n").unwrap();
        assert!(save.write(dir.path()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"a\nb\r\n");
        fs::write(&file, b"a\r\nb\n").unwrap();
        let first = save.write(dir.path()).unwrap();
        assert_eq!(save.write(dir.path()).unwrap(), first);
        save.content = "y".into();
        assert!(save.write(dir.path()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"x");
        save.expected = first;
        save.content.clear();
        save.write(dir.path()).unwrap();
        assert!(fs::read(&file).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn editor_retry_does_not_wait_for_a_duplicate_file_descriptor_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        fs::write(&path, b"old").unwrap();
        let save = ProjectFileSave {
            path: "draft.txt".into(),
            expected: FileVersion::of(b"old"),
            content: "new".into(),
        };
        let open = || {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap()
        };
        // A duplicate holds the same open file description as a child between
        // fork and exec, without relying on a race with an actual subprocess.
        let file = open();
        let inherited = file.try_clone().unwrap();
        let first = save.write_open(file).unwrap();
        assert_eq!(save.write(dir.path()).unwrap(), first);
        drop(inherited);

        // Early returns on identical content and stale versions also release the lock.
        for contents in [b"new", b"zzz"] {
            fs::write(&path, contents).unwrap();
            let file = open();
            let inherited = file.try_clone().unwrap();
            assert_eq!(save.write_open(file).is_ok(), contents == b"new");
            open().try_lock().unwrap();
            assert_eq!(fs::read(&path).unwrap(), contents);
            drop(inherited);
        }
    }

    #[cfg(unix)]
    #[test]
    fn editor_does_not_replace_a_file_locked_by_another_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.txt");
        fs::write(&path, b"old").unwrap();
        let save = ProjectFileSave {
            path: "draft.txt".into(),
            expected: FileVersion::of(b"old"),
            content: "new".into(),
        };
        let other = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        other.try_lock().unwrap();
        assert!(save.write(dir.path()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        other.unlock().unwrap();
        save.write(dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn editor_concurrent_writers_cannot_both_replace_the_same_version() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("draft.txt");
        fs::write(&file, b"old").unwrap();
        let start = std::sync::Barrier::new(2);
        let write = |content: &str| {
            let save = ProjectFileSave {
                path: "draft.txt".into(),
                expected: FileVersion::of(b"old"),
                content: content.into(),
            };
            start.wait();
            save.write(dir.path())
        };
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(|| write("one"));
            let b = write("two");
            (a.join().unwrap(), b)
        });
        assert_ne!(a.is_ok(), b.is_ok());
        assert_eq!(
            fs::read(&file).unwrap(),
            if a.is_ok() { b"one" } else { b"two" }
        );
    }

    #[test]
    fn parses_gutter_hunks_and_rolls_back_single_hunk() {
        let patch = "\
@@ -2,2 +2,2 @@
-old two
-old three
+new two
+new three
@@ -6,0 +7,1 @@
+added line
";
        let map = parse_unified_zero_hunks(patch.as_bytes());
        assert_eq!(map.hunks.len(), 2);
        assert_eq!(map.line_kinds.get(&1), Some(&GutterDiffKind::Modified));
        assert_eq!(map.line_kinds.get(&2), Some(&GutterDiffKind::Modified));
        assert_eq!(map.line_kinds.get(&6), Some(&GutterDiffKind::Added));

        let current = "one\nnew two\nnew three\nfour\nfive\nsix\nadded line\n";
        let reverted_mod = rollback_hunk_in_text(current, &map.hunks[0]);
        assert_eq!(
            reverted_mod,
            "one\nold two\nold three\nfour\nfive\nsix\nadded line\n"
        );
        let stale = current.replace("new two", "recent edit");
        assert_eq!(rollback_hunk_in_text(&stale, &map.hunks[0]), stale);
        let reverted_add = rollback_hunk_in_text(current, &map.hunks[1]);
        assert_eq!(reverted_add, "one\nnew two\nnew three\nfour\nfive\nsix\n");
    }

    #[cfg(unix)]
    #[test]
    fn delete_entry_removes_directory_symlink_without_deleting_target() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let outside = dir.path().join("outside-target");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("precious.txt"), "do not delete\n").unwrap();

        let root = fs::canonicalize(&root).unwrap();
        let outside = fs::canonicalize(&outside).unwrap();
        symlink(&outside, root.join("link-dir")).unwrap();

        delete_entry(&root, Path::new("link-dir")).unwrap();
        assert!(fs::symlink_metadata(root.join("link-dir")).is_err());
        assert!(outside.is_dir());
        assert_eq!(
            fs::read_to_string(outside.join("precious.txt")).unwrap(),
            "do not delete\n"
        );
    }
}
