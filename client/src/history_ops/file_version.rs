//! A single regular file from a commit. Export reads raw bytes. Restore applies
//! Git's checkout filters but never asks Git to update the index or a pathspec.
use super::{ChangesHead, Checkout, WorktreeIdentity};
use crate::{git, platform::git_path, tr, tr_format, worktree::WorktreeTarget};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File, Permissions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

const MAX_BYTES: usize = 256 * 1024 * 1024;
const METADATA_LIMIT: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileVersion {
    pub target: WorktreeTarget,
    pub commit: String,
    pub path: PathBuf,
    pub blob: String,
    pub executable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreState {
    Missing,
    Clean,
    Modified,
    Untracked,
    Identical,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RestoreReview {
    file: FileVersion,
    identity: WorktreeIdentity,
    head: ChangesHead,
    index: Vec<u8>,
    local: Option<Fingerprint>,
    size: usize,
    state: RestoreState,
}

#[derive(Debug, PartialEq, Eq)]
struct Fingerprint {
    permissions: Permissions,
    digest: [u8; 32],
}

fn unsafe_path() -> String {
    tr!(SNAPSHOT_UNSAFE_PATH).into()
}

fn changed() -> String {
    tr!(SNAPSHOT_CHANGED).into()
}

fn limit() -> String {
    tr!(SNAPSHOT_SIZE_LIMIT).into()
}

fn io_error(path: &Path, e: io::Error) -> String {
    tr_format!(FileFailedSaveFile, relative = path.display(), e)
}

fn reserved(part: &std::ffi::OsStr) -> bool {
    let name = part.to_string_lossy();
    #[cfg(windows)]
    if name.contains(':') || name.ends_with(['.', ' ']) {
        return true;
    }
    let name = name.trim_end_matches(['.', ' ']);
    name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case("git~1")
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            #[cfg(windows)]
            if crate::platform::is_directory_link(&m) {
                return Err(unsafe_path());
            }
            if m.is_symlink() {
                return Err(unsafe_path());
            }
            Ok(Some(m))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(tr_format!(FileCannotAccess, relative = path.display(), e)),
    }
}

// Recheck raw bytes even if the Git status, file length and timestamp
// still look identical. Never load the file or the blob into the UI.
fn fingerprint(path: &Path, live: &impl Fn() -> bool) -> Result<Option<Fingerprint>, String> {
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.permissions().readonly() {
        return Err(unsafe_path());
    }
    if meta.len() > MAX_BYTES as u64 {
        return Err(limit());
    }
    let read_error = |e| tr_format!(FileFailedReadRelativeE, relative = path.display(), e);
    let file = File::open(path).map_err(read_error)?;
    fingerprint_open(path, &file, live).map(Some)
}

fn fingerprint_open(
    path: &Path,
    mut file: &File,
    live: &impl Fn() -> bool,
) -> Result<Fingerprint, String> {
    let read_error = |e| tr_format!(FileFailedReadRelativeE, relative = path.display(), e);
    let meta = file.metadata().map_err(read_error)?;
    if !meta.is_file() {
        return Err(unsafe_path());
    }
    let mut digest = Sha256::new();
    let mut buf = [0; 64 * 1024];
    let mut total = 0;
    loop {
        if !live() {
            return Err(tr!(SNAPSHOT_CHECK_FAILED).into());
        }
        let count = file.read(&mut buf).map_err(read_error)?;
        if count == 0 {
            break;
        }
        total += count;
        if total > MAX_BYTES {
            return Err(limit());
        }
        digest.update(&buf[..count]);
    }
    if total as u64 != meta.len() {
        return Err(changed());
    }
    let current = metadata(path)?.ok_or_else(changed)?;
    if current.len() != meta.len() || current.modified().ok() != meta.modified().ok() {
        return Err(changed());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if current.ino() != meta.ino() || current.dev() != meta.dev() {
            return Err(changed());
        }
    }
    Ok(Fingerprint {
        permissions: meta.permissions(),
        digest: digest.finalize().into(),
    })
}

fn query(cmd: Command, live: &(impl Fn() -> bool + Sync)) -> Result<Vec<u8>, String> {
    git::read_process::read_bounded(cmd, None, METADATA_LIMIT, live)
        .filter(|out| out.len() <= METADATA_LIMIT)
        .ok_or_else(|| tr!(SNAPSHOT_CHECK_FAILED).into())
}

impl FileVersion {
    // A tree row is only a hint. Match the exact mode, object and unquoted path
    // in the specified commit before trusting it, even for cached rows.
    fn verify(
        &self,
        checkout: &Checkout,
        live: &(impl Fn() -> bool + Sync),
    ) -> Result<usize, String> {
        if !git::is_oid(self.commit.as_bytes())
            || !git::is_oid(self.blob.as_bytes())
            || self.path.file_name().is_none()
            || self
                .path
                .components()
                .any(|p| !matches!(p, Component::Normal(name) if !reserved(name)))
        {
            return Err(unsafe_path());
        }
        let path = git_path(&self.path);
        let mut cmd = checkout.command();
        cmd.args(["ls-tree", "-lz", "--full-tree", &self.commit, "--"])
            .arg(&path);
        let row = query(cmd, live)?;
        let (info, name) = row
            .strip_suffix(&[0])
            .and_then(|r| git::split_at_byte(r, b'\t'))
            .ok_or_else(changed)?;
        let mode = if self.executable { "100755" } else { "100644" };
        let mut parts = std::str::from_utf8(info)
            .map_err(|_| changed())?
            .split_ascii_whitespace();
        if git::os_string(name)? != *path
            || parts.next() != Some(mode)
            || parts.next() != Some("blob")
            || parts.next() != Some(&self.blob)
        {
            return Err(changed());
        }
        let size = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or_else(changed)?;
        if size > MAX_BYTES {
            return Err(limit());
        }
        Ok(size)
    }

    // Do not traverse symlinks, junctions or another repository. Only create
    // missing ancestors on an explicitly confirmed restore.
    fn parent_dir(&self, create: bool) -> Result<PathBuf, String> {
        let mut dir = self.target.root.clone();
        for part in self.path.parent().ok_or_else(unsafe_path)?.components() {
            dir.push(part);
            match metadata(&dir)? {
                Some(m) if !m.is_dir() => return Err(unsafe_path()),
                None if create => fs::create_dir(&dir).map_err(|e| io_error(&dir, e))?,
                None => {
                    dir.pop();
                    break;
                }
                _ => {}
            }
            if metadata(&dir.join(".git"))?.is_some() {
                return Err(unsafe_path());
            }
        }
        Ok(dir)
    }

    fn index_entry(
        &self,
        checkout: &Checkout,
        live: &(impl Fn() -> bool + Sync),
    ) -> Result<Vec<u8>, String> {
        let mut cmd = checkout.command();
        cmd.args(["ls-files", "-svz", "--"])
            .arg(git_path(&self.path));
        query(cmd, live)
    }

    pub fn review_restore(&self, live: impl Fn() -> bool + Sync) -> Result<RestoreReview, String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let active = || live() && Instant::now() < deadline;
        if !active() {
            return Err(changed());
        }
        let checkout = Checkout::read(&self.target)?;
        let size = self.verify(&checkout, &active)?;
        self.parent_dir(false)?;
        let dest = self.target.root.join(&self.path);
        checkout.ensure_idle()?;
        let head = checkout.head()?;
        let path = git_path(&self.path);
        let index = self.index_entry(&checkout, &active)?;
        // A directory pathspec can match multiple entries. Reject those,
        // conflicts, sparse entries and special files, even if absent on disk.
        let tracked = if index.is_empty() {
            None
        } else {
            let (info, name) = index
                .strip_suffix(&[0])
                .and_then(|r| git::split_at_byte(r, b'\t'))
                .ok_or_else(unsafe_path)?;
            let fields = info.split(|b| *b == b' ').collect::<Vec<_>>();
            if git::os_string(name)? != *path
                || fields.len() != 4
                || fields[0] != b"H"
                || !matches!(fields[1], b"100644" | b"100755")
                || fields[3] != b"0"
            {
                return Err(unsafe_path());
            }
            Some((git::object_id(fields[2])?, fields[1] == b"100755"))
        };
        let local = fingerprint(&dest, &active)?;
        let state = match (&local, tracked) {
            (None, _) => RestoreState::Missing,
            (Some(_), None) => RestoreState::Untracked,
            (Some(file), Some((staged, executable))) => {
                // Hash through Git to respect attributes such as text/eol.
                let mut cmd = checkout.command();
                cmd.args(["hash-object", "--"]).arg(path);
                let oid = git::object_id(git::line_content(&query(cmd, &active)?)?)?;
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    file.permissions.mode() & 0o100 != 0
                };
                #[cfg(not(unix))]
                let mode = {
                    let _ = file;
                    executable
                };
                if oid == self.blob && mode == self.executable {
                    RestoreState::Identical
                } else if oid == staged && mode == executable {
                    RestoreState::Clean
                } else {
                    RestoreState::Modified
                }
            }
        };
        Ok(RestoreReview {
            file: self.clone(),
            identity: checkout.identity,
            head,
            index,
            local,
            size,
            state,
        })
    }

    fn extract(
        &self,
        checkout: &Checkout,
        dest: &Path,
        raw: bool,
        size: usize,
    ) -> Result<NamedTempFile, String> {
        let mut cmd = checkout.command();
        if raw {
            cmd.args(["cat-file", "blob", &self.blob]);
        } else {
            let mut path = OsString::from("--path=");
            path.push(git_path(&self.path));
            cmd.args(["cat-file", "--filters"])
                .arg(path)
                .arg(&self.blob);
        }
        let dir = if raw {
            dest.parent().ok_or_else(unsafe_path)?.to_owned()
        } else {
            self.parent_dir(false)?
        };
        let mut tmp = NamedTempFile::new_in(&dir).map_err(|e| io_error(dest, e))?;
        let deadline = Instant::now() + Duration::from_secs(60);
        let written = git::read_process::copy_bounded(cmd, tmp.as_file_mut(), MAX_BYTES, &|| {
            Instant::now() < deadline
        })
        .ok_or_else(|| tr!(SNAPSHOT_EXTRACT_FAILED).to_owned())?;
        if written > MAX_BYTES {
            return Err(limit());
        }
        if raw && written != size {
            return Err(changed());
        }
        Ok(tmp)
    }

    pub fn save_as(&self, dest: &Path) -> Result<(), String> {
        let checkout = Checkout::read(&self.target)?;
        let deadline = Instant::now() + Duration::from_secs(20);
        let live = || Instant::now() < deadline;
        let size = self.verify(&checkout, &live)?;
        let parent = dest
            .parent()
            .ok_or_else(unsafe_path)?
            .canonicalize()
            .map_err(|e| io_error(dest, e))?;
        let dest = parent.join(dest.file_name().ok_or_else(unsafe_path)?);
        if dest
            .components()
            .any(|p| matches!(p, Component::Normal(n) if reserved(n)))
            || dest.starts_with(&checkout.identity.git_dir)
        {
            return Err(unsafe_path());
        }
        let before = fingerprint(&dest, &live)?;
        // The save dialog must not bypass the restore review for the source path.
        if dest == self.target.root.join(&self.path)
            || (before.is_some() && dest.starts_with(&self.target.root))
        {
            return Err(tr!(SNAPSHOT_USE_RESTORE).into());
        }
        let tmp = self.extract(&checkout, &dest, true, size)?;
        publish(tmp, &dest, before.as_ref(), false)
    }
}

