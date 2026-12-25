//! History avatars. Only address normalization belongs on the render thread.
//! Local overrides and opt-in downloads are stored separately by email digest.

pub mod hosting;

use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
const THUMBNAIL_LIMIT: usize = 128 * 1024;
const MAX_DOWNLOADS: usize = 512;
const MAX_CACHE_BYTES: u64 = 32 * 1024 * 1024;
static CACHE_WRITES: Mutex<u32> = Mutex::new(0);
use tempfile::NamedTempFile;

/// Square thumbnail size in pixels, also requested from each provider.
const EDGE: u32 = 128;
/// Maximum encoded bytes accepted from local files and network responses.
const LOCAL_LIMIT: usize = 8 * 1024 * 1024;
const REMOTE_LIMIT: usize = 1024 * 1024;
/// Revalidate cached downloads after one week, keeping the old image on failure.
pub const REFRESH: Duration = Duration::from_secs(7 * 86400);

/// A validated, normalized author email. Only its digest is used for file names.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Author(String);

/// Local pictures take precedence across repositories until explicitly removed.
pub struct Picture {
    pub png: Vec<u8>,
    /// Already decoded on the worker. Keep the original PNG for exports.
    pub bgra: image::RgbaImage,
    pub local: bool,
}

impl Picture {
    fn prepare(png: Vec<u8>, pixels: &image::RgbaImage, local: bool) -> Self {
        // 64 px covers the 17-23 px list, details and picker at 2x scale.
        let mut bgra = image::imageops::thumbnail(pixels, 64, 64);
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Self { png, bgra, local }
    }
}

impl Author {
    /// Trim and lowercase an address. Missing or malformed identities keep initials.
    pub fn new(email: &str) -> Option<Self> {
        if email.len() > 320 {
            return None;
        }
        let email = email.trim();
        let (user, host) = email.split_once('@')?;
        if user.is_empty()
            || host.is_empty()
            || host.contains('@')
            || email.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        Some(Self(email.to_lowercase()))
    }

    pub fn address(&self) -> &str {
        &self.0
    }

    pub fn github_address(&self) -> bool {
        self.0.ends_with("@users.noreply.github.com")
    }

    /// GitHub numeric IDs survive renames. A malformed noreply identity must
    /// never be interpolated into a URL or sent to a different provider.
    fn provider(&self, digest: &str) -> Option<String> {
        let Some(login) = self.0.strip_suffix("@users.noreply.github.com") else {
            return Some(format!(
                "https://www.gravatar.com/avatar/{digest}?s={EDGE}&d=404"
            ));
        };
        let (id, name) = match login.split_once('+') {
            Some((id, name)) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) => {
                (Some(id), name)
            }
            Some(_) => return None,
            None => (None, login),
        };
        let name = name.strip_suffix("[bot]").unwrap_or(name);
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return None;
        }
        let path = id.map_or_else(|| name.to_owned(), |id| format!("u/{id}"));
        Some(format!(
            "https://avatars.githubusercontent.com/{path}?s={EDGE}"
        ))
    }

    /// Resolve this author's files in the active profile, including GITHALO_DB overrides.
    pub fn files(&self) -> Files {
        let root = crate::workspace::database_path().with_file_name("avatars");
        Files::new(&root, self)
    }
}

/// Construct and use paths on background workers, never from a history paint.
pub struct Files {
    local: PathBuf,
    cache: PathBuf,
    url: Option<String>,
}

impl Files {
    fn new(root: &Path, author: &Author) -> Self {
        let digest = format!("{:x}", Sha256::digest(&author.0));
        let filename = format!("{digest}.png");
        Self {
            local: root.join("local").join(&filename),
            cache: root.join("cache").join(&filename),
            url: author.provider(&digest),
        }
    }

    /// The same cancellation token covers consent, transfer and cache publication.
    pub fn load(
        &self,
        online: bool,
        refresh: bool,
        cancel: &Arc<AtomicBool>,
    ) -> io::Result<Option<Picture>> {
        self.resolve_with(online, refresh, cancel, |url| {
            crate::updater::fetch_avatar(url, REMOTE_LIMIT, cancel)
        })
    }

