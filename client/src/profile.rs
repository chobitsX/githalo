//! A Windows ZIP can select one data folder per executable directory.
//! Resolve it once, before reading preferences. No path probes during render.
use crate::tr;
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, SystemTime},
};

mod migrate;
pub(crate) use migrate::activate;
pub use migrate::{Stage, Transfer};
#[cfg(test)]
mod tests;

const ZIP: &str = "GitHalo.zip-info";
const POINTER: &str = "GitHalo.data.ini";
const DATABASE: &str = "workspace.sqlite3";
const PREFS: &str = "preferences.ini";
const USE_LOCK: &str = ".githalo-use";
const MAX_POINTER: u64 = 32768;
static SESSION: OnceLock<Session> = OnceLock::new();

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Problem {
    Read,
    Write,
    NonEmpty,
    Network,
    Invalid,
    Newer,
    Conflict,
    Busy,
    Changed,
    Cancelled,
    LowSpace,
    Failed,
    Restart,
    Unavailable,
    Overlap,
    Corrupt,
    Managed,
    Same,
}

impl Problem {
    pub fn message(self) -> &'static str {
        match self {
            Self::Read => tr!(DATA_READ_ERROR),
            Self::Write => tr!(DATA_WRITE_ERROR),
            Self::NonEmpty => tr!(DATA_NONEMPTY),
            Self::Network => tr!(DATA_LOCAL_ONLY),
            Self::Invalid => tr!(DATA_INVALID),
            Self::Newer => tr!(DATA_NEWER),
            Self::Conflict => tr!(DATA_CONFLICT),
            Self::Busy => tr!(DATA_BUSY),
            Self::Changed => tr!(DATA_CHANGED),
            Self::Cancelled => tr!(DATA_CANCELLED),
            Self::LowSpace => tr!(DATA_LOW_SPACE),
            Self::Failed => tr!(DATA_TRANSFER_ERROR),
            Self::Restart => tr!(DATA_RESTART_ERROR),
            Self::Unavailable => tr!(DATA_UNAVAILABLE),
            Self::Overlap => tr!(DATA_OVERLAP),
            Self::Corrupt => tr!(DATA_CORRUPT),
            Self::Managed => tr!(DATA_MANAGED),
            Self::Same => tr!(DATA_SAME_LOCATION),
        }
    }
}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind::*;
        match e.kind() {
            StorageFull => Self::LowSpace,
            PermissionDenied | ReadOnlyFilesystem => Self::Write,
            WouldBlock | ResourceBusy => Self::Busy,
            NotFound => Self::Unavailable,
            AlreadyExists => Self::Changed,
            _ => Self::Failed,
        }
    }
}

impl From<rusqlite::Error> for Problem {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode::*;
        match e.sqlite_error_code() {
            Some(DatabaseBusy | DatabaseLocked) => Self::Busy,
            Some(DiskFull) => Self::LowSpace,
            Some(ReadOnly | PermissionDenied) => Self::Write,
            Some(DatabaseCorrupt | NotADatabase) => Self::Corrupt,
            Some(CannotOpen) => Self::Unavailable,
            _ => Self::Invalid,
        }
    }
}