impl RestoreReview {
    pub fn file(&self) -> &FileVersion {
        &self.file
    }
    pub fn state(&self) -> RestoreState {
        self.state
    }
    pub fn size(&self) -> usize {
        self.size
    }

    pub fn restore(&self) -> Result<(), String> {
        if self.state == RestoreState::Identical {
            return Err(changed());
        }
        let checkout = Checkout::read(&self.file.target)?;
        if checkout.identity != self.identity {
            return Err(changed());
        }
        checkout.ensure_idle()?;
        let dest = self.file.target.root.join(&self.file.path);
        let tmp = self.file.extract(&checkout, &dest, false, self.size)?;
        // Filters may take time. Validate the checkout and exact stage-zero
        // entry after streaming. No second clean filter is needed: publish
        // compares the raw local bytes while holding the writer lock.
        checkout.ensure_idle()?;
        checkout.verify_head(&self.head)?;
        let deadline = Instant::now() + Duration::from_secs(20);
        if self
            .file
            .index_entry(&checkout, &|| Instant::now() < deadline)?
            != self.index
        {
            return Err(changed());
        }
        self.file.parent_dir(self.local.is_none())?;
        publish(tmp, &dest, self.local.as_ref(), self.file.executable)
    }
}

fn publish(
    tmp: NamedTempFile,
    dest: &Path,
    before: Option<&Fingerprint>,
    executable: bool,
) -> Result<(), String> {
    // Serialize with editor saves. A missing destination uses an exclusive
    // create instead, so a file appearing after review always wins.
    let handle;
    #[cfg(unix)]
    let _lock;
    if let Some(expected) = before {
        if !metadata(dest)?.is_some_and(|m| m.is_file()) {
            return Err(changed());
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
            options.share_mode(FILE_SHARE_READ);
        }
        handle = options.open(dest).map_err(|e| io_error(dest, e))?;
        #[cfg(unix)]
        {
            _lock =
                crate::project_files::SaveLock::acquire(&handle).map_err(|e| io_error(dest, e))?;
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        if fingerprint_open(dest, &handle, &|| Instant::now() < deadline)? != *expected {
            return Err(changed());
        }
        // MoveFileExW can reject replacement while the destination is open,
        // even with FILE_SHARE_DELETE. Keep the file protected through the
        // comparison, then release our handle immediately before persist.
        #[cfg(windows)]
        drop(handle);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let access = before.map_or(0o600, |f| f.permissions.mode() & 0o666);
        let mode = if executable {
            access | ((access & 0o444) >> 2)
        } else {
            access
        };
        tmp.as_file()
            .set_permissions(Permissions::from_mode(mode))
            .map_err(|e| io_error(dest, e))?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    let result = if before.is_some() {
        tmp.persist(dest)
    } else {
        tmp.persist_noclobber(dest)
    };
    result.map(|_| ()).map_err(|e| io_error(dest, e.error))
}