    fn resolve_with(
        &self,
        online: bool,
        refresh: bool,
        cancel: &AtomicBool,
        fetch: impl FnOnce(&str) -> Option<Vec<u8>>,
    ) -> io::Result<Option<Picture>> {
        check_live(cancel)?;
        match read_thumbnail(&self.local, true) {
            Ok(picture) => return Ok(Some(picture)),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            // A broken local override is never consent to contact a provider.
            Err(e) => return Err(e),
        }
        if !online {
            return Ok(None);
        }
        let cached = read_thumbnail(&self.cache, false).ok();
        if !refresh
            && cached.is_some()
            && fs::metadata(&self.cache)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < REFRESH))
        {
            return Ok(cached);
        }
        check_live(cancel)?;
        let bytes = self.url.as_deref().and_then(fetch);
        check_live(cancel)?;
        let Some(picture) = bytes.and_then(|b| thumbnail(&b, false).ok()) else {
            // A failed explicit refresh must be reported; UI keeps the existing image.
            return Ok(if refresh { None } else { cached });
        };
        check_live(cancel)?;
        let _ = store_download(&self.cache, &picture.png, cancel);
        check_live(cancel)?;
        Ok(Some(picture))
    }

    #[cfg(test)]
    fn resolve(
        &self,
        online: bool,
        refresh: bool,
        fetch: impl FnOnce(&str) -> Option<Vec<u8>>,
    ) -> Option<Picture> {
        self.resolve_with(online, refresh, &AtomicBool::new(false), fetch)
            .unwrap()
    }

    /// Replace this override only after a selected PNG has decoded successfully.
    pub fn set_local(&self, path: &Path) -> io::Result<Picture> {
        if !path.is_file() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take((LOCAL_LIMIT + 1) as u64)
            .read_to_end(&mut bytes)?;
        self.set_local_bytes(&bytes)
    }

    /// Save a copy of a selected project picture, not a persistent link.
    pub fn set_local_bytes(&self, bytes: &[u8]) -> io::Result<Picture> {
        if bytes.len() > LOCAL_LIMIT || image::guess_format(bytes).ok() != Some(ImageFormat::Png) {
            return Err(ErrorKind::InvalidData.into());
        }
        let picture = thumbnail(bytes, true)?;
        save(&self.local, &picture.png)?;
        Ok(picture)
    }

    /// Forget this author's override. The originally selected file is never modified.
    pub fn remove_local(&self) -> io::Result<()> {
        match fs::remove_file(&self.local) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn check_live(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

// Revalidate files even when their names and timestamps look correct.
fn read_thumbnail(path: &Path, local: bool) -> io::Result<Picture> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > THUMBNAIL_LIMIT as u64 {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((THUMBNAIL_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > THUMBNAIL_LIMIT {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(EDGE);
    limits.max_image_height = Some(EDGE);
    limits.max_alloc = Some(2 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| ErrorKind::InvalidData)?;
    if image.width() != EDGE || image.height() != EDGE {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(Picture::prepare(bytes, &image.into_rgba8(), local))
}

// Only the download directory is managed. Never remove overrides or unrelated files.
fn prune(dir: &Path, clear: bool) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if !m.is_dir() => return Err(ErrorKind::InvalidInput.into()),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        _ => {}
    }
    let mut entries = Vec::new();
    let mut bytes = 0u64;
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        let Some(key) = name.to_str().and_then(|s| s.strip_suffix(".png")) else {
            continue;
        };
        if key.len() != 64
            || !key.bytes().all(|c| c.is_ascii_hexdigit())
            || !item.file_type()?.is_file()
        {
            continue;
        }
        if clear {
            fs::remove_file(item.path())?;
            continue;
        }
        let m = item.metadata()?;
        bytes = bytes.saturating_add(m.len());
        entries.push((m.modified().ok(), m.len(), item.path()));
        if entries.len() > MAX_DOWNLOADS * 2 {
            break;
        }
    }
    entries.sort_unstable_by_key(|entry| entry.0);
    let mut count = entries.len();
    for (_, size, path) in entries {
        if count <= MAX_DOWNLOADS && bytes <= MAX_CACHE_BYTES {
            break;
        }
        fs::remove_file(path)?;
        count -= 1;
        bytes = bytes.saturating_sub(size);
    }
    Ok(())
}

fn store_download(path: &Path, png: &[u8], cancel: &AtomicBool) -> io::Result<()> {
    let mut writes = CACHE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    check_live(cancel)?;
    let dir = path.parent().ok_or(ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(png)?;
    check_live(cancel)?;
    tmp.persist(path).map_err(|e| e.error)?;
    // Amortize housekeeping. At most 15 thumbnails accrue between sweeps.
    if *writes == 0 {
        prune(dir, false)?;
    }
    *writes = (*writes + 1) % 16;
    Ok(())
}

/// Remove downloaded thumbnails without touching user-selected PNG files.
pub fn clear_downloads() -> io::Result<()> {
    let _guard = CACHE_WRITES.lock().unwrap_or_else(|e| e.into_inner());
    prune(
        &crate::workspace::database_path()
            .with_file_name("avatars")
            .join("cache"),
        true,
    )
}

/// Decode only the first frame. Crop before resizing so a very wide source
/// cannot force a huge intermediate allocation. The PNG contains no metadata.
fn thumbnail(bytes: &[u8], local: bool) -> io::Result<Picture> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| ErrorKind::InvalidData)?;
    let (w, h) = (image.width(), image.height());
    let edge = w.min(h);
    if edge == 0 {
        return Err(ErrorKind::InvalidData.into());
    }
    let square = image.crop_imm((w - edge) / 2, (h - edge) / 2, edge, edge);
    let mut png = Cursor::new(Vec::new());
    let pixels = square.thumbnail_exact(EDGE, EDGE).into_rgba8();
    pixels
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|_| ErrorKind::InvalidData)?;
    Ok(Picture::prepare(png.into_inner(), &pixels, local))
}

/// Commit a complete thumbnail atomically, leaving any previous portrait intact on error.
pub fn save(path: &Path, png: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or(ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(png)?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(red: u8) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 6, image::Rgba([red, 10, 20, 255]))
            .write_to(&mut bytes, ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn provider_uses_only_a_github_identity_or_gravatar_digest() {
        let dir = tempfile::tempdir().unwrap();
        let files = |email: &str| Files::new(dir.path(), &Author::new(email).unwrap());
        assert!(Author::new("missing").is_none());
        assert!(Author::new("A@B@C").is_none());
        assert!(Author::new(" @example.org").is_none());
        let alice = files(" Alice@Example.ORG ");
        assert_eq!(alice.cache, files("alice@example.org").cache);
        assert_eq!(
            alice.url.unwrap(),
            format!(
                "https://www.gravatar.com/avatar/{:x}?s=128&d=404",
                Sha256::digest(b"alice@example.org")
            )
        );
        for (name, path) in [
            ("octo-cat", "octo-cat"),
            ("123+User", "u/123"),
            ("123+cat[bot]", "u/123"),
            ("cat[bot]", "cat"),
        ] {
            assert_eq!(
                files(&format!("{name}@users.noreply.github.com"))
                    .url
                    .unwrap(),
                format!("https://avatars.githubusercontent.com/{path}?s=128")
            );
        }
        for bad in ["../bob", "123+../bob", "[bot]", "abc+name"] {
            assert!(
                files(&format!("{bad}@users.noreply.github.com"))
                    .url
                    .is_none()
            );
        }
    }

    #[test]
    fn offline_and_cached_lookups_never_contact_a_provider() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path(), &Author::new("alice@example.org").unwrap());
        let blocked = |_: &str| -> Option<Vec<u8>> { panic!("unexpected network request") };
        assert!(files.resolve(false, true, blocked).is_none());
        assert!(files.resolve(true, false, |_| None).is_none());
        let first = files.resolve(true, false, |_| Some(png(10))).unwrap();
        assert!(!first.local);
        assert_eq!(first.bgra.dimensions(), (64, 64));
        assert_eq!(first.bgra.get_pixel(1, 1).0, [20, 10, 10, 255]);
        assert_eq!(
            read_thumbnail(&files.cache, false).unwrap().bgra,
            first.bgra
        );
        let portrait = image::load_from_memory(&first.png).unwrap();
        assert_eq!((portrait.width(), portrait.height()), (EDGE, EDGE));
        assert_eq!(files.resolve(true, false, blocked).unwrap().png, first.png);
        assert!(files.resolve(false, false, blocked).is_none());
        assert!(files.resolve(true, true, |_| Some(vec![0])).is_none());
        assert_eq!(files.resolve(true, false, blocked).unwrap().png, first.png);
        let refreshed = files.resolve(true, true, |_| Some(png(20))).unwrap();
        assert_ne!(refreshed.png, first.png);
        assert_eq!(
            files.resolve(true, false, blocked).unwrap().png,
            refreshed.png
        );
    }

    #[test]
    fn revoked_download_cannot_publish_and_broken_cache_is_repaired() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path(), &Author::new("user@example.invalid").unwrap());
        let token = AtomicBool::new(false);
        assert!(
            files
                .resolve_with(true, false, &token, |_| {
                    token.store(true, Ordering::Release);
                    Some(png(1))
                })
                .is_err()
        );
        assert!(!files.cache.exists());
        save(&files.cache, b"bad").unwrap();
        let good = files.resolve(true, false, |_| Some(png(2))).unwrap();
        assert_eq!(read_thumbnail(&files.cache, false).unwrap().png, good.png);
        save(&files.local, &vec![0; THUMBNAIL_LIMIT + 1]).unwrap();
        assert!(
            files
                .resolve_with(true, false, &AtomicBool::new(false), |_| panic!(
                    "must not send"
                ))
                .is_err()
        );
        assert!(Author::new(&format!("{}@a.test", "x".repeat(512))).is_none());
    }

    #[test]
    fn cache_maintenance_preserves_unrelated_files_and_local_choices() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path(), &Author::new("test@example.invalid").unwrap());
        let cache = files.cache.parent().unwrap();
        save(&files.local, b"keep").unwrap();
        save(&cache.join("other.png"), b"keep").unwrap();
        for n in 0..MAX_DOWNLOADS + 5 {
            fs::write(cache.join(format!("{n:064x}.png")), b"x").unwrap();
        }
        prune(cache, false).unwrap();
        assert_eq!(fs::read_dir(cache).unwrap().count(), MAX_DOWNLOADS + 1);
        prune(cache, true).unwrap();
        assert_eq!(fs::read_dir(cache).unwrap().count(), 1);
        assert_eq!(fs::read(files.local).unwrap(), b"keep");
    }

    #[test]
    fn local_choice_survives_bad_import_and_exports_without_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let files = Files::new(dir.path(), &Author::new("a@example.org").unwrap());
        let source = dir.path().join("choice.png");
        let dest = dir.path().join("saved.png");
        fs::write(&source, png(30)).unwrap();
        let selected = files.set_local(&source).unwrap();
        assert!(selected.local);
        fs::write(&source, b"bad png").unwrap();
        assert!(files.set_local(&source).is_err());
        fs::remove_file(source).unwrap();
        assert_eq!(
            files
                .resolve(true, true, |_| panic!("unexpected request"))
                .unwrap()
                .png,
            selected.png
        );
        let local = files.resolve(false, false, |_| unreachable!()).unwrap();
        save(&dest, &local.png).unwrap();
        files.remove_local().unwrap();
        assert!(files.resolve(false, false, |_| unreachable!()).is_none());
        assert_eq!(fs::read(dest).unwrap(), selected.png);
    }
}