type Result<T> = std::result::Result<T, Problem>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Location {
    System,
    Beside,
    Custom(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub program: PathBuf,
    pub system: PathBuf,
}

impl Paths {
    pub fn root(&self, location: &Location) -> PathBuf {
        match location {
            Location::System => self.system.clone(),
            Location::Beside => self.program.join("GitHaloData"),
            Location::Custom(p) => p.clone(),
        }
    }

    pub fn on_system_drive(&self, location: &Location) -> bool {
        #[cfg(windows)]
        {
            let root = self.root(location);
            static OS_ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
            let system = OS_ROOT.get_or_init(|| std::env::var_os("SystemRoot").map(PathBuf::from));
            drive_letter(&root) == drive_letter(system.as_deref().unwrap_or(&self.system))
        }
        #[cfg(not(windows))]
        {
            matches!(location, Location::System)
        }
    }

    fn read_binding(&self) -> Result<Option<Binding>> {
        let path = self.program.join(POINTER);
        if !present(&path)? {
            return Ok(None);
        }
        let mut s = String::new();
        File::open(path)?
            .take(MAX_POINTER + 1)
            .read_to_string(&mut s)
            .map_err(|_| Problem::Invalid)?;
        if s.len() as u64 > MAX_POINTER {
            return Err(Problem::Invalid);
        }
        Binding::decode(&s).map(Some)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Binding {
    location: Location,
    identity: String,
}

impl Binding {
    fn encode(&self) -> Result<String> {
        let target = match &self.location {
            Location::System => "system",
            Location::Beside => "beside",
            Location::Custom(p) => p.to_str().ok_or(Problem::Invalid)?,
        };
        let text = format!("version=1\nprofile={}\nlocation={target}\n", self.identity);
        if text.len() as u64 > MAX_POINTER || Self::decode(&text)? != *self {
            return Err(Problem::Invalid);
        }
        Ok(text)
    }

    fn decode(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        if lines.next() != Some("version=1") {
            return Err(Problem::Invalid);
        }
        let identity = lines
            .next()
            .and_then(|s| s.strip_prefix("profile="))
            .filter(|s| valid_id(s))
            .ok_or(Problem::Invalid)?
            .to_owned();
        let location = match lines.next().and_then(|s| s.strip_prefix("location=")) {
            Some("system") => Location::System,
            Some("beside") => Location::Beside,
            Some(p) if Path::new(p).is_absolute() && !p.chars().any(char::is_control) => {
                Location::Custom(p.into())
            }
            _ => return Err(Problem::Invalid),
        };
        if lines.next().is_some() {
            return Err(Problem::Invalid);
        }
        Ok(Self { location, identity })
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.as_bytes().iter().all(u8::is_ascii_hexdigit)
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Summary {
    pub repositories: i64,
    pub groups: i64,
    pub modified: Option<SystemTime>,
    identity: Option<String>,
    version: i64,
    stamp: (u64, Option<SystemTime>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub location: Location,
    pub root: PathBuf,
    pub existing: Option<Summary>,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub paths: Paths,
    pub location: Location,
    pub database: PathBuf,
    pub managed: Option<&'static str>,
    binding: Option<Binding>,
}

pub struct Session {
    pub profile: Option<Profile>,
    db: PathBuf,
    // Other processes may read a profile, but a transfer requires sole use.
    lease: Mutex<Option<Lease>>,
}

impl Session {
    pub fn preferences(&self) -> crate::i18n::AppPreferences {
        crate::i18n::AppPreferences::load(&self.db.with_file_name(PREFS))
    }
}

pub fn active() -> Option<&'static Profile> {
    SESSION.get()?.profile.as_ref()
}
pub fn is_zip() -> bool {
    active().is_some()
}
pub fn database() -> Option<&'static Path> {
    Some(&SESSION.get()?.db)
}
pub fn must_exist(path: &Path) -> bool {
    active().is_some_and(|s| s.binding.is_some() && path == s.database)
}
pub fn install(session: Session) {
    assert!(SESSION.set(session).is_ok());
}

#[derive(Debug, Clone)]
pub struct Recovery {
    pub paths: Option<Paths>,
    pub root: PathBuf,
    pub problem: Problem,
}
impl Recovery {
    fn new(paths: Option<Paths>, root: PathBuf, problem: Problem) -> Box<Self> {
        Box::new(Self {
            paths,
            root,
            problem,
        })
    }
}

fn override_db() -> Option<(&'static str, PathBuf)> {
    ["GITHALO_DB", "GIT_CLIENT_DB"]
        .into_iter()
        .find_map(|k| std::env::var_os(k).map(|p| (k, p.into())))
}

/// Called only from the startup worker. The preview harness supplies isolated
/// roots. Windows applications resolve both paths from the OS.
pub fn discover(paths: Paths) -> std::result::Result<Session, Box<Recovery>> {
    discover_with(paths, override_db())
}

fn discover_with(
    paths: Paths,
    managed: Option<(&'static str, PathBuf)>,
) -> std::result::Result<Session, Box<Recovery>> {
    let marker = paths.program.join(ZIP);
    let zip = match present(&marker) {
        Ok(false) => false,
        Ok(true) => {
            let mut buffer = [0u8; 14];
            let valid = File::open(&marker)
                .and_then(|mut f| f.read_exact(&mut buffer))
                .is_ok()
                && &buffer == b"GitHalo ZIP v1";
            if !valid && managed.is_none() {
                return Err(Recovery::new(None, marker, Problem::Invalid));
            }
            valid
        }
        Err(_) if managed.is_some() => false,
        Err(e) => return Err(Recovery::new(None, marker, e)),
    };
    if !zip || managed.is_some() {
        let db = managed
            .as_ref()
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| paths.system.join(DATABASE));
        let lease = if db.file_name().is_some_and(|name| name == DATABASE)
            && let Some(dir) = db.parent().filter(|p| !p.as_os_str().is_empty())
        {
            if managed.is_none() {
                fs::create_dir_all(dir)
                    .map_err(|e| Recovery::new(None, dir.to_owned(), e.into()))?;
            }
            if dir.is_dir() {
                Some(shared(dir).map_err(|e| Recovery::new(None, dir.to_owned(), e))?)
            } else {
                None
            }
        } else {
            None
        };
        let profile = zip.then(|| Profile {
            paths,
            location: Location::System,
            database: db.clone(),
            managed: managed.map(|v| v.0),
            binding: None,
        });
        return Ok(Session {
            profile,
            db,
            lease: Mutex::new(lease),
        });
    }
    let binding = paths
        .read_binding()
        .map_err(|e| Recovery::new(Some(paths.clone()), paths.program.join(POINTER), e))?;
    let location = binding
        .as_ref()
        .map_or(Location::System, |v| v.location.clone());
    let root = paths.root(&location);
    let open = || -> Result<Lease> {
        if let Some(saved) = &binding {
            check_local(&root)?;
            if !present(&root)? {
                return Err(Problem::Unavailable);
            }
            let lease = shared(&root)?;
            let db = read_db(&root)?;
            let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
            if version > crate::registry::SCHEMA_VERSION {
                return Err(Problem::Newer);
            }
            if fs::metadata(root.join(DATABASE))?.permissions().readonly() {
                return Err(Problem::Write);
            }
            if identity(&db)?.as_ref() != Some(&saved.identity) {
                return Err(Problem::Changed);
            }
            return Ok(lease);
        }
        fs::create_dir_all(&root)?;
        shared(&root)
    };
    let lease = open().map_err(|e| Recovery::new(Some(paths.clone()), root.clone(), e))?;
    let db = root.join(DATABASE);
    let profile = Profile {
        paths,
        location,
        database: db.clone(),
        managed: None,
        binding,
    };
    Ok(Session {
        profile: Some(profile),
        db,
        lease: Mutex::new(Some(lease)),
    })
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if redirected(&meta) => Err(Problem::Overlap),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

#[cfg(windows)]
fn drive_letter(path: &Path) -> Option<u8> {
    use std::path::{Component, Prefix};
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
        _ => None,
    }
}

fn check_local(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.parent().is_none()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Problem::Invalid);
    }
    #[cfg(windows)]
    {
        let disk = drive_letter(path).ok_or(Problem::Network)?;
        let root = [u16::from(disk), 58, 92, 0];
        // SAFETY: root is a NUL-terminated drive root for the duration of the call.
        match unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) } {
            2 | 3 | 6 => {}
            4 => return Err(Problem::Network),
            _ => return Err(Problem::Unavailable),
        }
    }
    let ancestors = path.ancestors().take(257).collect::<Vec<_>>();
    if ancestors.len() > 256 {
        return Err(Problem::Invalid);
    }
    for ancestor in ancestors.into_iter().rev() {
        if !present(ancestor)? && ancestor != path {
            return Err(Problem::Unavailable);
        }
    }
    Ok(())
}

fn lock_file(path: &Path) -> Result<File> {
    present(path)?;
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

struct Lease(File);

impl Drop for Lease {
    fn drop(&mut self) {
        // Closing this handle alone may leave the lock held by a duplicate
        // until a concurrently spawned process has finished exec.
        let _ = self.0.unlock();
    }
}

fn shared(root: &Path) -> Result<Lease> {
    let f = lock_file(&root.join(USE_LOCK))?;
    f.try_lock_shared().map_err(|_| Problem::Busy)?;
    Ok(Lease(f))
}

fn exclusive(path: &Path) -> Result<Lease> {
    let file = lock_file(path)?;
    file.try_lock().map_err(|_| Problem::Busy)?;
    Ok(Lease(file))
}

fn read_db(root: &Path) -> Result<Connection> {
    let path = root.join(DATABASE);
    if !present(&path)? {
        return Err(Problem::Unavailable);
    }
    for file in [
        PREFS,
        "workspace.sqlite3-wal",
        "workspace.sqlite3-shm",
        "workspace.sqlite3-journal",
    ] {
        present(&root.join(file))?;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(300))?;
    db.pragma_update(None, "trusted_schema", false)?;
    Ok(db)
}

fn identity(db: &Connection) -> Result<Option<String>> {
    if !db.table_exists(None, "githalo_profile")? {
        return Ok(None);
    }
    let id: String = db.query_row(
        "SELECT identity FROM githalo_profile WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    if !valid_id(&id) {
        return Err(Problem::Invalid);
    }
    Ok(Some(id))
}

fn catalog(db: &Connection) -> Result<(i64, i64, i64)> {
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version > crate::registry::SCHEMA_VERSION {
        return Err(Problem::Newer);
    }
    if version < 1 {
        return Err(Problem::Invalid);
    }
    for table in [
        "worktrees",
        "groups",
        "group_members",
        "board_preferences",
        "fetch_successes",
    ] {
        if !db.table_exists(None, table)? {
            return Err(Problem::Invalid);
        }
    }
    db.prepare("SELECT id, root, path_revision FROM worktrees LIMIT 0")?;
    let repos = db.query_row("SELECT count(*) FROM worktrees", [], |r| r.get(0))?;
    let groups = db.query_row("SELECT count(*) FROM groups", [], |r| r.get(0))?;
    Ok((repos, groups, version))
}

fn summary(root: &Path) -> Result<Summary> {
    let db = read_db(root)?;
    let (repositories, groups, version) = catalog(&db)?;
    let identity = identity(&db)?;
    let meta = fs::metadata(root.join(DATABASE))?;
    let modified = meta.modified().ok();
    let stamp = fs::metadata(root.join(PREFS))
        .map(|m| (m.len(), m.modified().ok()))
        .unwrap_or_default();
    Ok(Summary {
        repositories,
        groups,
        modified,
        identity,
        version,
        stamp,
    })
}

fn same_or_under(child: &Path, parent: &Path) -> bool {
    #[cfg(windows)]
    {
        let normalize = |p: &Path| {
            PathBuf::from(
                crate::platform::display_path(p)
                    .to_string_lossy()
                    .to_lowercase(),
            )
        };
        normalize(child).starts_with(normalize(parent))
    }
    #[cfg(not(windows))]
    {
        child.starts_with(parent)
    }
}

fn resolved(root: &Path) -> Result<PathBuf> {
    if present(root)? {
        return Ok(root.canonicalize()?);
    }
    let parent = root.parent().ok_or(Problem::Invalid)?;
    Ok(parent
        .canonicalize()?
        .join(root.file_name().ok_or(Problem::Invalid)?))
}

impl Paths {
    pub fn inspect(
        &self,
        location: Location,
        source: Option<&Path>,
        existing_only: bool,
    ) -> Result<Target> {
        let location = if let Location::Custom(path) = &location {
            let beside = self.root(&Location::Beside);
            let matches = |other: &Path| same_or_under(path, other) && same_or_under(other, path);
            if matches(&beside) {
                Location::Beside
            } else if matches(&self.system) {
                Location::System
            } else {
                location
            }
        } else {
            location
        };
        let root = self.root(&location);
        check_local(&root)?;
        let real = resolved(&root)?;
        if let Some(current) = source {
            let current = current.canonicalize()?;
            if same_or_under(&real, &current) && same_or_under(&current, &real) {
                return Err(Problem::Same);
            }
            if same_or_under(&real, &current) || same_or_under(&current, &real) {
                return Err(Problem::Overlap);
            }
        }
        if same_or_under(&self.program.canonicalize()?, &real) {
            return Err(Problem::Overlap);
        }
        let existing = if present(&root.join(DATABASE))? {
            Some(summary(&root)?)
        } else {
            if existing_only {
                return Err(Problem::Invalid);
            }
            if present(&root)? {
                for item in fs::read_dir(&root)? {
                    if item?.file_name() != USE_LOCK {
                        return Err(Problem::NonEmpty);
                    }
                }
            }
            None
        };
        let parent = if root.exists() {
            &root
        } else {
            root.parent().ok_or(Problem::Invalid)?
        };
        // Only run after the user has selected a target.
        tempfile::Builder::new()
            .prefix(".githalo-probe-")
            .tempfile_in(parent)?;
        tempfile::Builder::new()
            .prefix(".githalo-probe-")
            .tempfile_in(&self.program)?;
        Ok(Target {
            location,
            root,
            existing,
        })
    }
}

impl Profile {
    pub fn inspect(&self, location: Location, existing_only: bool) -> Result<Target> {
        if self.managed.is_some() {
            return Err(Problem::Managed);
        }
        self.paths
            .inspect(location, self.database.parent(), existing_only)
    }
}
